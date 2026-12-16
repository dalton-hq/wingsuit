#!/usr/bin/env python3
"""One command from a clean screen to the finished launch video.

    scripts/launch/shoot.sh --preflight            read-only: is everything ready?
    scripts/launch/shoot.sh --rehearse             what Wingsuit would do for every request (no recording)
    scripts/launch/shoot.sh                        the real run: record every take, stamp it, cut it
    scripts/launch/shoot.sh --recorder none        footage is already recorded: fill and cut only

The takes are data (scripts/launch/takes.toml). For every take the run rebuilds the demo files,
opens the take's windows with `open -g`, starts the recorder, runs the steps (requests through
`wingsuit do --json`, keys through `key-poster`), stops the recorder and stamps every event
relative to the recording's start. Then it writes docs/launch/shoot-log.md, fills the edit list's
src/in from the stamps (cuts stay on the beat grid) and runs cut-video.sh.

Captions come only from the run: the exact words typed to Wingsuit, the keys pressed, and the words
in Wingsuit's own JSON lines. The edit list's planned captions are replaced, never kept.

The clock, the recorder and every command are injected, so tests/test_shoot.py runs the whole thing
with a stub `wingsuit`, a fake recorder and a fake clock.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(HERE))

import edl  # noqa: E402

DEFAULT_RAW = Path("~/Movies/WingsuitLaunch/raw").expanduser()
ALERT_OWNERS = ("UserNotificationCenter", "SecurityAgent", "CoreServicesUIAgent", "universalAccessAuthWarn")
MIN_FREE_GB = 5.0
SETTLE_S = 150.0  # wingsuit do gives up after 120 s on its own
# Wingsuit's words that become captions, by priority: questions, stops and failures over clicks.
QUIET_OUTCOMES = ("done", "would_do")


STAMP_KINDS = ("say", "you", "keys", "cue")


class TakesError(ValueError):
    """takes.toml (or its edit list) is wrong; the message says where."""


# ---------------------------------------------------------------------------- the takes file


@dataclass
class Window:
    app: str
    path: str
    front: bool = False


@dataclass
class Step:
    say: str | None = None
    you_type: str | None = None
    keys: list[str] | None = None
    frontmost: str | None = None
    background: bool = False
    pause_s: float = 0.0
    cue: str | None = None
    shot: int | None = None
    beat: float = 0.0
    wait_s: float = 0.0
    wait: str | None = None
    caption: bool | str = True
    fit: str = "trim"
    expect: list[str] = field(default_factory=list)

    @property
    def kind(self) -> str:
        if self.say is not None:
            return "say"
        if self.you_type is not None:
            return "you"
        if self.keys is not None:
            return "keys"
        if self.cue is not None:
            return "cue"
        return "pause"


@dataclass
class Take:
    id: str
    src: str
    about: str = ""
    windows: list[Window] = field(default_factory=list)
    note: str = ""
    prepare: list[tuple[str, list[str]]] = field(default_factory=list)
    lead_in_s: float = 1.5
    tail_s: float = 3.0
    front: str | None = None
    steps: list[Step] = field(default_factory=list)


@dataclass
class ShootSet:
    name: str
    about: str
    edit_list: Path
    takes: list[str]


@dataclass
class Takes:
    lead_s: float
    sets: dict[str, ShootSet]
    takes: dict[str, Take]


STEP_KEYS = {f for f in Step.__dataclass_fields__}
TAKE_KEYS = {"src", "about", "windows", "note", "prepare", "lead_in_s", "tail_s", "front", "step"}


def load_takes(path: Path = HERE / "takes.toml", repo: Path = REPO) -> Takes:
    try:
        data = tomllib.loads(Path(path).read_text())
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise TakesError(f"{path}: {e}") from e

    takes: dict[str, Take] = {}
    for tid, t in (data.get("take") or {}).items():
        unknown = set(t) - TAKE_KEYS
        if unknown:
            raise TakesError(f"take {tid}: unknown keys {sorted(unknown)}")
        if "src" not in t:
            raise TakesError(f"take {tid}: needs src (the recording's name, e.g. take-1)")
        steps = []
        for i, s in enumerate(t.get("step") or [], 1):
            unknown = set(s) - STEP_KEYS
            if unknown:
                raise TakesError(f"take {tid} step {i}: unknown keys {sorted(unknown)}")
            step = Step(**s)
            if sum(x is not None for x in (step.say, step.keys, step.you_type)) > 1:
                raise TakesError(f"take {tid} step {i}: a step has one of say, you_type or keys")
            if step.you_type is not None and not step.cue:
                raise TakesError(f"take {tid} step {i}: you_type needs a cue telling you when to type it")
            if step.keys is not None and not step.frontmost:
                raise TakesError(f"take {tid} step {i}: keys need frontmost (the app key-poster may type into)")
            if step.wait not in (None, "done"):
                raise TakesError(f"take {tid} step {i}: wait is \"done\" or left out")
            if step.wait == "done" and step.kind != "say":
                raise TakesError(f"take {tid} step {i}: only a say step can wait until done")
            if step.shot is not None and (not isinstance(step.shot, int) or step.shot < 1):
                raise TakesError(f"take {tid} step {i}: shot counts from 1")
            if step.fit not in ("trim", "end"):
                raise TakesError(f"take {tid} step {i}: fit is trim or end")
            if step.kind == "pause" and step.pause_s <= 0:
                raise TakesError(f"take {tid} step {i}: a step needs say, keys, cue or pause_s")
            steps.append(step)
        windows = [Window(**w) for w in t.get("windows") or []]
        prepare = []
        for op in t.get("prepare") or []:
            if not isinstance(op, dict) or len(op) != 1 or next(iter(op)) not in ("mkdir", "move"):
                raise TakesError(f"take {tid}: prepare items are {{ mkdir = \"name\" }} or {{ move = [\"from\", \"to\"] }}")
            (kind, arg), = op.items()
            names = [arg] if kind == "mkdir" else list(arg)
            if kind == "move" and len(names) != 2:
                raise TakesError(f"take {tid}: move takes [\"from\", \"to\"]")
            for n in names:
                if not isinstance(n, str) or not n or n.startswith("/") or ".." in Path(n).parts:
                    raise TakesError(f"take {tid}: prepare stays inside the demo folder, not {n!r}")
            prepare.append((kind, names))
        takes[tid] = Take(
            id=tid,
            src=str(t["src"]),
            about=t.get("about", ""),
            windows=windows,
            note=t.get("note", ""),
            prepare=prepare,
            lead_in_s=float(t.get("lead_in_s", 1.5)),
            tail_s=float(t.get("tail_s", 3.0)),
            front=t.get("front"),
            steps=steps,
        )

    sets: dict[str, ShootSet] = {}
    for name, s in (data.get("set") or {}).items():
        for tid in s.get("takes") or []:
            if tid not in takes:
                raise TakesError(f"set {name}: no take called {tid}")
        sets[name] = ShootSet(name=name, about=s.get("about", ""), edit_list=repo / s["edit_list"], takes=list(s["takes"]))
    if not sets:
        raise TakesError(f"{path}: no sets")
    return Takes(lead_s=float(data.get("lead_s", 0.25)), sets=sets, takes=takes)


def check_set(takes: Takes, name: str, edit: dict | None = None) -> list[dict]:
    """The set's edit-list shots, after checking every step's shot is a footage shot, no shot is
    started twice, and the first footage shot of each take is started by a step."""
    if name not in takes.sets:
        raise TakesError(f"no set called {name}; the sets are {', '.join(takes.sets)}")
    s = takes.sets[name]
    if edit is None:
        edit = json.loads(s.edit_list.read_text())
    shots = edit.get("shots") or []
    anchors: dict[int, str] = {}
    for tid in s.takes:
        for i, step in enumerate(takes.takes[tid].steps, 1):
            if step.shot is None:
                continue
            if step.shot > len(shots):
                raise TakesError(f"take {tid} step {i}: the edit list has {len(shots)} shots, not {step.shot}")
            if "card" in shots[step.shot - 1]:
                raise TakesError(f"take {tid} step {i}: shot {step.shot} is a card, not footage")
            if step.shot in anchors:
                raise TakesError(f"shot {step.shot} is started twice ({anchors[step.shot]} and take {tid} step {i})")
            anchors[step.shot] = f"take {tid} step {i}"
    first = next((k for k, sh in enumerate(shots, 1) if "card" not in sh), None)
    if first is not None and first not in anchors:
        raise TakesError(f"shot {first} is the first footage shot, so a step must start it")
    return shots


# ---------------------------------------------------------------------------- clocks and commands


class Clock:
    fake = False

    def now(self) -> float:
        return time.monotonic()

    def sleep(self, s: float) -> None:
        if s > 0:
            time.sleep(s)


class FakeClock(Clock):
    """Time moves only when someone sleeps. Requests then finish before the clock moves on, so
    every stamp is the same on every run."""

    fake = True

    def __init__(self, start: float = 1000.0):
        self.t = start

    def now(self) -> float:
        return self.t

    def sleep(self, s: float) -> None:
        self.t += max(0.0, s)


def sh(cmd: list[str], env: dict | None = None, timeout: float = 180) -> tuple[int, str]:
    """Runs a command; (exit code, stdout and stderr). A missing command is exit 127."""
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=timeout, stdin=subprocess.PIPE)
    except FileNotFoundError:
        return 127, f"{cmd[0]}: not found"
    except subprocess.TimeoutExpired:
        return 124, f"{cmd[0]}: timed out after {timeout:g} s"
    return p.returncode, (p.stdout or "") + (p.stderr or "")


@dataclass
class Env:
    """Everything the shoot touches outside this file, so tests can swap it."""

    repo: Path = REPO
    home: Path = Path.home()
    wingsuit: str = "wingsuit"
    key_poster: str = str(REPO / "shell" / "build" / "key-poster")
    raw_dir: Path = DEFAULT_RAW
    clock: Clock = field(default_factory=Clock)
    run: Callable[[list[str]], tuple[int, str]] = sh
    ask: Callable[[str], str] = input
    say: Callable[[str], None] = print
    disk_free_gb: Callable[[Path], float] | None = None
    settle_s: float = SETTLE_S
    # Names each recording, so a second try of a take never overwrites the first.
    label: Callable[[], str] = lambda: time.strftime("%Y%m%d-%H%M%S")
    probe: Callable[[Path], float] = field(default=None)  # type: ignore[assignment]

    def __post_init__(self):
        if self.probe is None:
            self.probe = probe_duration

    @property
    def demo_dir(self) -> Path:
        return self.home / "WingsuitTests" / "launch"


# ---------------------------------------------------------------------------- preflight


ALERT_JXA = r"""
ObjC.import('CoreGraphics');
var owners = %s;
var info = ObjC.deepUnwrap(ObjC.castRefToObject(
  $.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly | $.kCGWindowListExcludeDesktopElements, 0)));
