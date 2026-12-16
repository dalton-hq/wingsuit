"""End-to-end test of scripts/launch/cut-video.sh on placeholder footage made with ffmpeg.

Hermetic: makes its own footage (ffmpeg test sources) and music in a temp dir, plays nothing and
touches no network. Takes about a minute. Skips if ffmpeg, numpy or Pillow is missing.
"""

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
LAUNCH = HERE.parent
sys.path.insert(0, str(LAUNCH))

import edl  # noqa: E402

FIXTURE = HERE / "fixtures" / "placeholder-edit.json"
FPS = 60


def run(*cmd, **kw):
    return subprocess.run([str(c) for c in cmd], check=True, capture_output=True, text=True, **kw)


def probe(path: Path) -> dict:
    return json.loads(
        run(
            "ffprobe", "-v", "error", "-count_frames", "-show_streams", "-show_format", "-of", "json", path
        ).stdout
    )


def luma_plane(video: Path, frame: int, width: int, height: int) -> bytes:
    """The Y plane of frame `frame`, straight from the stream (no range conversion)."""
    raw = subprocess.run(
        [
            "ffmpeg", "-v", "error", "-i", str(video), "-vf", f"select=eq(n\\,{frame})",
            "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-",
        ],
        check=True,
        capture_output=True,
    ).stdout
    return raw[: width * height]


def region_mean(plane: bytes, width: int, box) -> float:
    x, y, w, h = (int(round(v)) for v in box)
    total = 0
    for row in range(y, y + h):
        total += sum(plane[row * width + x : row * width + x + w])
    return total / (w * h)


