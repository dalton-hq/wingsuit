"""Tests for scripts/launch/pill-montage.py: the app's real pill states, cut on the beat.

Hermetic: the "snapshots" are synthetic PNGs shaped like `make -C shell snapshots` output (a
backdrop with a dark capsule at the same place), written to a temp dir. Skips without ffmpeg,
numpy or Pillow.
"""

import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
LAUNCH = HERE.parent
SCRIPT = LAUNCH / "pill-montage.py"
FPS, BEAT = 60, 60 / 128


def load():
    sys.path.insert(0, str(LAUNCH))
    spec = importlib.util.spec_from_file_location("pill_montage", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def fake_snapshot(path: Path, width: int, shade: int) -> None:
    from PIL import Image, ImageDraw

    img = Image.new("RGBA", (width, 180), (66, 54, 88, 255))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((58, 60, width - 59, 121), radius=31, fill=(35, 32, 43, 255), outline=(90, 90, 110, 255))
    d.rectangle((90, 80, 90 + shade, 100), fill=(200, 200, 210, 255))  # the state's "text"
    img.save(path)


class PlanTest(unittest.TestCase):
    def test_states_fill_three_bars_and_change_on_the_beat(self):
        m = load()
        plan = m.plan(m.STATES, bpm=128, fps=FPS)
        self.assertEqual(sum(b for _, b in m.STATES), 12)
        starts = [s for _, s, _ in plan]
        self.assertEqual(starts[0], 0)
        beats = 0
        for (name, beats_n), (_, start, end) in zip(m.STATES, plan):
            self.assertEqual(start, round(beats * BEAT * FPS), name)
            beats += beats_n
            self.assertEqual(end, round(beats * BEAT * FPS), name)
        self.assertEqual(plan[-1][2], round(12 * BEAT * FPS))
        self.assertTrue(4.0 <= plan[-1][2] / FPS <= 6.0)

    def test_only_real_states_from_the_app(self):
        m = load()
        for name, _ in m.STATES:
            self.assertRegex(name, r"^pill-[a-z-]+$")

    def test_montage_shows_window_takeover_instead_of_the_retired_confirmation(self):
        states = [name for name, _ in load().STATES]
        self.assertIn("pill-paused", states)
        self.assertFalse(any(name.startswith("pill-confirm") for name in states))

    def test_the_capsule_is_found(self):
        m = load()
        tmp = Path(tempfile.mkdtemp())
        fake_snapshot(tmp / "p.png", 400, 40)
        from PIL import Image

        pill = m.capsule(Image.open(tmp / "p.png"))
        self.assertEqual(pill.size, (400 - 58 - 58, 64))
        self.assertEqual(pill.getpixel((0, 0))[3], 0)  # outside the capsule's round end
        self.assertEqual(pill.getpixel((pill.width // 2, pill.height // 2))[3], 255)


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "ffmpeg is needed")
class RenderTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            import numpy  # noqa: F401
            import PIL  # noqa: F401
        except ImportError as e:  # pragma: no cover
            raise unittest.SkipTest(f"{e.name} is needed")
        m = load()
        cls.tmp = Path(tempfile.mkdtemp(prefix="wingsuit-montage-"))
        snaps = cls.tmp / "snaps"
        snaps.mkdir()
        for k, (name, _) in enumerate(m.STATES):
            fake_snapshot(snaps / f"{name}-dark.png", 300 + 40 * k, 10 + 12 * k)
        cls.out = cls.tmp / "montage.mp4"
        cls.r = subprocess.run(
            [sys.executable, str(SCRIPT), "--snapshots", str(snaps), "--out", str(cls.out), "--size", "640x360"],
            capture_output=True, text=True,
        )
        cls.m = m

    def test_renders(self):
        self.assertEqual(self.r.returncode, 0, self.r.stderr)
        info = json.loads(subprocess.run(
            ["ffprobe", "-v", "error", "-count_frames", "-show_streams", "-of", "json", str(self.out)],
            check=True, capture_output=True, text=True).stdout)
        v = info["streams"][0]
        self.assertEqual((v["width"], v["height"]), (640, 360))
        self.assertEqual(int(v["nb_read_frames"]), round(12 * BEAT * FPS))
        self.assertEqual(v["r_frame_rate"], "60/1")

    def test_it_cuts_exactly_on_each_beat(self):
        plan = self.m.plan(self.m.STATES, bpm=128, fps=FPS)
        raw = subprocess.run(
            ["ffmpeg", "-v", "error", "-i", str(self.out), "-f", "rawvideo", "-pix_fmt", "gray", "-"],
            check=True, capture_output=True).stdout
        n = 640 * 360
        frames = [raw[i * n:(i + 1) * n] for i in range(len(raw) // n)]

        band = slice(640 * 140, 640 * 220)  # the rows the pill sits on

        def diff(a, b):
            a, b = a[band], b[band]
            return sum(abs(x - y) for x, y in zip(a, b)) / len(a)

        for _, start, _ in plan[1:]:
            self.assertGreater(diff(frames[start - 1], frames[start]), 1.0, f"no cut at frame {start}")
            self.assertLess(diff(frames[start], frames[start + 1]), 0.5, f"a change inside a state at {start}")

    def test_says_what_it_is(self):
        self.assertIn("the app's own UI", self.r.stdout)