var out = [];
(info || []).forEach(function (w) {
  if (owners.indexOf(w.kCGWindowOwnerName) >= 0) out.push(w.kCGWindowOwnerName + '\t' + w.kCGWindowOwnerPID);
});
out.join('\n');
"""

# The alert's words through Accessibility, as text only. Never prompts: without the Accessibility
# grant the calls simply fail and the alert is reported by its owner alone.
ALERT_TEXT_JXA = r"""
ObjC.import('ApplicationServices');
ObjC.bindFunction('AXUIElementCreateApplication', ['id', ['int']]);
ObjC.bindFunction('AXUIElementCopyAttributeValue', ['int', ['id', 'id', 'id*']]);
function attr(el, name) {
  var ref = Ref();
  if ($.AXUIElementCopyAttributeValue(el, $(name), ref) !== 0) return null;
  return ref[0];
}
function texts(el, depth, out) {
  if (depth > 8 || out.length > 12) return;
  ['AXValue', 'AXTitle', 'AXDescription'].forEach(function (n) {
    var x = attr(el, n);
    if (!x) return;
    try { var s = ObjC.unwrap(x); if (typeof s === 'string' && s.trim() && out.indexOf(s.trim()) < 0) out.push(s.trim()); } catch (e) {}
  });
  var kids = attr(el, 'AXChildren');
  if (!kids) return;
  for (var i = 0; i < kids.count; i++) texts(kids.objectAtIndex(i), depth + 1, out);
}
var out = [];
if ($.AXIsProcessTrusted()) {
  var wins = attr($.AXUIElementCreateApplication(%d), 'AXWindows');
  for (var i = 0; wins && i < wins.count; i++) texts(wins.objectAtIndex(i), 0, out);
}
out.join(' | ');
"""


@dataclass
class Check:
    name: str
    status: str  # ok, fix, note
    line: str


def preflight(env: Env, recorder: str = "screencapture") -> list[Check]:
    checks: list[Check] = []

    code, _ = env.run(["pgrep", "-x", "Wingsuit"])
    checks.append(
        Check("app", "ok", "Wingsuit.app is running")
        if code == 0
        else Check("app", "fix", "Wingsuit.app isn't running: open it (open -a Wingsuit), then run this again")
    )

    code, out = env.run([env.wingsuit, "doctor"])
    if code == 0:
        checks.append(Check("doctor", "ok", "wingsuit doctor passes"))
    elif code == 127:
        checks.append(Check("doctor", "fix", "the wingsuit command isn't on PATH: run install.sh or add it to PATH"))
    else:
        bad = [ln.strip() for ln in out.splitlines() if ln.strip()][-3:]
        checks.append(Check("doctor", "fix", "wingsuit doctor fails: " + (" / ".join(bad) or f"exit {code}")))

    code, out = env.run(["osascript", "-l", "JavaScript", "-e", ALERT_JXA % json.dumps(list(ALERT_OWNERS))])
    if code != 0:
        checks.append(Check("alert", "note", "couldn't list on-screen alerts; look for one yourself before you record"))
    else:
        alerts = [ln.split("\t") for ln in out.splitlines() if ln.strip()]
        if not alerts:
            checks.append(Check("alert", "ok", "no system alert on screen"))
        for owner, *rest in alerts:
            words = ""
            if rest and rest[0].strip().isdigit():
                c2, text = env.run(["osascript", "-l", "JavaScript", "-e", ALERT_TEXT_JXA % int(rest[0])])
                words = text.strip() if c2 == 0 else ""
            said = f': "{words}"' if words else ""
            checks.append(Check("alert", "fix", f"a macOS alert from {owner} is on screen{said}. Answer it yourself, then run this again"))

    free = (env.disk_free_gb or _free_gb)(env.raw_dir)
    checks.append(
        Check("disk", "ok", f"{free:.0f} GB free for the recordings")
        if free >= MIN_FREE_GB
        else Check("disk", "fix", f"only {free:.1f} GB free; the takes need about {MIN_FREE_GB:g} GB")
    )

    music = env.repo / "docs" / "launch" / "media" / "music.wav"
    checks.append(
        Check("music", "ok", "music.wav is there")
        if music.is_file()
        else Check("music", "fix", "music.wav is missing: run make launch-music (about 3 s)")
    )

    have = recorders_available(env)
    if recorder == "none":
        checks.append(Check("recorder", "ok", "recorder: none (cut only)"))
    elif recorder in have:
        checks.append(Check("recorder", "ok", f"recorder: {recorder} (available: {', '.join(have) or 'none'})"))
    else:
        checks.append(
            Check("recorder", "fix", f"recorder {recorder} isn't available here; available: {', '.join(have) or 'none'}")
        )

    code, out = env.run(["osascript", "-l", "JavaScript", "-e", "ObjC.import('ApplicationServices'); $.AXIsProcessTrusted()"])
    trusted = code == 0 and out.strip() == "true"
    if not Path(env.key_poster).is_file():
        checks.append(Check("keys", "note", "key-poster isn't built (make -C shell tools); the run will ask you to press keys yourself"))
    elif not trusted:
        checks.append(
            Check("keys", "note", "this terminal has no Accessibility, so key-poster can't type or press Esc Esc; "
                  "the run will ask you to press them yourself (or allow it in System Settings > Privacy & Security > Accessibility)")
        )
    else:
        checks.append(Check("keys", "ok", "key-poster is built and this terminal may post keys"))
    for tool in ("ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            checks.append(Check(tool, "fix", f"{tool} is needed for the cut: brew install ffmpeg"))
    return checks


def _free_gb(path: Path) -> float:
    p = Path(path)
    while not p.exists() and p != p.parent:
        p = p.parent
    return shutil.disk_usage(p).free / 1e9


def recorders_available(env: Env) -> list[str]:
    have = []
    if Path("/usr/sbin/screencapture").exists():
        have.append("screencapture")
    if Path("/Applications/Screen Studio.app").exists():
        have.append("screen-studio")
    return have


def print_checks(checks: list[Check], say: Callable[[str], None]) -> bool:
    for c in checks:
        say(f"{c.status:<5}{c.line}")
    ok = not any(c.status == "fix" for c in checks)
    say("ready" if ok else "not ready: fix the lines marked fix")
    return ok


# ---------------------------------------------------------------------------- stage and requests


def set_stage(take: Take, env: Env) -> None:
    """Rebuilds the demo files and opens the take's windows without activating anything."""
    script = env.repo / "scripts" / "launch" / "demo-setup.sh"
    code, out = env.run([str(script), str(env.demo_dir)], {**os.environ, "HOME": str(env.home)})
    if code != 0:
        raise RuntimeError(f"demo-setup.sh failed: {out.strip()}")
    for kind, names in take.prepare:
        if kind == "mkdir":
            (env.demo_dir / names[0]).mkdir(parents=True, exist_ok=True)
        else:
            src, dest = env.demo_dir / names[0], env.demo_dir / names[1]
            shutil.move(str(src), str(dest / src.name if dest.is_dir() else dest))
    for w in take.windows:
        path = str(env.demo_dir / w.path) if w.path != "." else str(env.demo_dir)
        cmd = ["open"] + ([] if w.front else ["-g"]) + (["-a", w.app] if w.app != "Finder" else []) + [path]
        code, out = env.run(cmd)
        if code != 0:
            env.say(f"couldn't open {w.app} on {w.path}: {out.strip()}")


