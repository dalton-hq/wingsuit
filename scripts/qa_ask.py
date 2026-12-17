#!/usr/bin/env python3
"""Run one teammate task through the Ask field's own path, on a core you choose.

  QA_ASK_CORE="$PWD/target/release/wingsuit" \\
    scripts/qa-teammate.sh --wingsuit "$PWD/scripts/qa_ask.py" --tasks evals/teammate/unfamiliar

The runner calls `<wingsuit> do --json --timeout-s N "<instruction>"`, and this driver keeps
that convention. Each call starts a fresh core (`$QA_ASK_CORE run --socket`) in a private home
that holds a copy of your settings, with Apple's transcriber in place of Voxtral: nothing here
speaks, and Voxtral loads about 9 GB as a core starts. It talks to that core the way the
menu-bar app's Ask panel does: hello, then the request as a typed `user.task`. It follows what
the bar and the panel would show you until the request ends, and prints one JSON line:

  done       a card finished and nothing was left for you              exit 0
  answered   it finished with an answer on the bar                     exit 0
  unsure     it finished, but the bar says it could not tell           exit 0, no claim
  ended      it went quiet with nothing to show                        exit 0, no claim
  asked      it asked you something, paused for you or wants consent   exit 1
  failed     it gave up, or the core failed                            exit 1
             out of time: "gave up after Ns" on stderr                 exit 124

It never answers, approves, resumes or retries anything, so a request that needs you is not
done. After every call the core gets SIGTERM, which also stops its cua-driver, and its home
is removed.

  QA_ASK_CORE      the wingsuit binary under test (default: target/release, then target/debug)
  QA_ASK_CONFIG    the settings to copy (default: ~/Library/Application Support/Wingsuit/config.toml)
  QA_ASK_TRACES    keep each run's traces.db and logs in DIR/<task id>
  QA_ASK_SETTLE_S  how long a finished request must stay quiet to count as over (default 3)
  QA_ASK_WARMUP_S  how long the fresh core gets before the request (default 2)

How this differs from the app: there is no microphone and nothing is spoken. The core's OCR
requests go unanswered, so each one times out after 2 s, as with a shell that cannot read
text. The output counts them.
"""

import argparse
import json
import os
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
import tomllib
from collections import namedtuple
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VIA = "ask-socket"
PROTOCOL = 1
MAX_FRAME = 1 << 20
KIND_JSON = 1
# The longest a fresh core may take to serve its socket.
STARTUP_S = 45.0
# SIGTERM, then this long to stop its agents and its cua-driver, then SIGKILL.
STOP_GRACE_S = 8.0
CODES = {"done": 0, "answered": 0, "unsure": 0, "ended": 0, "asked": 1, "failed": 1}
TIMED_OUT = 124
BUSY_BARS = ("thinking", "acting", "agents", "confirm")
BUSY_CARDS = ("working", "confirm")
WAITING_CARDS = ("waiting", "paused")
ORT = "/opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib"

Verdict = namedtuple("Verdict", "outcome text")


class Refused(Exception):
    """The request could not run to an outcome. The words are safe to show."""


def now_ns():
    """The one clock: CLOCK_UPTIME_RAW, as wingsuit_proto::clock::now_ns() reads it."""
    return time.clock_gettime_ns(getattr(time, "CLOCK_UPTIME_RAW", time.CLOCK_MONOTONIC))


def encode(msg):
    payload = json.dumps(msg, separators=(",", ":")).encode()
    if len(payload) + 1 > MAX_FRAME:
        raise ValueError("message too large for one frame")
    return struct.pack(">IB", len(payload) + 1, KIND_JSON) + payload


class Frames:
    """The core's frames, as they arrive: JSON messages in order, audio skipped."""

    def __init__(self):
        self.buf = b""

    def feed(self, data):
        self.buf += data
        out = []
        while len(self.buf) >= 4:
            (length,) = struct.unpack(">I", self.buf[:4])
            if length < 1 or length > MAX_FRAME:
                raise ValueError(f"bad frame length {length}")
            if len(self.buf) < 4 + length:
                break
            kind, payload = self.buf[4], self.buf[5:4 + length]
            self.buf = self.buf[4 + length:]
            if kind == KIND_JSON:
                msg = json.loads(payload)
                if isinstance(msg, dict):
                    out.append(msg)
        return out


