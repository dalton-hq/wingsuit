#!/usr/bin/env python3
"""The launch video's soundtrack, made in code (docs/launch/music.md, option A).

    python3 scripts/launch/make-music.py                       # docs/launch/media/music.wav
    python3 scripts/launch/make-music.py --mp3                 # ...and music.mp3 at 320 kbps
    python3 scripts/launch/make-music.py --out /tmp/x.wav

30.000 s at exactly 128 BPM, 4/4, 16 bars, in A minor (i-VI-III-VII). Every sound is an oscillator
or seeded noise rendered here: no samples, no loops, no third-party audio. The output is the same
bytes on every run. It needs Python 3 and numpy; the mp3 needs lame (or ffmpeg).

The arrangement follows the storyboard's grid (docs/launch/storyboard.md section 2):

    bar 1        full kit from the first sample, a short riser into bar 2
    bars 2-4     four-on-the-floor kick, offbeat hats, claps, a pumping pad, a plucked arpeggio
    bars 5-8     plus an octave bass; a clap roll and a riser in bar 8
    bars 9-12    the lift at 15.0 s: crash, open hats, 16th hats, the arp an octave up, chord stabs
    bar 13       the kick and bass drop out (shot 8); the pad closes down
    bars 14-15   back in, a riser through bar 15, a breath before the hit
    bar 16       one hit at 28.125 s (kick, crash, the chord), then the tail fades to silence by 30
"""

from __future__ import annotations

import argparse
import shutil
import subprocess
import sys
import wave
from pathlib import Path

try:
    import numpy as np
except ImportError:  # pragma: no cover
    sys.exit("make-music.py needs numpy: python3 -m pip install numpy")

RATE = 48_000
BPM = 128
BEAT = RATE * 60 // BPM  # 22_500 samples, exact at 48 kHz
SIXTEENTH = BEAT // 4  # 5_625
EIGHTH = BEAT // 2
BAR = 4 * BEAT  # 90_000 samples = 1.875 s
BARS = 16
N = BARS * BAR  # 1_440_000 samples = 30.000 s
SEED = 20261216

# A minor: i - VI - III - VII (Am, F, C, G), one chord a bar.
CHORDS = [
    [57, 60, 64, 69],  # Am: A3 C4 E4 A4
    [53, 57, 60, 65],  # F:  F3 A3 C4 F4
    [55, 60, 64, 67],  # C:  G3 C4 E4 G4
    [55, 59, 62, 67],  # G:  G3 B3 D4 G4
]
ROOTS = [33, 29, 36, 31]  # A1, F1, C2, G1

ROOT_DIR = Path(__file__).resolve().parents[2]
DEFAULT_OUT = ROOT_DIR / "docs" / "launch" / "media" / "music.wav"


def hz(midi: float) -> float:
    return 440.0 * 2 ** ((midi - 69) / 12)


def bar_start(bar: int) -> int:
    """Sample index of 1-based `bar`."""
    return (bar - 1) * BAR


def chord_of(bar: int) -> list[int]:
    return CHORDS[(bar - 1) % 4]


def root_of(bar: int) -> int:
    return ROOTS[(bar - 1) % 4]


# --- oscillators -------------------------------------------------------------------------------


def saw(freq: float, n: int, phase0: float = 0.0) -> np.ndarray:
    """A band-limited saw (PolyBLEP), -1..1."""
    dt = freq / RATE
    t = (phase0 + dt * np.arange(n)) % 1.0
    y = 2.0 * t - 1.0
    lo = t < dt
    x = t[lo] / dt
    y[lo] -= x + x - x * x - 1.0
    hi = t > 1.0 - dt
    x = (t[hi] - 1.0) / dt
    y[hi] -= x * x + x + x + 1.0
    return y


def sine(freq: float, n: int, phase0: float = 0.0) -> np.ndarray:
    return np.sin(2 * np.pi * (phase0 + freq * np.arange(n) / RATE))


def exp_env(n: int, tau_s: float, attack_s: float = 0.002) -> np.ndarray:
    t = np.arange(n) / RATE
    env = np.exp(-t / tau_s)
    a = max(1, int(attack_s * RATE))
    env[:a] *= np.linspace(0.0, 1.0, a, endpoint=False)
    return env