def line_text(line: dict) -> str | None:
    """Wingsuit's own words in one JSON line, or None. Only the line's fields are used."""
    if not isinstance(line, dict):
        return None
    outcome = str(line.get("outcome") or "")
    if line.get("answer"):
        return str(line["answer"])
    if line.get("reason") and outcome not in ("asked", "stuck"):
        return str(line["reason"])
    if line.get("label"):
        return f"{line['action']} {line['label']}" if line.get("action") else str(line["label"])
    if outcome and outcome not in QUIET_OUTCOMES:
        return outcome.replace("_", " ").capitalize()
    return None


def rehearse(takes: Takes, set_name: str, env: Env) -> list[str]:
    """Runs every first-hand request with --dry-run --json and says what Wingsuit would do.
    Returns the flags (requests that would ask, fail or not finish)."""
    check_set(takes, set_name)
    flags: list[str] = []
    for tid in takes.sets[set_name].takes:
        take = takes.takes[tid]
        env.say(f"\n== {tid}: {take.about}")
        set_stage(take, env)
        for i, step in enumerate(take.steps, 1):
            if step.kind == "you":
                env.say(f'-- you type "{step.you_type}" in the pill live; the dry run skips it')
                continue
            if step.kind != "say":
                continue
            if step.cue:
                env.say(f'-- "{step.say}" answers something live; the dry run skips it')
                continue
            code, out = env.run([env.wingsuit, "do", "--dry-run", "--json", step.say])
            env.say(f'-> "{step.say}"')
            lines = []
            for raw in out.splitlines():
                try:
                    lines.append(json.loads(raw))
                except json.JSONDecodeError:
                    if raw.strip():
                        env.say(f"   {raw.strip()}")
            for ln in lines:
                env.say(f"   {ln.get('outcome', '?'):<10}{line_text(ln) or ''}")
            seen = {ln.get("outcome") for ln in lines}
            asks = [ln for ln in lines if ln.get("outcome") in ("asked", "stuck")]
            bad = [ln for ln in lines if ln.get("outcome") not in QUIET_OUTCOMES + ("asked", "stuck") + tuple(step.expect)]
            for want in step.expect:
                if want in seen:
                    env.say(f"   {want}, as the take plans" if want != "asked" else "   asks, as the take plans")
                else:
                    flags.append(f'{tid}: "{step.say}" didn\'t {"ask" if want == "asked" else want}; '
                                 "the take plans it (shoot-plan.md §2 says what to do instead)")
            if asks and "asked" not in step.expect and "stuck" not in step.expect:
                flags.append(f'{tid}: "{step.say}" would ask')
            # A dry run ends at a planned ask, so its exit code says nothing then.
            failed_exit = code != 0 and not (asks and "asked" in step.expect)
            if bad or failed_exit or not lines:
                why = line_text(bad[0]) if bad else (f"exit {code}" if code else "no steps")
                flags.append(f'{tid}: "{step.say}" would fail ({why})')
    env.say("")
    for f in flags:
        env.say(f"flag {f}")
    env.say("every request rehearses cleanly" if not flags else f"{len(flags)} request(s) to look at before the shoot")
    return flags