class Watch:
    """How the request looks to you: the bar and the panel's cards, from the moment it was sent.

    A question, a pause or a consent request ends it at once. Anything else ends it only when
    nothing is busy and the bar and cards have stayed the same for `settle_s`: a step can finish
    and leave the bar idle a moment before the next one starts.
    """

    def __init__(self, settle_s):
        self.settle_s = settle_s
        self.is_sent = False
        self.bar = None
        self.cards = []
        self.active = False
        self.changed = 0.0
        self.consent = None
        self.last_steps = []
        self.ocr = 0

    def sent(self, now):
        self.is_sent = True
        self.changed = now

    def feed(self, msg, now):
        if not self.is_sent:
            return
        kind = msg.get("type")
        if kind == "consent.request":
            self.consent = msg.get("text") or "Wingsuit asks to use the cloud"
        elif kind == "ocr.request":
            self.ocr += 1
        elif kind == "bar.state":
            if msg != self.bar:
                self.changed = now
            self.bar = msg
            if msg.get("kind") not in ("idle", "listening"):
                self.active = True
        elif kind == "panel.update":
            cards = msg.get("agents") or []
            if cards != self.cards:
                self.changed = now
            self.cards = cards
            if cards:
                self.active = True
                steps = [s.get("text", "") for c in cards for s in c.get("steps") or []]
                if steps:
                    self.last_steps = steps

    def steps(self):
        return list(self.last_steps)

    def shown(self):
        """The bar's words now, for a timeout's reason."""
        return (self.bar or {}).get("text") or ""

    def verdict(self, now):
        if self.consent:
            return Verdict("asked", self.consent)
        if not self.active:
            return None
        bar = self.bar or {}
        kind, text, meaning = bar.get("kind"), bar.get("text") or "", bar.get("feedback")
        if kind == "paused":
            return Verdict("asked", text or "paused for you")
        if kind == "waiting" and meaning == "question":
            return Verdict("asked", text)
        states = [c.get("state") for c in self.cards]
        if kind in BUSY_BARS or any(s in BUSY_CARDS for s in states):
            return None
        if now - self.changed < self.settle_s:
            return None
        done = bool(states) and all(s == "done" for s in states)
        if "failed" in states:
            return Verdict("failed", text if kind == "waiting" else "the request failed")
        if any(s in WAITING_CARDS for s in states):
            return Verdict("asked", text)
        if kind == "waiting":
            if meaning == "problem":
                return Verdict("unsure" if done else "failed", text)
            if meaning == "answer" or done:
                return Verdict("answered", text)
            return Verdict("asked", text)
        return Verdict("done" if done else "ended", "")


def find_core(env, root):
    """`QA_ASK_CORE` if it names a program, else the repo's release build, else its debug build."""
    explicit = env.get("QA_ASK_CORE")
    candidates = [Path(explicit)] if explicit else [
        Path(root) / "target" / build / "wingsuit" for build in ("release", "debug")
    ]
    for path in candidates:
        if path.is_file() and os.access(path, os.X_OK):
            return str(path)
    return None


def find_config(env):
    """`QA_ASK_CONFIG`, else your own settings if you have any, else none (the defaults)."""
    explicit = env.get("QA_ASK_CONFIG")
    if explicit:
        if not Path(explicit).is_file():
            raise Refused(f"no settings at {explicit}")
        return Path(explicit)
    home = Path(env.get("HOME") or Path.home())
    mine = home / "Library" / "Application Support" / "Wingsuit" / "config.toml"
    return mine if mine.is_file() else None


MODELS_TABLE = re.compile(r"^\s*\[\s*models\s*\]\s*(#.*)?$")
ANY_TABLE = re.compile(r"^\s*\[")
STT_KEY = re.compile(r"""^\s*(stt|"stt"|'stt')\s*=""")
APPLE_STT = 'stt = "apple"'
CANNOT_QUIET = ("cannot give the core Apple's transcriber: set models.stt on its own line "
                "under [models] in your settings, or leave it out")


def settings_for_eval(text):
    """Your settings (`text`, "" for none) with `models.stt = "apple"`, everything else as you
    wrote it. Voxtral loads a model of about 9 GB as a core starts, and this driver never
    speaks, so no run's core loads it. Settings that set the transcriber in a form this does
    not edit (a dotted key, an inline table, a multi-line string) are refused, not guessed at.
    """
    lines = text.splitlines()
    start = next((i for i, line in enumerate(lines) if MODELS_TABLE.match(line)), None)
    if start is None:
        lines += ["", "[models]", APPLE_STT]
    else:
        end = next((i for i in range(start + 1, len(lines)) if ANY_TABLE.match(lines[i])),
                   len(lines))
        found = [i for i in range(start + 1, end) if STT_KEY.match(lines[i])]
        for i in found:
            lines[i] = APPLE_STT
        if not found:
            lines.insert(start + 1, APPLE_STT)
    out = "\n".join(lines).lstrip("\n") + "\n"
    try:
        expected, got = tomllib.loads(text), tomllib.loads(out)
    except tomllib.TOMLDecodeError:
        raise Refused(CANNOT_QUIET) from None
    models = expected.setdefault("models", {})
    if not isinstance(models, dict):
        raise Refused(CANNOT_QUIET)
    models["stt"] = "apple"
    if got != expected:
        raise Refused(CANNOT_QUIET)
    return out


