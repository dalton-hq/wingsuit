"""The launch video's edit list: shots on a beat grid, how each fills its slot, and captions.

An edit list is JSON (see docs/launch/edit-list.json and docs/launch/media/README.md):

    {
      "bpm": 128, "bars": 16, "fps": 60,
      "music": "media/music.wav",          # paths are relative to the edit list
      "out": "media/wingsuit-launch",      # -> wingsuit-launch-16x9.mp4, -1x1.mp4, .srt
      "max_speed": 2.0,                    # the most any shot may be sped up
      "vars": {"repo_url": "<repo-url>"},  # {repo_url} in card and caption text
      "shots": [
        {"name": "hook", "bars": 1, "src": "raw/take-1.mov", "in": 3.2,
         "captions": [{"text": "reply to Dana ...", "label": "You typed", "at": 0}]},
        {"name": "wait", "bars": 2, "src": "raw/take-1.mov", "in": 9.0, "out": 14.6, "fit": "ramp"},
        {"name": "end", "bars": 1, "card": {"lines": [{"text": "Wingsuit", "style": "title"}]}}
      ]
    }

A shot lasts `bars` (and/or `beats`); the shots must fill the video exactly, so every cut lands on
the grid. `fit` says how the source fills the slot:

    trim   (default) real time from `in`; the source must be long enough
    hold   real time from `in` to `out`, then the last frame holds
    speed  all of `in`..`out` at one constant speed
    ramp   all of `in`..`out`, starting and ending at real time and fastest in the middle

Caption `at`/`until` are beats from the shot's start. A caption runs until the next caption in its
shot, or to the end of the shot.

Pure Python, no third-party imports: tests/test_edl.py covers it.
"""

from __future__ import annotations

import json
import math
import re
from dataclasses import dataclass, field
from pathlib import Path

FITS = ("trim", "hold", "speed", "ramp")
RAMP_STEPS = 12
POSITIONS = ("top", "bottom")


class EditError(ValueError):
    """The edit list is wrong; the message says where and how to fix it."""


@dataclass
class Piece:
    """A stretch of source played at one speed."""

    src_start: float
    src_end: float
    out_dur: float
    speed: float


@dataclass
class Caption:
    text: str
    label: str | None
    start: float
    end: float
    position: str = "top"


@dataclass
class Shot:
    name: str
    index: int
    start: float
    end: float
    frame_start: int
    frame_end: int
    kind: str  # "footage" or "card"
    src: Path | None = None
    fit: str = "trim"
    pieces: list[Piece] = field(default_factory=list)
    hold: float = 0.0
    crop: list[float] | None = None
    card: dict | None = None
    captions: list[Caption] = field(default_factory=list)

    @property
    def duration(self) -> float:
        return self.end - self.start

    @property
    def frames(self) -> int:
        return self.frame_end - self.frame_start

    @property
    def sped_up(self) -> bool:
        return any(p.speed > 1.001 for p in self.pieces)


@dataclass
class Plan:
    bpm: float
    bars: int
    fps: int
    music: Path
    out: Path
    max_speed: float
    shots: list[Shot]

    @property
    def beat(self) -> float:
        return 60.0 / self.bpm

    @property
    def bar(self) -> float:
        return 4 * self.beat

    @property
    def length(self) -> float:
        return self.bars * self.bar

    @property
    def frames(self) -> int:
        return round(self.length * self.fps)

    @property
    def captions(self) -> list[Caption]:
        return [c for s in self.shots for c in s.captions]


def load(path: Path, overrides: dict[str, str] | None = None) -> Plan:
    path = Path(path)
    try:
        data = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as e:
        raise EditError(f"{path}: {e}") from e
    if overrides:
        data["overrides"] = overrides
    return parse(data, path.parent)


