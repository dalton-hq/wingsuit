#!/usr/bin/env python3
"""A short montage of the pill's real states, one per beat, for the end of the launch video.

    scripts/launch/pill-montage.py [--snapshots DIR] [--out FILE] [--theme dark] [--size 1920x1080]

The states are the app's own UI as `make -C shell snapshots` renders it (shell/build/snapshots/
pill-*-dark.png): nothing is drawn by hand and nothing is recorded. Each pill is cut out of its
snapshot (the capsule only, without the snapshot's backdrop), set on the video's wall with a soft
shadow, and held for whole beats of the 128 BPM grid: 12 beats, 3 bars, 5.6 s. A small line at
the bottom says it's the app's UI. The shoot log says so too.

Writes an H.264 MP4 at 60 fps (no audio; the cut has the music). Needs ffmpeg, numpy and Pillow.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(HERE))

# The order tells the story: idle, you talk, it thinks, acts, runs two agents, asks, counts down, done.
STATES = [
    ("pill-idle", 1),
    ("pill-listening", 2),
    ("pill-thinking", 1),
    ("pill-acting", 1),
    ("pill-agents", 2),
    ("pill-waiting", 1),
    ("pill-confirm", 2),
    ("pill-done", 2),
]
# Where the capsule sits in a bar snapshot (2x pixels): 58 px in from each side, rows 59..122.
INSET_X, TOP, BOTTOM = 58, 59, 123  # BOTTOM is exclusive
LABEL = "Wingsuit's pill, as the app draws it"


def plan(states=STATES, bpm: float = 128, fps: int = 60) -> list[tuple[str, int, int]]:
    """(state, first frame, end frame) for each state; every change is on the beat grid."""
    beat = 60.0 / bpm
    out, beats = [], 0
    for name, n in states:
        start = round(beats * beat * fps)
        beats += n
        out.append((name, start, round(beats * beat * fps)))
    return out


def capsule(img):
    """The pill alone, with transparent corners, cut from a bar snapshot."""
    import art

    img = img.convert("RGBA")
    box = (INSET_X, TOP, img.width - INSET_X, BOTTOM)
    pill = img.crop(box)
    mask = art.rounded_mask(pill.width, pill.height, pill.height / 2)
    pill.putalpha(mask)
    return pill


def frame(pill, w: int, h: int, label_font):
    from PIL import Image, ImageDraw, ImageFilter

    import art

    bg = art.wall(w, h).convert("RGBA")
    scale = min(h * 0.16 / pill.height, w * 0.8 / pill.width)
    pw, ph = round(pill.width * scale), round(pill.height * scale)
    big = pill.resize((pw, ph), Image.LANCZOS)
    x, y = (w - pw) // 2, (h - ph) // 2
    shadow = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle((x + 4, y + ph * 0.12, x + pw - 4, y + ph * 1.1), radius=ph / 2, fill=(0, 0, 0, 140))
    bg = Image.alpha_composite(bg, shadow.filter(ImageFilter.GaussianBlur(max(2, h // 40))))
    bg.alpha_composite(big, (x, y))
    text = art.text_image(LABEL, label_font, (255, 255, 255))
    faded = text.copy()
    faded.putalpha(text.getchannel("A").point(lambda a: a * 0.55))
    bg.alpha_composite(faded, ((w - text.width) // 2, h - text.height - round(h * 0.07)))
    return bg.convert("RGB")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--snapshots", type=Path, default=REPO / "shell" / "build" / "snapshots")
    ap.add_argument("--out", type=Path, default=REPO / "docs" / "launch" / "media" / "pill-montage.mp4")
    ap.add_argument("--theme", default="dark", choices=("dark", "light"))
    ap.add_argument("--size", default="1920x1080")
    ap.add_argument("--bpm", type=float, default=128)
    a = ap.parse_args(argv)

    from PIL import Image

    import art

    w, h = (int(v) for v in a.size.lower().split("x"))
    missing = [n for n, _ in STATES if not (a.snapshots / f"{n}-{a.theme}.png").is_file()]
    if missing:
        print(f"pill-montage: {a.snapshots} lacks {', '.join(missing)}; run make -C shell snapshots", file=sys.stderr)
        return 1
    label_font = art.font(max(12, h * 0.022), 500)
    steps = plan(STATES, a.bpm, 60)
    with tempfile.TemporaryDirectory(prefix="pill-montage-") as tmp:
        inputs, chains = [], []
        for k, (name, start, end) in enumerate(steps):
            png = Path(tmp) / f"{k:02d}.png"
            frame(capsule(Image.open(a.snapshots / f"{name}-{a.theme}.png")), w, h, label_font).save(png)
            inputs += ["-loop", "1", "-framerate", "60", "-i", str(png)]
            chains.append(f"[{k}:v]trim=end_frame={end - start},setpts=PTS-STARTPTS,format=yuv420p[v{k}]")
        concat = "".join(f"[v{k}]" for k in range(len(steps))) + f"concat=n={len(steps)}:v=1:a=0[out]"
        a.out.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            ["ffmpeg", "-nostdin", "-v", "error", "-y", *inputs, "-filter_complex", ";".join(chains + [concat]),
             "-map", "[out]", "-r", "60", "-c:v", "libx264", "-preset", "slow", "-crf", "16", "-bf", "0",
             "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(a.out)],
            check=True,
        )
    secs = steps[-1][2] / 60
    print(f"wrote {a.out}: {len(steps)} pill states, {secs:.3f} s, one cut per beat at {a.bpm:g} BPM")
    print("label it as the app's own UI (rendered by make -C shell snapshots), not a recording")
    return 0


if __name__ == "__main__":
    sys.exit(main())