def plain(text):
    return re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", text)


class Core:
    """A fresh core in a private home, serving the shell socket, in this process group (the
    runner's kill reaches it). It also leaves by itself when this driver dies."""

    def __init__(self, binary, settings, env):
        # /tmp keeps the socket paths (core.sock, cua.sock) far below the 104-byte limit.
        self.home = Path(tempfile.mkdtemp(prefix="wsqa.", dir="/tmp"))
        os.chmod(self.home, 0o700)
        (self.home / "config.toml").write_text(settings)
        os.chmod(self.home / "config.toml", 0o600)
        self.socket_path = self.home / "core.sock"
        self.err_path = self.home / "core-stderr.log"
        child = dict(env, WINGSUIT_HOME=str(self.home))
        if not child.get("ORT_DYLIB_PATH") and os.path.exists(ORT):
            child["ORT_DYLIB_PATH"] = ORT
        self.err = open(self.err_path, "wb")
        self.proc = subprocess.Popen(
            [binary, "run", "--socket", str(self.socket_path)],
            env=child, cwd=str(self.home),
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=self.err,
        )
        self.sock = None
        self.frames = Frames()
        self.pending = []

    def last_words(self, n=3):
        try:
            text = plain(self.err_path.read_text(errors="replace"))
        except OSError:
            return ""
        lines = [x.strip() for x in text.splitlines() if x.strip()]
        return " | ".join(lines[-n:])

    def exited(self):
        words = self.last_words()
        return f"the core exited with {self.proc.poll()}" + (f": {words}" if words else "")

    def connect(self, deadline):
        while True:
            if self.proc.poll() is not None:
                raise Refused(self.exited())
            if time.monotonic() >= deadline:
                raise TimeoutError
            if self.socket_path.exists():
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                try:
                    s.connect(str(self.socket_path))
                except OSError:
                    s.close()
                else:
                    s.settimeout(0.1)
                    self.sock = s
                    return
            time.sleep(0.05)

    def send(self, msg):
        self.sock.sendall(encode(msg))

    def poll(self):
        """What arrived: whatever is queued, else one read of up to 0.1 s."""
        if self.pending:
            out, self.pending = self.pending, []
            return out
        try:
            data = self.sock.recv(65536)
        except socket.timeout:
            return []
        if not data:
            try:
                self.proc.wait(2)
            except subprocess.TimeoutExpired:
                raise Refused("the core hung up")
            raise Refused(self.exited())
        try:
            return self.frames.feed(data)
        except ValueError as e:
            raise Refused(f"the core sent a bad frame: {e}")

    def wait_for(self, kind, deadline):
        while time.monotonic() < deadline:
            msgs = self.poll()
            for i, msg in enumerate(msgs):
                if msg.get("type") == kind:
                    self.pending = msgs[i + 1:] + self.pending
                    return msg
        raise TimeoutError

    def close(self, stop):
        """Stops what still runs (`ui.stop`, when `stop`), then the core and its cua-driver."""
        if self.sock:
            if stop and self.proc.poll() is None:
                try:
                    self.send({"type": "ui.stop", "agent": None, "t_ns": now_ns()})
                    end = time.monotonic() + 0.3
                    while time.monotonic() < end:
                        self.poll()
                except (OSError, Refused):
                    pass
            self.sock.close()
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(STOP_GRACE_S)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.err.close()
        self.stop_stray_driver()

    def stop_stray_driver(self):
        """A core that had to be killed leaves its cua-driver serving: stop that one, and only
        while its command line is a `cua-driver serve` for this home's socket."""
        pid_file = self.home / "cua.pid"
        try:
            pid = int(pid_file.read_text().strip())
        except (OSError, ValueError):
            return
        out = subprocess.run(["ps", "-o", "command=", "-p", str(pid)],
                             capture_output=True, text=True).stdout
        if "cua-driver" in out and " serve " in out and str(self.home / "cua.sock") in out:
            try:
                os.kill(pid, signal.SIGTERM)
            except OSError:
                pass

    def keep(self, into, name):
        """traces.db (and its WAL files), the logs and the core's stderr, in `into`/`name`."""
        dest = Path(into) / name
        n = 1
        while dest.exists():
            n += 1
            dest = Path(into) / f"{name}.{n}"
        dest.mkdir(parents=True)
        for path in self.home.glob("traces.db*"):
            shutil.copy2(path, dest / path.name)
        if (self.home / "logs").is_dir():
            shutil.copytree(self.home / "logs", dest / "logs")
        if self.err_path.exists():
            shutil.copy2(self.err_path, dest / self.err_path.name)

    def remove(self):
        shutil.rmtree(self.home, ignore_errors=True)