def _num(value, what: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise EditError(f"{what} must be a number, not {value!r}")
    return float(value)


def _path(value: str, base: Path) -> Path:
    p = Path(str(value)).expanduser()
    return p if p.is_absolute() else base / p


def _fill(text: str, values: dict[str, str]) -> str:
    return re.sub(r"\{(\w+)\}", lambda m: values.get(m.group(1), m.group(0)), text)


def ramp_pieces(src_start: float, src_dur: float, out_dur: float, steps: int = RAMP_STEPS) -> list[Piece]:
    """Speeds that start and end near 1x and peak in the middle (a sin^2 bump), using exactly
    `src_dur` of source over exactly `out_dur` of screen time."""
    mid = [(k + 0.5) / steps for k in range(steps)]
    bump = [math.sin(math.pi * u) ** 2 for u in mid]
    extra = (src_dur / out_dur - 1.0) / (sum(bump) / steps)
    speeds = [1.0 + extra * b for b in bump]
    d = out_dur / steps
    pieces, t = [], src_start
    for k, v in enumerate(speeds):
        end = src_start + src_dur if k == steps - 1 else t + d * v
        pieces.append(Piece(t, end, d, v))
        t = end
    return pieces


def parse(data: dict, base: Path, overrides: dict[str, str] | None = None) -> Plan:
    overrides = overrides or data.get("overrides") or {}
    values = {**{k: str(v) for k, v in (data.get("vars") or {}).items()}, **overrides}
    bpm = _num(data.get("bpm", 128), "bpm")
    bars = int(_num(data.get("bars", 16), "bars"))
    fps = int(_num(data.get("fps", 60), "fps"))
    max_speed = _num(data.get("max_speed", 2.0), "max_speed")
    if "music" not in data or "out" not in data:
        raise EditError("the edit list needs \"music\" and \"out\"")
    shots_in = data.get("shots") or []
    if not shots_in:
        raise EditError("the edit list has no shots")

    beat = 60.0 / bpm
    total_beats = sum(
        _num(s.get("bars", 0), f"shot {i + 1} bars") * 4 + _num(s.get("beats", 0), f"shot {i + 1} beats")
        for i, s in enumerate(shots_in)
    )
    if abs(total_beats - bars * 4) > 1e-6:
        raise EditError(
            f"the shots add up to {total_beats / 4:g} bars ({total_beats:g} beats), but the video is {bars} bars: "
            "change a shot's bars or beats so every cut stays on the grid"
        )

    shots: list[Shot] = []
    beats_done = 0.0
    for i, s in enumerate(shots_in):
        name = str(s.get("name") or f"shot {i + 1}")
        n_beats = _num(s.get("bars", 0), f"{name}: bars") * 4 + _num(s.get("beats", 0), f"{name}: beats")
        if n_beats <= 0:
            raise EditError(f"{name}: a shot needs at least one beat")
        start = beats_done * beat
        end = (beats_done + n_beats) * beat
        shot = Shot(
            name=name,
            index=i,
            start=start,
            end=end,
            frame_start=round(start * fps),
            frame_end=round(end * fps),
            kind="card" if "card" in s else "footage",
        )
        if "card" in s and "src" in s:
            raise EditError(f"{name}: a shot has a src or a card, not both")
        if "card" in s:
            card = dict(s["card"])
            lines = card.get("lines") or []
            if not lines:
                raise EditError(f"{name}: a card needs lines")
            card["lines"] = [{**ln, "text": _fill(str(ln.get("text", "")), values)} for ln in lines]
            shot.card = card
        elif "src" in s:
            _footage(shot, s, base, max_speed)
        else:
            raise EditError(f"{name}: a shot needs a src or card")
        shot.captions = _captions(shot, s.get("captions") or [], beat, values)
        shots.append(shot)
        beats_done += n_beats

    return Plan(
        bpm=bpm,
        bars=bars,
        fps=fps,
        music=_path(data["music"], base),
        out=_path(data["out"], base),
        max_speed=max_speed,
        shots=shots,
    )


def _footage(shot: Shot, s: dict, base: Path, max_speed: float) -> None:
    name, dur = shot.name, shot.duration
    shot.src = _path(s["src"], base)
    fit = s.get("fit", "trim")
    if fit not in FITS:
        raise EditError(f"{name}: fit must be one of {', '.join(FITS)}, not {fit!r}")
    shot.fit = fit
    crop = s.get("crop")
    if crop is not None:
        if not isinstance(crop, list) or len(crop) != 4:
            raise EditError(f"{name}: crop is [x, y, width, height] in source pixels")
        shot.crop = [_num(v, f"{name}: crop") for v in crop]
    t_in = _num(s.get("in", 0.0), f"{name}: in")
    t_out = _num(s["out"], f"{name}: out") if "out" in s else None
    src = None if t_out is None else t_out - t_in
    if src is not None and src <= 0:
        raise EditError(f"{name}: out must be after in")

    if fit == "trim":
        if src is not None and src < dur - 1e-6:
            raise EditError(
                f"{name}: in..out gives {src:.3f} s of source, but a trim needs {dur:.3f} s; "
                "move in or out, or use fit hold, speed or ramp"
            )
        shot.pieces = [Piece(t_in, t_in + dur, dur, 1.0)]
    elif fit == "hold":
        if src is None:
            raise EditError(f"{name}: hold needs out")
        play = min(src, dur)
        shot.pieces = [Piece(t_in, t_in + play, play, 1.0)]
        shot.hold = dur - play
    elif fit == "speed":
        if src is None:
            raise EditError(f"{name}: speed needs out")
        v = src / dur
        if v > max_speed + 1e-9:
            raise EditError(f"{name}: in..out needs {v:.2f}x, over max_speed {max_speed:.1f}; use more bars or less source")
        shot.pieces = [Piece(t_in, t_out, dur, v)]
    else:  # ramp
        if src is None:
            raise EditError(f"{name}: ramp needs out")
        if src <= dur + 1e-6:
            raise EditError(f"{name}: a ramp needs more source than screen time ({src:.3f} s for {dur:.3f} s)")
        pieces = ramp_pieces(t_in, src, dur)
        peak = max(p.speed for p in pieces)
        if peak > max_speed + 0.05:
            raise EditError(f"{name}: the ramp's peak is {peak:.2f}x, over max_speed {max_speed:.1f}; use more bars or less source")
        shot.pieces = pieces


def _captions(shot: Shot, raw: list[dict], beat: float, values: dict[str, str]) -> list[Caption]:
    out: list[Caption] = []
    n_beats = shot.duration / beat
    items = sorted(raw, key=lambda c: _num(c.get("at", 0), f"{shot.name}: caption at"))
    for k, c in enumerate(items):
        at = _num(c.get("at", 0), f"{shot.name}: caption at")
        if "until" in c:
            until = _num(c["until"], f"{shot.name}: caption until")
        elif k + 1 < len(items):
            until = _num(items[k + 1].get("at", 0), f"{shot.name}: caption at")
        else:
            until = n_beats
        if at < 0 or until > n_beats + 1e-6 or until <= at:
            raise EditError(
                f"{shot.name}: caption {c.get('text', '')!r} must stay inside its shot (0..{n_beats:g} beats), "
                f"got {at:g}..{until:g}"
            )
        position = c.get("position", "top")
        if position not in POSITIONS:
            raise EditError(f"{shot.name}: caption position is top or bottom")
        cap = Caption(
            text=_fill(str(c.get("text", "")), values),
            label=c.get("label"),
            start=shot.start + at * beat,
            end=shot.start + until * beat,
            position=position,
        )
        if out and cap.start < out[-1].end - 1e-9:
            raise EditError(f"{shot.name}: captions {out[-1].text!r} and {cap.text!r} overlap")
        out.append(cap)
    return out


def _stamp(t: float) -> str:
    ms = int(round(t * 1000))
    h, ms = divmod(ms, 3_600_000)
    m, ms = divmod(ms, 60_000)
    s, ms = divmod(ms, 1000)
    return f"{h:02d}:{m:02d}:{s:02d},{ms:03d}"


def srt(captions: list[Caption]) -> str:
    """SubRip text, for uploading captions next to the video (X accepts .srt)."""
    return "\n".join(f"{i}\n{_stamp(c.start)} --> {_stamp(c.end)}\n{c.text}\n" for i, c in enumerate(captions, 1))