# --- filters -----------------------------------------------------------------------------------


def fft_filter(x: np.ndarray, lo: float | None = None, hi: float | None = None, soft: float = 0.25) -> np.ndarray:
    """A zero-phase band filter with smooth (raised-cosine, `soft` octaves) edges."""
    n = len(x)
    size = 1 << (n - 1).bit_length()
    spec = np.fft.rfft(x, size)
    f = np.fft.rfftfreq(size, 1 / RATE)
    gain = np.ones_like(f)
    with np.errstate(divide="ignore"):
        octs = np.log2(np.maximum(f, 1e-3))
    if lo is not None:
        edge = np.clip((octs - (np.log2(lo) - soft)) / soft, 0, 1)
        gain *= 0.5 - 0.5 * np.cos(np.pi * edge)
    if hi is not None:
        edge = np.clip(((np.log2(hi) + soft) - octs) / soft, 0, 1)
        gain *= 0.5 - 0.5 * np.cos(np.pi * edge)
    return np.fft.irfft(spec * gain, size)[:n]


_KERNELS: dict[int, np.ndarray] = {}
TAPS = 129
BLOCK = 256


def _lowpass_kernel(cutoff: float) -> np.ndarray:
    key = int(round(cutoff))
    k = _KERNELS.get(key)
    if k is None:
        m = np.arange(TAPS) - (TAPS - 1) / 2
        fc = min(cutoff, RATE * 0.45) / RATE
        k = 2 * fc * np.sinc(2 * fc * m) * np.blackman(TAPS)
        k /= k.sum()
        _KERNELS[key] = k
    return k