# ---------------------------------------------------------------------------- recorders


def probe_duration(path: Path) -> float:
    out = subprocess.run(
        ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1", str(path)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    return float(out.strip())


class Recorder:
    """start(path) begins recording; stop() ends it and returns (file, clock time it stopped)."""

    def start(self, path: Path) -> None:  # pragma: no cover - interface
        raise NotImplementedError

    def stop(self) -> tuple[Path, float]:  # pragma: no cover - interface
        raise NotImplementedError


class ScreencaptureRecorder(Recorder):
    """macOS's own `screencapture -v` of the main display (or a region). It stops on a keypress
    on its stdin. Any permission prompt it raises is the user's to answer."""

    def __init__(self, clock: Clock, region: str | None = None, display: int | None = None, binary: str = "/usr/sbin/screencapture"):
        self.clock, self.region, self.display, self.binary = clock, region, display, binary
        self.proc: subprocess.Popen | None = None
        self.path: Path | None = None

    def start(self, path: Path) -> None:
        cmd = [self.binary, "-v", "-x", "-k"]
        if self.region:
            cmd.append(f"-R{self.region}")
        if self.display:
            cmd.append(f"-D{self.display}")
        self.path = path.with_suffix(".mov")
        # It stops on any character from stdin, so it gets a pipe that stays open and silent
        # (an empty stdin would be an instant EOF); Ctrl-C is what stops it.
        self.proc = subprocess.Popen(cmd + [str(self.path)], stdin=subprocess.PIPE)

    def stop(self) -> tuple[Path, float]:
        assert self.proc and self.path
        # Ctrl-C is how screencapture -v is told to stop and save; the file ends about now.
        t = self.clock.now()
        self.proc.send_signal(signal.SIGINT)
        try:
            self.proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self.proc.terminate()
            self.proc.wait(timeout=10)
        if self.proc.stdin:
            self.proc.stdin.close()
        if not self.path.is_file():
            raise RuntimeError(f"screencapture wrote no file at {self.path}; was Screen Recording allowed for this terminal?")
        return self.path, t


SCREEN_STUDIO_ROOTS = ("~/Screen Studio Projects", "~/Movies/Screen Studio", "~/Movies")


class ScreenStudioRecorder(Recorder):
    """You press Record and Stop in Screen Studio when told; the newest raw recording inside its
    project is found read-only, or you give the exported file's path."""

    def __init__(self, env: Env, roots: tuple[str, ...] = SCREEN_STUDIO_ROOTS):
        self.env, self.roots = env, roots
        self.started_wall = 0.0

    def start(self, path: Path) -> None:
        self.started_wall = time.time()
        self.env.ask("Press Record in Screen Studio (full display, no auto-zoom). Press Enter here once it's recording: ")

    def stop(self) -> tuple[Path, float]:
        self.env.ask("Press Stop in Screen Studio, and press Enter here at the same moment: ")
        t = self.env.clock.now()
        found = None
        for _ in range(20):  # Screen Studio may take a few seconds to write the project
            found = newest_recording(self.roots, self.started_wall)
            if found:
                break
            time.sleep(1.0)
        if found and wait_until_written(found):
            self.env.say(f"found Screen Studio's raw recording: {found}")
            return found, t
        while True:
            given = Path(self.env.ask("Couldn't find the raw recording. Export the take and paste its path: ").strip()).expanduser()
            if given.is_file():
                return given, t


def newest_recording(roots: tuple[str, ...], since_wall: float) -> Path | None:
    """The screen track of the newest Screen Studio project under the roots (a file inside a
    .screenstudio bundle, preferring one named for a display over a webcam's), written after
    `since_wall`. Read-only."""
    best: tuple[int, float, Path] | None = None
    for root in roots:
        r = Path(root).expanduser()
        if not r.is_dir():
            continue
        for pattern in ("*.screenstudio/**/*.mp4", "*.screenstudio/**/*.mov"):
            for f in r.glob(pattern):
                m = f.stat().st_mtime
                if m < since_wall:
                    continue
                key = (1 if "display" in f.name.lower() else 0, m, f)
                if best is None or key[:2] > best[:2]:
                    best = key
    return best[2] if best else None


def wait_until_written(path: Path, timeout_s: float = 30.0, poll_s: float = 1.0) -> bool:
    """True once the file's size stops changing (a recorder may still be finishing it)."""
    last, waited = -1, 0.0
    while waited <= timeout_s:
        size = path.stat().st_size if path.exists() else -1
        if size > 0 and size == last:
            return True
        last = size
        time.sleep(poll_s)
        waited += poll_s
    return False


# ---------------------------------------------------------------------------- one take


@dataclass
class Event:
    kind: str  # say, keys, cue, line, done
    t: float  # seconds from the recording's start (after the take ends)
    step: int  # 1-based step number
    text: str | None = None
    line: dict | None = None
    exit: int | None = None


@dataclass
class TakeResult:
    take: str
    file: Path
    duration: float
    events: list[Event]

    def to_json(self) -> dict:
        return {
            "take": self.take,
            "file": str(self.file),
            "duration": round(self.duration, 3),
            "events": [{k: v for k, v in e.__dict__.items() if v is not None} for e in self.events],
        }

    @staticmethod
    def from_json(d: dict) -> "TakeResult":
        return TakeResult(d["take"], Path(d["file"]), float(d["duration"]), [Event(**e) for e in d["events"]])


class _Request:
    """One `wingsuit do --json` in the background; each line is stamped when it arrives."""

    def __init__(self, cmd: list[str], step: int, clock: Clock, events: list[Event], lock: threading.Lock):
        self.step, self.clock, self.events, self.lock = step, clock, events, lock
        # stderr joins stdout so it can never fill up and block; its words go to the log only.
        self.proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, text=True)
        self.thread = threading.Thread(target=self._read, daemon=True)
        self.thread.start()

    def _read(self) -> None:
        assert self.proc.stdout
        for raw in self.proc.stdout:
            raw = raw.strip()
            if not raw:
                continue
            try:
                line = json.loads(raw)
            except json.JSONDecodeError:
                with self.lock:
                    self.events.append(Event("note", self.clock.now(), self.step, text=raw))
                continue
            with self.lock:
                self.events.append(Event("line", self.clock.now(), self.step, line=line))
        code = self.proc.wait()
        self.proc.stdout.close()
        with self.lock:
            self.events.append(Event("done", self.clock.now(), self.step, exit=code))

    def finish(self, timeout: float) -> bool:
        self.thread.join(timeout)
        return not self.thread.is_alive()