def run(instruction, timeout_s, env):
    """The request, start to end. Returns (the JSON line, exit code, a line for stderr)."""
    started = time.monotonic()
    deadline = started + timeout_s
    watch = Watch(float(env.get("QA_ASK_SETTLE_S", "3")))
    warmup = float(env.get("QA_ASK_WARMUP_S", "2"))
    out = {"via": VIA}
    core = None
    verdict = None
    try:
        if "QA_FAKE" in env or "QA_FAKE_SOLVE" in env:
            raise Refused("fake QA cannot use a live core")
        if timeout_s <= 0 or not instruction.strip() or "\0" in instruction:
            raise Refused("expected a nonempty instruction and a positive timeout")
        binary = find_core(env, ROOT)
        if not binary:
            raise Refused("no core to test: set QA_ASK_CORE to a wingsuit binary, or `make build`")
        config = find_config(env)
        settings = settings_for_eval(config.read_text() if config else "")
        core = Core(binary, settings, env)
        core.connect(min(deadline, started + STARTUP_S))
        hello = core.wait_for("hello", deadline)
        if hello.get("protocol") != PROTOCOL:
            raise Refused(f"the core speaks protocol {hello.get('protocol')}, not {PROTOCOL}")
        core.send({"type": "hello", "protocol": PROTOCOL, "app_version": "qa-ask"})
        core.wait_for("settings.snapshot", deadline)
        # Startup notices come now: a core that cannot act never gets the request.
        before = None
        warm = min(deadline, time.monotonic() + warmup)
        while time.monotonic() < warm:
            for msg in core.poll():
                if msg.get("type") == "consent.request":
                    raise Refused(f"Wingsuit asks for consent first: {msg.get('text', '')}")
                if msg.get("type") == "bar.state":
                    before = msg
        if before and before.get("kind") == "waiting" and before.get("feedback") == "problem":
            raise Refused(f"Wingsuit is not ready: {before.get('text', '')}")
        core.send({"type": "user.task", "text": instruction, "t_ns": now_ns()})
        watch.sent(time.monotonic())
        while True:
            verdict = watch.verdict(time.monotonic())
            if verdict:
                break
            if time.monotonic() >= deadline:
                raise TimeoutError
            for msg in core.poll():
                watch.feed(msg, time.monotonic())
    except Refused as e:
        out.update(outcome="failed", reason=str(e))
        code, say = 1, f"wingsuit: {e}"
    except TimeoutError:
        shown = watch.shown()
        reason = f"gave up after {timeout_s}s" + (f"; the bar said: {shown}" if shown else "")
        out.update(outcome="failed", reason=reason)
        code, say = TIMED_OUT, f"wingsuit: {reason}"
    else:
        out["outcome"] = verdict.outcome
        code, say = CODES[verdict.outcome], ""
        if verdict.outcome == "answered":
            out["answer"] = verdict.text
        elif verdict.outcome == "asked":
            out["question"] = verdict.text
            say = f"wingsuit: asked: {verdict.text}"
        elif verdict.outcome == "failed":
            out["reason"] = verdict.text
            say = f"wingsuit: {verdict.text}"
        elif verdict.outcome in ("unsure", "ended"):
            out["reason"] = verdict.text or "it went quiet with nothing to show"
    finally:
        if core:
            core.close(stop=verdict is None or verdict.outcome in ("asked", "failed"))
            if env.get("QA_ASK_TRACES"):
                core.keep(env["QA_ASK_TRACES"], env.get("QA_TASK") or "task")
            core.remove()
    out["steps"] = watch.steps()
    if watch.ocr:
        out["ocr_requests"] = watch.ocr
    return out, code, say


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["do"])
    parser.add_argument("--json", action="store_true", required=True)
    parser.add_argument("--timeout-s", type=int, required=True)
    parser.add_argument("instruction")
    args = parser.parse_args(argv)
    out, code, say = run(args.instruction, args.timeout_s, dict(os.environ))
    print(json.dumps(out), flush=True)
    if say:
        print(say, file=sys.stderr)
    return code


if __name__ == "__main__":
    sys.exit(main())