def sweep_lowpass(x: np.ndarray, cutoff: np.ndarray) -> np.ndarray:
    """A lowpass whose cutoff (Hz, one value per sample) moves: block-wise FIR, overlap-add.

    Cutoffs are quantised to 1/12-octave steps, so kernels are shared. The output is aligned to the
    input (the FIR's group delay is removed), so nothing slides off the beat grid.
    """
    n = len(x)
    out = np.zeros(n + TAPS - 1)
    for start in range(0, n, BLOCK):
        seg = x[start : start + BLOCK]
        c = float(cutoff[min(start + BLOCK // 2, n - 1)])
        c = 2 ** (round(np.log2(max(c, 40.0)) * 12) / 12)
        y = np.convolve(seg, _lowpass_kernel(c))
        out[start : start + len(y)] += y
    d = (TAPS - 1) // 2
    return out[d : d + n]


def curve(points: list[tuple[float, float]], log: bool = True) -> np.ndarray:
    """A per-sample curve through (bar position, value) points; bar positions are 1-based floats."""
    xs = np.array([(b - 1) * BAR for b, _ in points], dtype=float)
    ys = np.array([v for _, v in points], dtype=float)
    idx = np.arange(N)
    if log:
        return np.exp(np.interp(idx, xs, np.log(ys)))
    return np.interp(idx, xs, ys)


# --- one-shot instruments ----------------------------------------------------------------------


def kick(rng: np.random.Generator, length_s: float = 0.42, boom: bool = False) -> np.ndarray:
    n = int(length_s * RATE)
    t = np.arange(n) / RATE
    base = hz(ROOTS[0]) if boom else 47.0  # the last hit's boom sits on A1, in key
    f = base + 120 * np.exp(-t / 0.032) + 40 * np.exp(-t / 0.006)
    body = np.sin(2 * np.pi * np.cumsum(f) / RATE)
    body *= exp_env(n, 0.32 if boom else 0.2, 0.0008)
    click = fft_filter(rng.standard_normal(n), lo=2500, hi=9000) * exp_env(n, 0.004, 0.0002) * 0.35
    y = np.tanh(1.8 * (body + click)) / np.tanh(1.8)
    return y


def clap(rng: np.random.Generator) -> np.ndarray:
    n = int(0.35 * RATE)
    noise = fft_filter(rng.standard_normal(n), lo=900, hi=6500)
    env = np.zeros(n)
    for k, off in enumerate((0.0, 0.011, 0.021)):
        s = int(off * RATE)
        env[s:] += exp_env(n - s, 0.007, 0.0005) * (0.8 + 0.1 * k)
    tail_start = int(0.028 * RATE)
    env[tail_start:] += exp_env(n - tail_start, 0.09, 0.001) * 0.55
    body = sine(185, n) * exp_env(n, 0.05, 0.001) * 0.35
    return noise / np.abs(noise).max() * env + body


METAL = [205.3, 304.4, 369.6, 522.7, 540.0, 800.0]


def hat(rng: np.random.Generator, tau_s: float, length_s: float) -> np.ndarray:
    n = int(length_s * RATE)
    metal = sum(np.sign(sine(f * 3.2, n, phase0=0.1 * i)) for i, f in enumerate(METAL))
    noise = rng.standard_normal(n)
    y = fft_filter(0.6 * noise + 0.15 * metal, lo=7000, hi=16000)
    y /= np.abs(y).max()
    return y * exp_env(n, tau_s, 0.0005)


def crash(rng: np.random.Generator, length_s: float = 2.6) -> np.ndarray:
    n = int(length_s * RATE)
    out = np.zeros((n, 2))
    for ch in range(2):
        metal = sum(np.sign(sine(f * 4.1 + 13 * ch, n, phase0=0.2 * i)) for i, f in enumerate(METAL))
        y = fft_filter(rng.standard_normal(n) + 0.1 * metal, lo=3800, hi=15000)
        y /= np.abs(y).max()
        out[:, ch] = y * exp_env(n, 0.75, 0.001)
    return out


# --- placing -----------------------------------------------------------------------------------


def place(track: np.ndarray, sound: np.ndarray, at: int, gain: float = 1.0, until: int | None = None) -> None:
    """Adds `sound` into `track` at sample `at`, cut at `until` (exclusive) with a 3 ms fade."""
    end = min(len(track), at + len(sound), until if until is not None else len(track))
    if end <= at:
        return
    piece = sound[: end - at] * gain
    if until is not None and end == until and end - at < len(sound):
        f = min(len(piece), int(0.003 * RATE))
        ramp = np.linspace(1.0, 0.0, f)
        piece = piece.copy()
        piece[-f:] = (piece[-f:].T * ramp).T
    track[at:end] += piece


def mono_to_stereo(x: np.ndarray, pan: float = 0.0) -> np.ndarray:
    """Equal-power pan, -1 (left) to 1 (right)."""
    a = (pan + 1) * np.pi / 4
    return np.stack([x * np.cos(a), x * np.sin(a)], axis=1) * np.sqrt(2)


def sidechain(kick_times: list[int], depth: float, release_s: float = 0.16) -> np.ndarray:
    """1 - depth at each kick, recovering over `release_s`: the pump."""
    duck = np.zeros(N)
    n = int(0.45 * RATE)
    t = np.arange(n) / RATE
    shape = np.exp(-((t / release_s) ** 2) * 2.5)
    a = int(0.004 * RATE)
    shape[:a] *= np.linspace(0.3, 1.0, a)
    for k in kick_times:
        end = min(N, k + n)
        duck[k:end] = np.maximum(duck[k:end], shape[: end - k])
    return 1.0 - depth * duck


def reverb(x: np.ndarray, rng: np.random.Generator, seconds: float = 1.6, predelay_s: float = 0.018) -> np.ndarray:
    """Convolution with a synthetic, decorrelated stereo tail."""
    n_ir = int(seconds * RATE)
    t = np.arange(n_ir) / RATE
    out = np.zeros_like(x)
    pre = int(predelay_s * RATE)
    for ch in range(2):
        ir = rng.standard_normal(n_ir) * np.exp(-t * 6.9 / seconds)
        ir = fft_filter(ir, lo=250, hi=7000)
        ir /= np.sqrt(np.sum(ir**2))
        src = x[:, ch] if x.ndim == 2 else x
        size = 1 << (len(src) + n_ir - 1).bit_length()
        y = np.fft.irfft(np.fft.rfft(src, size) * np.fft.rfft(ir, size), size)[: len(src)]
        out[pre:, ch] = y[: len(src) - pre]
    return out


def pingpong(x: np.ndarray, delay: int, feedback: float, repeats: int = 6) -> np.ndarray:
    """A ping-pong delay of a mono signal: echoes alternate right and left."""
    out = np.zeros((len(x), 2))
    g = 1.0
    for k in range(1, repeats + 1):
        g *= feedback
        d = k * delay
        if d >= len(x):
            break
        out[d:, k % 2] += x[: len(x) - d] * g
    return out


# --- the arrangement ---------------------------------------------------------------------------


def render(seed: int = SEED) -> np.ndarray:
    rng = np.random.default_rng(seed)
    HIT = bar_start(16)  # 28.125 s
    BREATH = HIT - SIXTEENTH // 2  # everything but the drums stops just before the hit

    drums = np.zeros((N, 2))
    k_one = kick(rng)
    k_big = kick(rng, length_s=1.6, boom=True)
    c_one = clap(rng)
    h_closed = hat(rng, 0.03, 0.12)
    h_open = hat(rng, 0.16, 0.45)
    cr = crash(rng)

    # Kick: four on the floor, bars 1-15, except bar 13.
    kick_times = []
    for bar in range(1, 16):
        if bar == 13:
            continue
        for beat in range(4):
            kick_times.append(bar_start(bar) + beat * BEAT)
    for at in kick_times:
        place(drums, mono_to_stereo(k_one), at, 0.7, until=HIT)
    place(drums, mono_to_stereo(k_big), HIT, 0.85)
    kick_times.append(HIT)

    # Claps on 2 and 4 (bars 2-15; bar 13 keeps them, the room stays alive), a roll in bar 8.
    claps = np.zeros(N)
    for bar in range(2, 16):
        for beat in (1, 3):
            place(claps, c_one, bar_start(bar) + beat * BEAT, 0.55, until=BREATH)
    for i in range(8):
        place(claps, c_one, bar_start(8) + 2 * BEAT + i * SIXTEENTH, 0.18 + 0.05 * i)
    drums += mono_to_stereo(claps, 0.0)

    # Hats: offbeat 8ths from bar 1; 16ths and open offbeat hats through the lift.
    hats = np.zeros((N, 2))
    for bar in range(1, 16):
        for s in range(16):
            at = bar_start(bar) + s * SIXTEENTH
            lift = 9 <= bar <= 12 or bar >= 14
            if s % 4 == 2:
                if lift:
                    place(hats, mono_to_stereo(h_open, 0.15), at, 0.75, until=BREATH)
                else:
                    place(hats, mono_to_stereo(h_closed, 0.15), at, 0.7, until=BREATH)
            elif lift and s % 2 == 1:
                place(hats, mono_to_stereo(h_closed, -0.25), at, 0.35 + 0.1 * (s % 4 == 3), until=BREATH)
    drums += hats

    # Crashes on the downbeats that matter.
    for at, g in ((0, 0.55), (bar_start(5), 0.4), (bar_start(9), 0.6), (bar_start(14), 0.5)):
        place(drums, cr, at, g)
    place(drums, crash(rng, 3.0), HIT, 0.7)

    pump = sidechain(kick_times, depth=0.75)
    soft_pump = sidechain(kick_times, depth=0.45)

    # Bass: octave 8ths from bar 5 (not in bar 13), sidechained.
    bass = np.zeros(N)
    for bar in list(range(5, 13)) + [14, 15]:
        r = root_of(bar)
        for e in range(8):
            at = bar_start(bar) + e * EIGHTH
            note = r if e % 2 == 0 else r + 12
            n = int(EIGHTH * 0.82)
            tone = 0.75 * saw(hz(note), n) + 0.9 * sine(hz(note), n)
            env = exp_env(n, 0.22, 0.003)
            env[-200:] *= np.linspace(1, 0, 200)
            place(bass, tone * env, at, 0.45, until=BREATH)
    bass = fft_filter(bass, lo=35, hi=900)
    bass *= pump

    # The lift's growl: the bass line an octave up, detuned saws, only in bars 9-12 and 14-15.
    growl = np.zeros((N, 2))
    for bar in list(range(9, 13)) + [14, 15]:
        r = root_of(bar) + 12
        for e in range(8):
            at = bar_start(bar) + e * EIGHTH
            note = r if e % 2 == 0 else r + 12
            n = int(EIGHTH * 0.8)
            env = exp_env(n, 0.12, 0.003)
            env[-200:] *= np.linspace(1, 0, 200)
            pair = np.stack([saw(hz(note - 0.08), n), saw(hz(note + 0.08), n)], axis=1)
            place(growl, (pair.T * env).T, at, 0.32, until=BREATH)
    growl = fft_filter_stereo(growl, lo=110, hi=2400)
    growl = (growl.T * pump).T

    # Pad: a 7-voice supersaw chord a bar, its filter opening into the lift.
    pad = np.zeros((N, 2))
    detune = np.array([-0.22, -0.14, -0.06, 0.0, 0.06, 0.14, 0.22])
    for bar in range(1, 17):
        chord = chord_of(bar) if bar < 16 else CHORDS[0]
        n = BAR + int(0.04 * RATE) if bar < 16 else int(1.875 * RATE)
        voices = np.zeros((n, 2))
        for note in chord:
            for i, d in enumerate(detune):
                ph = rng.random()
                v = saw(hz(note + d), n, ph)
                voices[:, i % 2] += v * (0.7 if i == 3 else 1.0)
            voices[:, :] += 0.6 * mono_to_stereo(saw(hz(note - 12), n, rng.random()))
        env = np.ones(n)
        a = int(0.006 * RATE)
        env[:a] = np.linspace(0, 1, a)
        if bar < 16:
            r = int(0.04 * RATE)
            env[-r:] = np.linspace(1, 0, r)
        else:
            env *= np.exp(-np.arange(n) / RATE / 0.55)
        place(pad, (voices.T * env).T / 14.0, bar_start(bar), 1.0, until=BREATH if bar == 15 else None)
    cutoff = curve(
        [(1, 1400), (5, 1600), (8.5, 2600), (9, 6500), (12.9, 7500), (13, 700), (14, 2200), (16, 6000), (16.99, 9000)]
    )
    for ch in range(2):
        pad[:, ch] = sweep_lowpass(pad[:, ch], cutoff)
    pad = fft_filter_stereo(pad, lo=140)
    # Quieter before the lift, fuller through it and after.
    level = curve([(1, 0.75), (8.9, 0.75), (9, 1.2), (12.9, 1.2), (13, 0.9), (14, 1.1), (17, 1.1)], log=False)
    pad = (pad.T * pump * level).T

    # Pluck arpeggio: 16ths over the chord tones, an octave up in the lift, ping-pong delay.
    arp = np.zeros(N)
    pattern = [0, 1, 2, 3, 2, 1, 2, 3, 0, 1, 2, 3, 2, 3, 1, 2]
    for bar in range(1, 16):
        tones = sorted(chord_of(bar))[1:] + [sorted(chord_of(bar))[1] + 12]
        up = 24 if 9 <= bar <= 12 else 12
        for s in range(16):
            note = tones[pattern[s]] + up
            n = int(0.24 * RATE)
            tone = saw(hz(note), n) * exp_env(n, 0.045, 0.001) + 0.7 * sine(hz(note), n) * exp_env(n, 0.13, 0.001)
            vel = 0.85 if s % 4 == 0 else 0.62
            place(arp, tone * vel, bar_start(bar) + s * SIXTEENTH, 0.2)
    arp = fft_filter(arp, lo=300, hi=9000)
    arp_st = mono_to_stereo(arp, 0.0) + 0.55 * pingpong(arp, 3 * SIXTEENTH, 0.42)
    arp_st = (arp_st.T * soft_pump).T
    gate = np.ones(N)
    gate[BREATH:] = 0.0
    gate[BREATH - 240 : BREATH] = np.linspace(1, 0, 240)
    arp_st = (arp_st.T * gate).T

    # Stabs: the chord an octave up on a 3-3-2 rhythm, through the lift and bars 14-15.
    stabs = np.zeros((N, 2))
    for bar in list(range(9, 13)) + [14, 15]:
        for s in (0, 6, 12, 14):
            at = bar_start(bar) + s * SIXTEENTH
            n = int(0.2 * RATE)
            chunk = np.zeros((n, 2))
            for note in chord_of(bar):
                for i, d in enumerate((-0.12, 0.0, 0.12)):
                    chunk[:, i % 2] += saw(hz(note + 12 + d), n, rng.random())
            chunk = (chunk.T * exp_env(n, 0.07, 0.002)).T / 8.0
            place(stabs, chunk, at, 0.55, until=BREATH)
    stabs = fft_filter_stereo(stabs, lo=400, hi=8000)
    # The last hit's chord: the stab, big and long.
    n = int(1.8 * RATE)
    chunk = np.zeros((n, 2))
    for note in CHORDS[0] + [CHORDS[0][0] + 12]:
        for i, d in enumerate((-0.15, -0.05, 0.05, 0.15)):
            chunk[:, i % 2] += saw(hz(note + 12 + d), n, rng.random())
    chunk = (chunk.T * exp_env(n, 0.5, 0.002)).T / 11.0
    place(stabs, fft_filter_stereo(chunk, lo=300, hi=9000), HIT, 0.7)

    # Risers: into bar 2, through bar 8, through bar 15 (stopping for the breath).
    fx = np.zeros((N, 2))
    for start, end, g in ((bar_start(1) + 3 * BEAT, bar_start(2), 0.25), (bar_start(8), bar_start(9), 0.35), (bar_start(15), BREATH, 0.4)):
        n = end - start
        noise = rng.standard_normal((n, 2))
        rise = np.linspace(0, 1, n) ** 2
        cut = 600 * (14000 / 600) ** np.linspace(0, 1, n)
        for ch in range(2):
            noise[:, ch] = sweep_lowpass(noise[:, ch], cut) * rise
        f = min(n, 120)
        noise[-f:] = (noise[-f:].T * np.linspace(1, 0, f)).T
        place(fx, fft_filter_stereo(noise, lo=500), start, g)

    # Mix, with a reverb send on the claps, arp, stabs and pad.
    dry = 1.0 * drums + 0.9 * mono_to_stereo(bass) + growl + 1.3 * pad + 1.4 * arp_st + 1.5 * stabs + 0.8 * fx
    send = 0.22 * mono_to_stereo(claps) + 0.35 * arp_st + 0.3 * stabs + 0.12 * pad
    wet = reverb(send, rng)
    mix = dry + 0.5 * wet

    # The tail: a fade to true silence by 29.9 s.
    fade = np.ones(N)
    a, b = int(28.5 * RATE), int(29.9 * RATE)
    fade[a:b] = np.cos(np.linspace(0, np.pi / 2, b - a)) ** 2
    fade[b:] = 0.0
    mix = (mix.T * fade).T
    return master(mix)


def fft_filter_stereo(x: np.ndarray, lo: float | None = None, hi: float | None = None) -> np.ndarray:
    return np.stack([fft_filter(x[:, ch], lo, hi) for ch in range(2)], axis=1)


# BS.1770 K-weighting at 48 kHz: a high shelf, then a high-pass (ITU-R BS.1770-4, table 1 and 2).
K_STAGES = (
    ([1.53512485958697, -2.69169618940638, 1.19839281085285], [1.0, -1.69065929318241, 0.73248077421585]),
    ([1.0, -2.0, 1.0], [1.0, -1.99004745483398, 0.99007225036621]),
)


def loudness_lufs(x: np.ndarray) -> float:
    """Integrated loudness (BS.1770, gated), stereo. Applies |K| in the frequency domain: loudness
    is a power measure, so the filter's phase does not matter."""
    n = len(x)
    size = 1 << (n - 1).bit_length()
    w = np.exp(-1j * np.pi * np.fft.rfftfreq(size, 1 / RATE) / (RATE / 2))
    gain = np.ones(len(w))
    for b, a in K_STAGES:
        gain *= np.abs((b[0] + b[1] * w + b[2] * w**2) / (a[0] + a[1] * w + a[2] * w**2))
    y = np.stack([np.fft.irfft(np.fft.rfft(x[:, ch], size) * gain, size)[:n] for ch in range(2)], axis=1)
    block, hop = int(0.4 * RATE), int(0.1 * RATE)
    sq = np.square(y).sum(axis=1)
    csum = np.concatenate([[0.0], np.cumsum(sq)])
    starts = np.arange(0, n - block + 1, hop)
    z = (csum[starts + block] - csum[starts]) / block
    loud = -0.691 + 10 * np.log10(np.maximum(z, 1e-12))
    z = z[loud > -70]
    rel = -0.691 + 10 * np.log10(z.mean()) - 10
    z = z[-0.691 + 10 * np.log10(z) > rel]
    return float(-0.691 + 10 * np.log10(z.mean()))


def oversampled_peak(x: np.ndarray, factor: int = 4) -> np.ndarray:
    """Per sample, the largest |value| of either channel between it and the next sample, from a
    band-limited `factor`x upsampling: what a true-peak meter sees."""
    n = len(x)
    size = 1 << (n - 1).bit_length()
    peaks = np.zeros(n)
    for ch in range(2):
        up = np.fft.irfft(np.fft.rfft(x[:, ch], size), factor * size)[: factor * n] * factor
        peaks = np.maximum(peaks, np.abs(up).reshape(n, factor).max(axis=1))
    return np.maximum(peaks, np.abs(x).max(axis=1))


def limit(x: np.ndarray, ceiling: float) -> np.ndarray:
    """A look-ahead peak limiter on true peaks. A minimum filter of +-W samples, then a W-wide
    moving average: the gain never exceeds what any sample needs, and it moves without clicks."""
    need = np.minimum(1.0, ceiling / np.maximum(oversampled_peak(x), 1e-9))
    w = int(0.004 * RATE)
    padded = np.pad(need, (w, w), constant_values=1.0)
    held = np.lib.stride_tricks.sliding_window_view(padded, 2 * w + 1).min(axis=1)
    smooth = np.convolve(np.pad(held, (w // 2, w - 1 - w // 2), constant_values=1.0), np.ones(w) / w, mode="valid")
    return (x.T * smooth).T


def master(mix: np.ndarray, target_lufs: float = -14.0, ceiling_dbtp: float = -1.3) -> np.ndarray:
    """Gain to `target_lufs`, true peaks limited to `ceiling_dbtp`. Two passes, because limiting
    takes a little loudness away."""
    ceiling = 10 ** (ceiling_dbtp / 20)
    out = mix
    for _ in range(2):
        out = out * 10 ** ((target_lufs - loudness_lufs(out)) / 20)
        out = limit(out, ceiling)
    return np.clip(out, -ceiling, ceiling)


def write_wav(path: Path, data: np.ndarray) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    pcm = np.round(np.clip(data, -1.0, 1.0) * 32767.0).astype("<i2")
    with wave.open(str(path), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(pcm.tobytes())


def write_mp3(wav: Path) -> Path:
    mp3 = wav.with_suffix(".mp3")
    if shutil.which("lame"):
        cmd = ["lame", "--quiet", "-b", "320", "--cbr", "-q", "0", "--noreplaygain", str(wav), str(mp3)]
    elif shutil.which("ffmpeg"):
        cmd = ["ffmpeg", "-v", "error", "-y", "-i", str(wav), "-c:a", "libmp3lame", "-b:a", "320k", str(mp3)]
    else:
        sys.exit("--mp3 needs lame or ffmpeg")
    subprocess.run(cmd, check=True)
    return mp3


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--out", type=Path, default=DEFAULT_OUT, help=f"the WAV to write (default {DEFAULT_OUT})")
    p.add_argument("--mp3", action="store_true", help="also write a 320 kbps .mp3 next to it")
    p.add_argument("--seed", type=int, default=SEED, help="the noise seed (default %(default)s)")
    args = p.parse_args(argv)
    data = render(args.seed)
    write_wav(args.out, data)
    print(f"wrote {args.out} ({N / RATE:.3f} s, {BPM} BPM, {loudness_lufs(data):.1f} LUFS, sample peak {20 * np.log10(np.abs(data).max()):.2f} dBFS)")
    if args.mp3:
        print(f"wrote {write_mp3(args.out)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