def bring_forward(take: Take, env: Env) -> None:
    """Pressing Enter puts the terminal in front; this hands the front back to the take's app
    (Stickies for your caret, TextEdit for teach mode). It's the shoot's stage, not Wingsuit."""
    if take.front:
        env.run(["open", "-b", take.front])


def run_take(take: Take, env: Env, recorder: Recorder) -> TakeResult:
    clock = env.clock
    events: list[Event] = []
    lock = threading.Lock()
    requests: list[_Request] = []
    background: list[subprocess.Popen] = []

    set_stage(take, env)
    if take.note:
        env.say(take.note)
    env.ask(f"Take {take.id} ({take.about}) is set. Press Enter to start recording: ")

    env.raw_dir.mkdir(parents=True, exist_ok=True)
    recorder.start(env.raw_dir / f"{take.src}-{env.label()}.mov")
    t_start = clock.now()
    bring_forward(take, env)
    clock.sleep(take.lead_in_s)

    for i, step in enumerate(take.steps, 1):
        if step.cue:
            reply = env.ask(f"[{take.id}] {step.cue} (s to skip) ")
            bring_forward(take, env)
            if (reply or "").strip().lower() == "s":
                env.say(f"[{take.id}] skipped step {i}")
                continue
        t = clock.now()
        if step.kind == "say":
            with lock:
                events.append(Event("say", t, i, text=step.say))
            req = _Request([env.wingsuit, "do", "--json", step.say], i, clock, events, lock)
            requests.append(req)
            if clock.fake or step.wait == "done":
                req.finish(env.settle_s)
        elif step.kind == "keys":
            caption = step.caption if isinstance(step.caption, str) else None
            what = caption or " ".join(step.keys)
            cmd = [env.key_poster, *step.keys, "--expect-frontmost", step.frontmost]
            posted = False
            if not Path(env.key_poster).is_file():
                env.say("key-poster isn't built (make -C shell tools).")
            elif step.background and not clock.fake:
                background.append(subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
                posted = True
            else:
                code, out = env.run(cmd)
                posted = code == 0
                if not posted:
                    env.say(f"key-poster: {out.strip()}")
            if not posted and not step.background:
                # The moment is when you press them: your Enter right after is the stamp.
                env.ask(f"Press {what} yourself now, then Enter: ")
                bring_forward(take, env)
                t = clock.now()
            with lock:
                events.append(Event("keys", t, i, text=caption))
        elif step.kind == "you":
            # You type it in the pill right after your Enter (an answer or a stop only counts
            # there: Wingsuit refuses them from `wingsuit do`). Your Enter is the stamp.
            with lock:
                events.append(Event("you", t, i, text=step.you_type))
        elif step.kind == "cue":
            with lock:
                events.append(Event("cue", t, i))
        if step.pause_s:
            clock.sleep(step.pause_s)
        clock.sleep(step.wait_s)

    clock.sleep(take.tail_s)
    for req in requests:
        if not req.finish(env.settle_s):
            env.say(f"step {req.step} is still running after {env.settle_s:g} s; stopping the recording anyway")
    for p in background:
        try:
            p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            p.terminate()

    file, t_stop = recorder.stop()
    duration = env.probe(file)
    # The file ends when the recorder was told to stop, so its start is that moment minus its length.
    t0 = t_stop - duration
    if abs(t0 - t_start) > 2.0:
        env.say(f"note: the recording started {t0 - t_start:+.1f} s from when it was asked to; stamps follow the file")
    with lock:
        stamped = [Event(e.kind, round(e.t - t0, 3), e.step, e.text, e.line, e.exit) for e in events]
    stamped.sort(key=lambda e: (e.t, e.step))
    return TakeResult(take.id, file, duration, stamped)


# ---------------------------------------------------------------------------- the edit list


def _beats(shot: dict) -> float:
    return float(shot.get("bars", 0)) * 4 + float(shot.get("beats", 0))


def fill_edit_list(edit: dict, takes: Takes, set_name: str, results: dict[str, TakeResult]) -> tuple[dict, list[str]]:
    """The edit list with every footage shot's src/in (and, when the take is short, out) set from
    the stamps, and its captions rebuilt from the run. Cuts stay on the beat grid: only `in` moves."""
    shots = check_set(takes, set_name, edit)
    beat = 60.0 / float(edit.get("bpm", 128))
    warnings: list[str] = []
    out = json.loads(json.dumps(edit))
    anchors: dict[int, tuple[str, int, Step]] = {}
    for tid in takes.sets[set_name].takes:
        for i, step in enumerate(takes.takes[tid].steps, 1):
            if step.shot is not None:
                anchors[step.shot] = (tid, i, step)

    prev: tuple[str, float, float] | None = None  # take, in, duration
    for n, shot in enumerate(out["shots"], 1):
        if "card" in shot:
            continue
        dur = _beats(shot) * beat
        for k in ("out", "fit"):
            shot.pop(k, None)
        stamp = None
        if n in anchors:
            tid, step_no, step = anchors[n]
            mine = [e for e in results[tid].events if e.step == step_no]
            stamp = next((e.t for e in mine if e.kind in STAMP_KINDS), None)
            if stamp is None and (prev is None or prev[0] != tid):
                raise TakesError(f"shot {n}: take {tid} step {step_no} left no stamp, and no shot before it is from {tid}")
            if stamp is None:
                warnings.append(f"shot {n}: its step was skipped, so it continues the shot before it")
        if stamp is not None:
            tid, step_no, step = anchors[n]
            res = results[tid]
            t_in = stamp - step.beat * beat - takes.lead_s
            done = next((e.t for e in mine if e.kind == "done"), None)
            if step.fit == "end" and done is not None and done + 0.5 > t_in + dur:
                t_in = done + 0.5 - dur
        else:
            if prev is None:
                raise TakesError(f"shot {n}: no step starts it and no shot comes before it")
            tid, t_in = prev[0], prev[1] + prev[2]
            res = results[tid]
        anchor_step = anchors[n][1] if stamp is not None else None

        if t_in < 0:
            warnings.append(f"shot {n}: its moment came {-t_in:.2f} s too early in {tid}; it starts at 0")
            t_in = 0.0
        if t_in + dur > res.duration:
            if res.duration >= dur:
                warnings.append(f"shot {n}: {tid} ends too soon; the shot ends with the recording")
                t_in = res.duration - dur
            else:
                warnings.append(f"shot {n}: {tid} is only {res.duration:.2f} s; its last frame holds")
                t_in = 0.0
                shot["fit"] = "hold"
                shot["out"] = round(res.duration, 3)
        shot["src"] = str(res.file)
        shot["in"] = round(t_in, 3)
        shot["captions"] = captions_for(res, t_in, dur, beat, takes.takes[tid], anchor_step)
        prev = (tid, t_in, dur)
    out["_note"] = (
        f"Filled by scripts/launch/shoot.py from the {set_name} set's stamps (see docs/launch/shoot-log.md). "
        "Captions are what the run produced; re-run shoot.sh --recorder none to cut again."
    )
    return out, warnings


def captions_for(res: TakeResult, t_in: float, dur: float, beat: float, take: Take, anchor_step: int | None) -> list[dict]:
    n_beats = int(round(dur / beat))
    items: list[tuple[int, int, int, str, str]] = []  # other step, beat, priority, label, text
    for e in res.events:
        # The caption goes up on the beat at or just before its moment.
        b = math.floor((e.t - t_in) / beat + 1e-6)
        if e.step == anchor_step and e.kind in ("say", "you", "keys") and b < 0:
            b = 0
        if b < 0 or b >= n_beats:
            continue
        step = take.steps[e.step - 1]
        other = 0 if e.step == anchor_step else 1
        if e.kind == "say" and step.caption is not False:
            items.append((other, b, 0, "Typed", step.say))
        elif e.kind == "you" and step.caption is not False:
            items.append((other, b, 0, "Typed", step.you_type))
        elif e.kind == "keys" and isinstance(step.caption, str):
            items.append((other, b, 0, "Keys", step.caption))
        elif e.kind == "line":
            text = line_text(e.line or {})
            if text:
                quiet = (e.line or {}).get("outcome") in QUIET_OUTCOMES
                items.append((other, b, 2 if quiet else 1, "Wingsuit", text))
    # The shot's own step first (its words and Wingsuit's answer to it), then the rest, by beat.
    items.sort(key=lambda x: (x[0], x[1], x[2]))
    taken: dict[int, tuple[str, str]] = {}
    for _, b, _, label, text in items:
        if any(v == (label, text) for v in taken.values()):
            continue
        slot = b
        while slot in taken and slot < n_beats:
            slot += 1
        if slot < n_beats and len(taken) < 3:
            taken[slot] = (label, text)
    return [{"text": text, "label": label, "at": b} for b, (label, text) in sorted(taken.items())]


# ---------------------------------------------------------------------------- the shoot log


def shoot_log(set_name: str, takes: Takes, results: dict[str, TakeResult], edit: dict, warnings: list[str], recorder: str) -> str:
    beat = 60.0 / float(edit.get("bpm", 128))
    lines = [
        "# Shoot log",
        "",
        f"Set: `{set_name}` · Recorder: `{recorder}` · Written by `scripts/launch/shoot.sh`.",
        "",
        "Times are seconds from the start of each recording. Every Wingsuit line is what `wingsuit do --json` "
        "printed, stamped when it arrived (Wingsuit prints a request's lines when that request finishes). "
        "This log is where the posts' **[confirm after shoot]** lines get confirmed.",
        "",
    ]
    for tid in takes.sets[set_name].takes:
        res = results.get(tid)
        if res is None:
            continue
        take = takes.takes[tid]
        lines += [f"## {tid}: {take.about}", "", f"File: `{res.file}` ({res.duration:.2f} s)", "", "| Time | Step | What |", "|---|---|---|"]
        for e in res.events:
            step = take.steps[e.step - 1]
            if e.kind == "say":
                what = f'typed "{e.text}" (wingsuit do)'
            elif e.kind == "you":
                what = f'you typed "{e.text}" in the pill (stamped at your Enter)'
            elif e.kind == "keys":
                what = f"keys {' '.join(step.keys or [])}"
            elif e.kind == "cue":
                what = f"cue: {step.cue}"
            elif e.kind == "done":
                what = f"request finished (exit {e.exit})"
            elif e.kind == "note":
                what = f"wingsuit said: {e.text}"
            else:
                what = f"Wingsuit: `{json.dumps(e.line, ensure_ascii=False)}`"
            lines.append(f"| {e.t:.3f} | {e.step} | {what.replace('|', '/')} |")
        lines.append("")
    lines += ["## The cut", "", "| Shot | Source | In | Captions |", "|---|---|---|---|"]
    for n, shot in enumerate(edit["shots"], 1):
        if "card" in shot:
            lines.append(f"| {n} {shot.get('name', '')} | card | | |")
            continue
        caps = "; ".join(f"{c['label']}: \"{c['text']}\" @ beat {c['at']}" for c in shot.get("captions", []))
        fit = f" ({shot['fit']} to {shot['out']})" if "fit" in shot else ""
        lines.append(f"| {n} {shot.get('name', '')} | `{Path(shot['src']).name}` | {shot['in']:.3f}{fit} | {caps or 'none'} |")
    lines += ["", f"One beat is {beat:.5f} s; every cut is on the grid.", ""]
    seen = [e.line for r in results.values() for e in r.events if e.kind == "line"]
    outcomes = sorted({str(ln.get("outcome")) for ln in seen if isinstance(ln, dict)})
    lines += [
        "## To confirm in the posts",
        "",
        f"- Outcomes Wingsuit reported: {', '.join(outcomes) or 'none'}.",
        f"- An ask happened: {'yes' if 'asked' in outcomes else 'no'}. A stop or cancel happened: "
        f"{'yes' if {'stopped', 'cancelled'} & set(outcomes) else 'no'}.",
        "- How many agents the first request split into, the exact countdown words and whether every card read "
        "\"Stopped\": watch the take and write it here.",
        "- Whether any shot was sped up: cut-video.sh prints it at the end of the cut.",
        "- If the video or a post uses `docs/launch/media/pill-montage.mp4` (`make launch-montage`): it is the app's "
        "own UI as `make -C shell snapshots` renders it, not a recording of this shoot. Say so wherever it's shown.",
        "",
    ]
    if warnings:
        lines += ["## Warnings", ""] + [f"- {w}" for w in warnings] + [""]
    return "\n".join(lines)


# ---------------------------------------------------------------------------- the real run


PRIVACY = """Before we record, make the screen safe to show:
  1. Quit or hide every app that isn't in the shot (Cmd-Option-H from Finder hides the rest).
  2. Turn on Do Not Disturb; hide desktop icons; auto-hide the Dock.
  3. Put the pill at the bottom centre. Countdown 3 s.
  4. Check the menu bar and any browser tab for anything personal.
  5. Keep this terminal out of the shot: on a second display (the main one is recorded), or
     in a corner outside --region. After each Enter the take's app is brought back to the front.
Nothing is sent: every file is made up and lives in ~/WingsuitTests."""


def run_shoot(
    takes: Takes,
    set_name: str,
    env: Env,
    recorder: Recorder,
    recorder_name: str,
    edit_path: Path | None = None,
    log_path: Path | None = None,
    cut: Callable[[Path], int] | None = None,
    only: list[str] | None = None,
) -> int:
    check_set(takes, set_name)
    s = takes.sets[set_name]
    edit_path = edit_path or s.edit_list
    log_path = log_path or env.repo / "docs" / "launch" / "shoot-log.md"
    stamps = env.raw_dir / f"stamps-{set_name}.json"
    results: dict[str, TakeResult] = {}
    if only:
        for tid in only:
            if tid not in s.takes:
                raise TakesError(f"--only {tid}: the {set_name} set's takes are {', '.join(s.takes)}")
        if not stamps.is_file():
            raise TakesError(f"--only needs an earlier run of the whole {set_name} set (no {stamps})")
        results = {d["take"]: TakeResult.from_json(d) for d in json.loads(stamps.read_text())["takes"]}
    env.say(PRIVACY)
    env.ask("Press Enter when the screen is ready: ")
    for tid in s.takes:
        if only and tid not in only:
            continue
        results[tid] = run_take(takes.takes[tid], env, recorder)
        env.say(f"{tid}: recorded {results[tid].duration:.1f} s to {results[tid].file}")
    results = {tid: results[tid] for tid in s.takes if tid in results}
    missing = [tid for tid in s.takes if tid not in results]
    if missing:
        raise TakesError(f"no recording for {', '.join(missing)}: run the whole set once")
    env.raw_dir.mkdir(parents=True, exist_ok=True)
    stamps.write_text(json.dumps({"set": set_name, "takes": [r.to_json() for r in results.values()]}, indent=2))
    return finish(takes, set_name, results, env, edit_path, log_path, recorder_name, cut)


def finish(takes, set_name, results, env: Env, edit_path: Path, log_path: Path, recorder_name: str, cut) -> int:
    edit = json.loads(Path(edit_path).read_text())
    filled, warnings = fill_edit_list(edit, takes, set_name, results)
    edl.parse(filled, Path(edit_path).parent)  # the cut's own checks, before writing anything
    Path(edit_path).write_text(json.dumps(filled, indent=2, ensure_ascii=False) + "\n")
    Path(log_path).write_text(shoot_log(set_name, takes, results, filled, warnings, recorder_name))
    for w in warnings:
        env.say(f"warning: {w}")
    env.say(f"wrote {log_path} and filled {edit_path}")
    if cut is None:
        return 0
    return cut(Path(edit_path))


def default_cut(repo: Path, extra: list[str]) -> Callable[[Path], int]:
    def cut(edit_path: Path) -> int:
        return subprocess.call([str(repo / "scripts" / "launch" / "cut-video.sh"), str(edit_path), *extra])

    return cut


# ---------------------------------------------------------------------------- command line


def main(argv: list[str] | None = None, env: Env | None = None, recorder: Recorder | None = None) -> int:
    ap = argparse.ArgumentParser(prog="shoot.sh", description="Record, stamp and cut the launch video in one go.")
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument("--preflight", action="store_true", help="read-only: is everything ready?")
    mode.add_argument("--rehearse", action="store_true", help="what Wingsuit would do for each request (dry run)")
    ap.add_argument("--set", default="full", help="which takes to shoot (full or simple; see takes.toml)")
    ap.add_argument("--recorder", default="screencapture", choices=("screencapture", "screen-studio", "none"))
    ap.add_argument("--region", help="screencapture only: x,y,w,h of the area to record")
    ap.add_argument("--display", type=int, help="screencapture only: the display number (1 is the main one)")
    ap.add_argument("--takes", type=Path, default=HERE / "takes.toml")
    ap.add_argument("--raw-dir", type=Path, help=f"where the recordings go (default {DEFAULT_RAW})")
    ap.add_argument("--edit-list", type=Path, help="the edit list to fill (default: the set's)")
    ap.add_argument("--log", type=Path, help="the shoot log to write (default docs/launch/shoot-log.md)")
    ap.add_argument("--stamps", type=Path, help="--recorder none: the stamps of an earlier run to fill from")
    ap.add_argument("--repo-url", help="the end card's URL (cut-video.sh --var repo_url=...)")
    ap.add_argument("--preset", default="slow", help="x264 preset for the cut (veryfast for a draft)")
    ap.add_argument("--no-cut", action="store_true", help="fill the edit list and the log, but don't cut")
    ap.add_argument("--only", help="record only these takes again (comma-separated, e.g. full-1); the others keep their last recording")
    a = ap.parse_args(argv)

    env = env or Env()
    if a.raw_dir:
        env.raw_dir = a.raw_dir.expanduser()
    try:
        takes = load_takes(a.takes, env.repo)
        if a.preflight:
            return 0 if print_checks(preflight(env, a.recorder), env.say) else 1
        if a.rehearse:
            return 1 if rehearse(takes, a.set, env) else 0

        check_set(takes, a.set)
        extra = ["--preset", a.preset] + (["--var", f"repo_url={a.repo_url}"] if a.repo_url else [])
        cut = None if a.no_cut else default_cut(env.repo, extra)
        edit_path = a.edit_list or takes.sets[a.set].edit_list
        log_path = a.log or env.repo / "docs" / "launch" / "shoot-log.md"

        if a.recorder == "none":
            stamps = a.stamps or env.raw_dir / f"stamps-{a.set}.json"
            if stamps.is_file():
                data = json.loads(stamps.read_text())
                results = {d["take"]: TakeResult.from_json(d) for d in data["takes"]}
                return finish(takes, a.set, results, env, edit_path, log_path, "none", cut)
            env.say(f"no stamps at {stamps}: cutting the edit list as it is")
            return cut(edit_path) if cut else 0

        if recorder is None:
            if a.recorder == "screencapture":
                recorder = ScreencaptureRecorder(env.clock, a.region, a.display)
            else:
                recorder = ScreenStudioRecorder(env)
        only = [t.strip() for t in a.only.split(",") if t.strip()] if a.only else None
        if only:  # fail before anything is recorded
            stamps = env.raw_dir / f"stamps-{a.set}.json"
            if not stamps.is_file():
                raise TakesError(f"--only needs an earlier run of the whole {a.set} set (no {stamps})")
        return run_shoot(takes, a.set, env, recorder, a.recorder, edit_path, log_path, cut, only)
    except (TakesError, edl.EditError, RuntimeError) as e:
        print(f"shoot: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