def region_diff(a: bytes, b: bytes, width: int, box) -> float:
    x, y, w, h = (int(round(v)) for v in box)
    total = 0
    for row in range(y, y + h):
        ra = a[row * width + x : row * width + x + w]
        rb = b[row * width + x : row * width + x + w]
        total += sum(abs(p - q) for p, q in zip(ra, rb))
    return total / (w * h)


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "ffmpeg is needed")
class CutVideoTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            import numpy  # noqa: F401
            import PIL  # noqa: F401
        except ImportError as e:  # pragma: no cover
            raise unittest.SkipTest(f"{e.name} is needed")
        cls.tmp = Path(tempfile.mkdtemp(prefix="wingsuit-cut-"))
        run(LAUNCH / "make-placeholder-footage.sh", cls.tmp / "footage")
        run(sys.executable, LAUNCH / "make-music.py", "--out", cls.tmp / "music.wav")
        shutil.copy(FIXTURE, cls.tmp / "edit.json")
        cls.result = run(
            LAUNCH / "cut-video.sh", cls.tmp / "edit.json", "--keep-work", "--preset", "veryfast",
            "--var", "repo_url=github.com/example/wingsuit",
        )
        cls.plan = edl.load(cls.tmp / "edit.json")
        stem = cls.tmp / "render" / "placeholder-launch"
        cls.wide = stem.parent / (stem.name + "-16x9.mp4")
        cls.square = stem.parent / (stem.name + "-1x1.mp4")
        cls.srt = stem.parent / (stem.name + ".srt")
        cls.work = stem.parent / (stem.name + "-work")
        cls.layout = json.loads((cls.work / "plan.json").read_text())

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def streams(self, path):
        info = probe(path)
        video = next(s for s in info["streams"] if s["codec_type"] == "video")
        audio = next(s for s in info["streams"] if s["codec_type"] == "audio")
        return info, video, audio

    def test_wide_is_1080p_h264_60fps_exactly_30_s(self):
        info, video, audio = self.streams(self.wide)
        self.assertEqual((video["width"], video["height"]), (1920, 1080))
        self.assertEqual(video["codec_name"], "h264")
        self.assertEqual(video["pix_fmt"], "yuv420p")
        self.assertEqual(video["r_frame_rate"], "60/1")
        self.assertEqual(int(video["nb_read_frames"]), 1800)
        self.assertEqual(audio["codec_name"], "aac")
        self.assertEqual(int(audio["sample_rate"]), 48000)
        self.assertEqual(audio["channels"], 2)
        self.assertAlmostEqual(float(audio["duration"]), 30.0, delta=0.03)
        self.assertAlmostEqual(float(info["format"]["duration"]), 30.0, delta=0.03)

    def test_square_version_for_feeds(self):
        _, video, audio = self.streams(self.square)
        self.assertEqual((video["width"], video["height"]), (1080, 1080))
        self.assertEqual(video["codec_name"], "h264")
        self.assertEqual(int(video["nb_read_frames"]), 1800)
        self.assertAlmostEqual(float(audio["duration"]), 30.0, delta=0.03)

    def test_cuts_land_on_the_beat_grid(self):
        out = run(
            "ffmpeg", "-hide_banner", "-i", self.wide, "-vf", "select='gt(scene,0.12)',showinfo", "-f", "null", "-"
        ).stderr
        found = [float(part.split()[0]) for part in out.split("pts_time:")[1:]]
        cuts = [s.start for s in self.plan.shots[1:]]
        tol = 1.5 / FPS
        for c in cuts:
            self.assertTrue(any(abs(f - c) <= tol for f in found), f"no cut found at {c:.3f} s; found {found}")
        cards = [(s.start, s.end) for s in self.plan.shots if s.kind == "card"]
        for f in found:
            on_grid = any(abs(f - c) <= tol for c in cuts)
            in_card = any(a <= f <= b for a, b in cards)
            self.assertTrue(on_grid or in_card, f"a change at {f:.3f} s is off the grid")

    def source_time_at(self, shot_name: str, frame: int) -> float:
        """Reads the placeholder's clock block (luma 16 + 5 x source seconds) in the wide output."""
        shot = next(s for s in self.layout["shots"] if s["name"] == shot_name)
        x, y, w, h = shot["inner"]["16x9"]
        scale = w / shot["source_size"][0]
        box = (x + 24 * scale, y + 24 * scale, 48 * scale, 48 * scale)
        plane = luma_plane(self.wide, frame, 1920, 1080)
        return (region_mean(plane, 1920, box) - 16) / 5

    def test_trim_plays_real_time(self):
        s = next(s for s in self.plan.shots if s.name == "trim")
        self.assertAlmostEqual(self.source_time_at("trim", s.frame_start + 1), 2.0, delta=0.5)
        self.assertAlmostEqual(self.source_time_at("trim", s.frame_end - 2), 2.0 + 3.75, delta=0.5)

    def test_speed_plays_the_whole_range(self):
        s = next(s for s in self.plan.shots if s.name == "speed")
        self.assertAlmostEqual(self.source_time_at("speed", s.frame_start + 1), 1.0, delta=0.5)
        self.assertAlmostEqual(self.source_time_at("speed", s.frame_end - 2), 6.625, delta=0.5)

    def test_ramp_reaches_its_out_point_and_is_symmetric(self):
        s = next(s for s in self.plan.shots if s.name == "ramp")
        self.assertAlmostEqual(self.source_time_at("ramp", s.frame_start + 1), 0.0, delta=0.5)
        self.assertAlmostEqual(self.source_time_at("ramp", (s.frame_start + s.frame_end) // 2), 2.75, delta=0.5)
        self.assertAlmostEqual(self.source_time_at("ramp", s.frame_end - 2), 5.5, delta=0.5)

    def test_hold_freezes_the_last_frame(self):
        s = next(s for s in self.plan.shots if s.name == "hold")
        self.assertAlmostEqual(self.source_time_at("hold", s.frame_end - 2), 11.0, delta=0.5)

    def test_captions_are_burned_in(self):
        clean = self.work / "clean-16x9.mp4"
        for cap, box in zip(self.plan.captions, self.layout["captions"]["16x9"]):
            frame = round((cap.start + cap.end) / 2 * FPS)
            with_cap = luma_plane(self.wide, frame, 1920, 1080)
            without = luma_plane(clean, frame, 1920, 1080)
            self.assertGreater(region_diff(with_cap, without, 1920, box), 15, cap.text)
        # Away from any caption the frames match.
        quiet = round(self.plan.shots[2].start * FPS + 30)
        a = luma_plane(self.wide, quiet, 1920, 1080)
        b = luma_plane(clean, quiet, 1920, 1080)
        self.assertLess(region_diff(a, b, 1920, (0, 0, 1920, 1080)), 2.0)

    def test_srt_next_to_the_video(self):
        self.assertEqual(self.srt.read_text(), edl.srt(self.plan.captions))
        self.assertIn("00:00:01,875 --> 00:00:05,625", self.srt.read_text())

    def test_vars_from_the_command_line_reach_the_end_card(self):
        self.assertIn("github.com/example/wingsuit", json.dumps(self.layout["shots"][-1]["card"]))

    def test_loudness_is_normalized(self):
        out = run(
            "ffmpeg", "-hide_banner", "-nostats", "-i", self.wide, "-af", "ebur128=peak=true", "-f", "null", "-"
        ).stderr
        summary = out[out.rindex("Summary:") :]
        self.assertAlmostEqual(float(summary.split("I:")[1].split("LUFS")[0]), -14.0, delta=0.5)
        self.assertLessEqual(float(summary.split("Peak:")[1].split("dBFS")[0]), -1.0)

    def test_the_summary_says_what_was_sped_up(self):
        self.assertIn("sped up: speed (1.50x), ramp", self.result.stdout)


if __name__ == "__main__":
    unittest.main()
