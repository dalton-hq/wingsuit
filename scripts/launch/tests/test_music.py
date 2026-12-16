"""Tests for scripts/launch/make-music.py, the launch soundtrack made in code.

Hermetic: renders into a temp dir, plays nothing, touches no network.
Run with `make test-launch` (or `python3 -m unittest discover -s scripts/launch/tests`).
"""

import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
import wave
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
SCRIPT = HERE.parent / "make-music.py"

RATE = 48_000
BPM = 128
BEAT = 60 / BPM  # 0.46875 s
BAR = 4 * BEAT  # 1.875 s


def render(out_dir: Path, *extra: str) -> Path:
    wav = out_dir / "music.wav"
    subprocess.run(
        [sys.executable, str(SCRIPT), "--out", str(wav), *extra],
        check=True,
        capture_output=True,
    )
    return wav


def read_wav(path: Path) -> tuple[wave._wave_params, np.ndarray]:
    with wave.open(str(path), "rb") as w:
        params = w.getparams()
        raw = w.readframes(params.nframes)
    data = np.frombuffer(raw, dtype="<i2").reshape(-1, params.nchannels).astype(np.float64) / 32768.0
    return params, data


def db(x: float) -> float:
    return 20 * np.log10(max(x, 1e-12))


def rms(x: np.ndarray) -> float:
    return float(np.sqrt(np.mean(np.square(x))))


def band(mono: np.ndarray, lo: float, hi: float) -> np.ndarray:
    """A brick-wall band-pass in the frequency domain (fine for analysis)."""
    spec = np.fft.rfft(mono)
    freqs = np.fft.rfftfreq(len(mono), 1 / RATE)
    spec[(freqs < lo) | (freqs > hi)] = 0
    return np.fft.irfft(spec, n=len(mono))


def window(x: np.ndarray, start: float, end: float) -> np.ndarray:
    return x[int(round(start * RATE)) : int(round(end * RATE))]


def ebur128(path: Path, start: float | None = None, end: float | None = None) -> str:
    """ffmpeg's EBU R128 summary for `path`, or for the [start, end) part of it."""
    af = "ebur128=peak=true" if start is None else f"atrim={start}:{end},ebur128=peak=true"
    out = subprocess.run(
        ["ffmpeg", "-hide_banner", "-nostats", "-i", str(path), "-af", af, "-f", "null", "-"],
        check=True,
        capture_output=True,
        text=True,
    ).stderr
    return out[out.rindex("Summary:") :]


def lufs(path: Path, start: float | None = None, end: float | None = None) -> float:
    return float(ebur128(path, start, end).split("I:")[1].split("LUFS")[0])


class MusicTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix="wingsuit-music-"))
        cls.wav = render(cls.tmp)
        cls.params, cls.data = read_wav(cls.wav)
        cls.mono = cls.data.mean(axis=1)
        cls.low = band(cls.mono, 30, 150)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def test_format_is_48k_stereo_16_bit_and_exactly_30_seconds(self):
        self.assertEqual(self.params.framerate, RATE)
        self.assertEqual(self.params.nchannels, 2)
        self.assertEqual(self.params.sampwidth, 2)
        # 30.000 s +- 1 ms
        self.assertAlmostEqual(self.params.nframes / RATE, 30.0, delta=0.001)

    def test_peak_is_at_most_minus_one_dbfs(self):
        self.assertLessEqual(db(np.abs(self.data).max()), -1.0)

    def test_same_bytes_on_every_run(self):
        other = self.tmp / "again"
        other.mkdir(exist_ok=True)
        again = render(other)
        self.assertEqual(
            hashlib.sha256(self.wav.read_bytes()).hexdigest(),
            hashlib.sha256(again.read_bytes()).hexdigest(),
        )

    def test_a_clear_downbeat_at_zero(self):
        # Loud from the first 50 ms: no fade-in, no intro.
        self.assertGreater(db(rms(window(self.mono, 0.0, 0.05))), -20)
        first = int(np.argmax(np.abs(self.mono) > 0.05))
        self.assertLess(first / RATE, 0.005)

    def test_kick_lands_on_every_beat_except_the_breakdown_bar(self):
        missed = []
        for b in range(16 * 4):
            t = b * BEAT
            bar = b // 4 + 1
            if bar == 13:  # the kick drops out for shot 8
                continue
            if bar == 16 and b % 4 != 0:  # only the last hit in bar 16
                continue
            if t < 0.03:
                continue
            before = rms(window(self.low, t - 0.03, t - 0.002))
            after = rms(window(self.low, t + 0.002, t + 0.04))
            if after < 2 * before:
                missed.append(round(t, 3))
        self.assertEqual(missed, [], "beats without a kick onset")

    def test_bar_13_drops_the_kick(self):
        bar12 = rms(window(self.low, 11 * BAR, 12 * BAR))
        bar13 = rms(window(self.low, 12 * BAR, 13 * BAR))
        self.assertLess(db(bar13), db(bar12) - 6)

    def test_the_lift_at_15_seconds_is_louder_and_brighter(self):
        # Louder as a listener hears it (LUFS, which discounts the kick's lows), and brighter.
        if shutil.which("ffmpeg") is None:
            self.skipTest("ffmpeg is needed to measure loudness")
        self.assertGreater(lufs(self.wav, 15.0, 22.5), lufs(self.wav, 7.5, 15.0) + 1.5)
        hi_before = rms(band(window(self.mono, 7.5, 15.0), 6000, 20000))
        hi_after = rms(band(window(self.mono, 15.0, 22.5), 6000, 20000))
        self.assertGreater(db(hi_after), db(hi_before) + 3.0)

    def test_one_clean_last_hit_at_28_125_then_silence_by_30(self):
        hit = 15 * BAR  # 28.125 s
        # The loudest 50 ms from 27 s on starts at the hit.
        starts = np.arange(27.0, 29.95, 0.005)
        energy = [rms(window(self.mono, t, t + 0.05)) for t in starts]
        self.assertAlmostEqual(float(starts[int(np.argmax(energy))]), hit, delta=0.03)
        # Nothing new starts after the hit: the tail only decays.
        tail = [rms(window(self.mono, t, t + 0.25)) for t in np.arange(hit + 0.25, 29.75, 0.25)]
        self.assertTrue(all(b <= a * 1.05 for a, b in zip(tail, tail[1:])), tail)
        self.assertLess(db(rms(window(self.mono, 29.9, 30.0))), -50)

    def test_about_minus_14_lufs_with_true_peak_under_minus_1(self):
        if shutil.which("ffmpeg") is None:
            self.skipTest("ffmpeg is needed to measure loudness")
        summary = ebur128(self.wav)
        loudness = float(summary.split("I:")[1].split("LUFS")[0])
        true_peak = float(summary.split("Peak:")[1].split("dBFS")[0])
        self.assertAlmostEqual(loudness, -14.0, delta=0.7)
        self.assertLessEqual(true_peak, -1.0)

    def test_mp3_is_320_kbps(self):
        if shutil.which("ffprobe") is None or (shutil.which("lame") is None and shutil.which("ffmpeg") is None):
            self.skipTest("ffprobe and lame or ffmpeg are needed for the mp3 check")
        out = self.tmp / "mp3"
        out.mkdir()
        wav = render(out, "--mp3")
        mp3 = wav.with_suffix(".mp3")
        self.assertTrue(mp3.exists())
        probe = json.loads(
            subprocess.run(
                ["ffprobe", "-v", "error", "-show_streams", "-show_format", "-of", "json", str(mp3)],
                check=True,
                capture_output=True,
                text=True,
            ).stdout
        )
        stream = probe["streams"][0]
        self.assertEqual(stream["codec_name"], "mp3")
        self.assertEqual(int(stream["bit_rate"]), 320_000)
        self.assertAlmostEqual(float(probe["format"]["duration"]), 30.0, delta=0.06)


if __name__ == "__main__":
    unittest.main()
