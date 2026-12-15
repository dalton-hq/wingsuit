#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["numpy>=2", "onnxruntime>=1.20", "soundfile>=0.12", "transformers>=4.40"]
# ///
"""Regenerate the golden fixtures for `wingsuit-ears` (Silero VAD + Smart Turn v3.2).

Reference behaviour mirrors the official Python code:
  * Silero VAD: silero_vad.utils_vad.OnnxWrapper (snakers4/silero-vad v6.3)
  * Smart Turn: inference.py in pipecat-ai/smart-turn (WhisperFeatureExtractor(chunk_length=8),
    numpy path, do_normalize=True, left zero-pad / keep-last-8-s window)
See docs/reference/ears-models.md for the full write-up.

Usage (models from scripts/fetch-models.sh):
    uv run crates/ears/tests/fixtures/gen_golden.py
    uv run crates/ears/tests/fixtures/gen_golden.py --models-dir ~/Library/Caches/Wingsuit/models

The WAVs are inputs, not outputs: q4_and.wav, q4_and_um.wav and dana.wav come from macOS
`say` (see make_say_wavs), turn.wav is built from q4_and_um.wav and dana.wav with a seeded
noise floor. Existing WAVs are never overwritten unless --rebuild-wavs is given, so the
JSON stays tied to the committed audio (`say` output differs across macOS releases).
"""

import argparse
import hashlib
import json
import math
import os
import platform
import subprocess
import sys
from pathlib import Path

import numpy as np
import onnxruntime as ort
import soundfile as sf

SR = 16_000

SILERO_FILE = "silero_vad.onnx"
SILERO_SHA256 = "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31"
SMART_TURN_FILE = "smart-turn-v3.2-cpu.onnx"
SMART_TURN_SHA256 = "2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f"
SMART_TURN_GPU_FILE = "smart-turn-v3.2-gpu.onnx"  # optional fp32 variant
SMART_TURN_GPU_SHA256 = "ab8dc64b88713f90b571c15b714bd1330e6c883cad8763dacf65c9376dc539be"

SAY_VOICE = "Samantha"
SAY_TEXT = {
    # Smart Turn hears this one as COMPLETE (TTS ends on a falling, final contour).
    "q4_and.wav": "open the Q4 sheet and",
    # Heard as INCOMPLETE.
    "q4_and_um.wav": "open the Q4 sheet and, um",
    # Heard as COMPLETE.
    "dana.wav": "send the reply to Dana.",
}
WAV_NAMES = ["q4_and.wav", "q4_and_um.wav", "dana.wav", "turn.wav"]
GOLDEN_FEATURES_WAV = "dana.wav"
GOLDEN_FEATURES_FILE = "dana_features.f32"

# Silero streaming constants at 16 kHz.
VAD_CHUNK = 512
VAD_CONTEXT = 64

# Smart Turn constants.
ST_SECONDS = 8
ST_SAMPLES = ST_SECONDS * SR  # 128000
N_FFT = 400
HOP = 160
N_MELS = 80
N_FRAMES = 800

# Pipecat defaults used in the pipeline simulation (pipecat main @ 8e8f937, 2026-12-15).
PIPE_VAD_CONFIDENCE = 0.7
PIPE_VAD_START_SECS = 0.2
PIPE_VAD_STOP_SECS = 0.2
PIPE_PRE_SPEECH_MS = 500


def sig(x: float, digits: int = 8) -> float:
    """Round to `digits` significant digits so the JSON stays small and readable."""
    return float(f"{float(x):.{digits}g}")


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def load_wav(path: Path) -> np.ndarray:
    """16 kHz mono int16 WAV -> float32 in [-1, 1) by dividing by 32768 (pipecat convention)."""
    pcm, sr = sf.read(path, dtype="int16")
    if sr != SR or pcm.ndim != 1:
        raise SystemExit(f"{path}: expected 16 kHz mono, got sr={sr} shape={pcm.shape}")
    return pcm.astype(np.float32) / 32768.0


# ---------------------------------------------------------------------------- WAV inputs


def make_say_wavs(fixtures: Path, rebuild: bool) -> None:
    for name, text in SAY_TEXT.items():
        wav = fixtures / name
        if wav.exists() and not rebuild:
            continue
        if platform.system() != "Darwin":
            raise SystemExit(f"{wav} is missing and `say` needs macOS")
        aiff = wav.with_suffix(".aiff")
        subprocess.run(["say", "-v", SAY_VOICE, "-o", str(aiff), text], check=True)
        subprocess.run(
            ["afconvert", "-f", "WAVE", "-d", "LEI16@16000", "-c", "1", str(aiff), str(wav)],
            check=True,
        )
        aiff.unlink()


def make_turn_wav(fixtures: Path, rebuild: bool) -> dict:
    """turn.wav = 0.5 s noise | q4_and_um | 0.8 s noise | dana | 1.0 s noise.

    A seeded Gaussian noise floor (sigma = 16 LSB, about -66 dBFS) runs under the whole
    file so the silence is not digital zero.
    """
    inc = sf.read(fixtures / "q4_and_um.wav", dtype="int16")[0].astype(np.int32)
    com = sf.read(fixtures / "dana.wav", dtype="int16")[0].astype(np.int32)
    lead, gap, tail = int(0.5 * SR), int(0.8 * SR), int(1.0 * SR)
    layout = {
        "lead_noise": [0, lead],
        "q4_and_um": [lead, lead + inc.size],
        "gap_noise": [lead + inc.size, lead + inc.size + gap],
        "dana": [lead + inc.size + gap, lead + inc.size + gap + com.size],
        "tail_noise": [lead + inc.size + gap + com.size, lead + inc.size + gap + com.size + tail],
    }
    path = fixtures / "turn.wav"
    if rebuild or not path.exists():
        speech = np.concatenate(
            [np.zeros(lead, np.int32), inc, np.zeros(gap, np.int32), com, np.zeros(tail, np.int32)]
        )
        rng = np.random.default_rng(20261215)
        noise = np.round(rng.normal(0.0, 16.0, speech.size)).astype(np.int32)
        pcm = np.clip(speech + noise, -32768, 32767).astype(np.int16)
        sf.write(path, pcm, SR, subtype="PCM_16")
    return {"layout_samples": layout, "noise_sigma_lsb": 16, "noise_seed": 20261215}


# ---------------------------------------------------------------------------- Silero VAD


class SileroStream:
    """numpy port of silero_vad.utils_vad.OnnxWrapper for 16 kHz, batch 1."""

    def __init__(self, model_path: Path):
        opts = ort.SessionOptions()
        opts.inter_op_num_threads = 1
        opts.intra_op_num_threads = 1
        self.session = ort.InferenceSession(
            str(model_path), sess_options=opts, providers=["CPUExecutionProvider"]
        )
        self.reset()

    def reset(self) -> None:
        self.state = np.zeros((2, 1, 128), dtype=np.float32)
        self.context = np.zeros((1, VAD_CONTEXT), dtype=np.float32)

    def __call__(self, chunk: np.ndarray) -> float:
        assert chunk.shape == (VAD_CHUNK,)
        x = np.concatenate([self.context, chunk[None, :].astype(np.float32)], axis=1)  # (1, 576)
        out, self.state = self.session.run(
            None, {"input": x, "state": self.state, "sr": np.array(SR, dtype=np.int64)}
        )
        self.context = x[:, -VAD_CONTEXT:]
        return float(out[0, 0])


def silero_probs(vad: SileroStream, audio: np.ndarray) -> list[float]:
    """Like OnnxWrapper.audio_forward: reset, zero-pad the tail to a multiple of 512, stream."""
    vad.reset()
    n = math.ceil(audio.size / VAD_CHUNK) * VAD_CHUNK
    padded = np.zeros(n, dtype=np.float32)
    padded[: audio.size] = audio
    return [vad(padded[i : i + VAD_CHUNK]) for i in range(0, n, VAD_CHUNK)]


# ---------------------------------------------------------------------------- Smart Turn


def smart_turn_window(audio: np.ndarray) -> tuple[np.ndarray, int]:
    """audio_utils.truncate_audio_to_last_n_seconds: keep the last 8 s, or zero-pad on the LEFT."""
    if audio.size >= ST_SAMPLES:
        return audio[-ST_SAMPLES:].astype(np.float32), 0
    pad = ST_SAMPLES - audio.size
    return np.concatenate([np.zeros(pad, np.float32), audio.astype(np.float32)]), pad


def features_official(window: np.ndarray) -> np.ndarray:
    """Exactly inference.py's call, forced onto transformers' numpy path (the path you get
    with requirements_inference.txt, which has no torch)."""
    import transformers.models.whisper.feature_extraction_whisper as few
    from transformers import WhisperFeatureExtractor

    few.is_torch_available = lambda: False  # same result as an env without torch
    fe = WhisperFeatureExtractor(chunk_length=8)
    out = fe(
        window,
        sampling_rate=SR,
        return_tensors="np",
        padding="max_length",
        max_length=ST_SAMPLES,
        truncation=True,
        do_normalize=True,
    )
    return out.input_features.squeeze(0).astype(np.float32)  # (80, 800)


def mel_filters_slaney() -> np.ndarray:
    """(201, 80) Slaney-scale, Slaney-normalized triangles, 0..8000 Hz (float64)."""

    def hz_to_mel(f):
        f = np.asarray(f, dtype=np.float64)
        return np.where(f >= 1000.0, 15.0 + np.log(np.maximum(f, 1e-12) / 1000.0) * (27.0 / np.log(6.4)), 3.0 * f / 200.0)

    def mel_to_hz(m):
        m = np.asarray(m, dtype=np.float64)
        return np.where(m >= 15.0, 1000.0 * np.exp((np.log(6.4) / 27.0) * (m - 15.0)), 200.0 * m / 3.0)

    mel_pts = np.linspace(hz_to_mel(0.0), hz_to_mel(8000.0), N_MELS + 2)
    hz_pts = mel_to_hz(mel_pts)
    fft_freqs = np.linspace(0.0, SR // 2, N_FFT // 2 + 1)
    w = np.zeros((N_FFT // 2 + 1, N_MELS))
    for m in range(N_MELS):
        lo, c, hi = hz_pts[m], hz_pts[m + 1], hz_pts[m + 2]
        up = (fft_freqs - lo) / (c - lo)
        down = (hi - fft_freqs) / (hi - c)
        w[:, m] = np.maximum(0.0, np.minimum(up, down)) * (2.0 / (hi - lo))
    return w


def features_reference(window: np.ndarray, dtype=np.float64) -> tuple[np.ndarray, dict]:
    """Independent re-implementation in the order Rust must do it (see the doc's pseudo-code)."""
    x = window.astype(np.float64)
    mean = x.mean()
    var = ((x - mean) ** 2).mean()
    y = ((x - mean) / np.sqrt(var + 1e-7)).astype(dtype)
    padded = np.pad(y, (N_FFT // 2, N_FFT // 2), mode="reflect")  # 128400
    n = np.arange(N_FFT)
    hann = (0.5 - 0.5 * np.cos(2.0 * np.pi * n / N_FFT)).astype(dtype)  # periodic
    frames = np.lib.stride_tricks.sliding_window_view(padded, N_FFT)[::HOP][:N_FRAMES]  # drop frame 800
    spec = np.fft.rfft(frames * hann, axis=-1)  # (800, 201)
    power = (spec.real**2 + spec.imag**2).astype(dtype)
    mel = power @ mel_filters_slaney().astype(dtype)  # (800, 80)
    logmel = np.log10(np.maximum(mel, dtype(1e-10))).T  # (80, 800)
    peak = logmel.max()
    out = (np.maximum(logmel, peak - 8.0) + 4.0) / 4.0
    return out.astype(np.float32), {"wave_mean": mean, "wave_std": math.sqrt(var + 1e-7), "log10_max": float(peak)}


def smart_turn_session(model_path: Path) -> ort.InferenceSession:
    so = ort.SessionOptions()
    so.execution_mode = ort.ExecutionMode.ORT_SEQUENTIAL
    so.inter_op_num_threads = 1
    so.intra_op_num_threads = 1  # pipecat LocalSmartTurnAnalyzerV3 default (cpu_count=1)
    so.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
    return ort.InferenceSession(str(model_path), sess_options=so, providers=["CPUExecutionProvider"])


def smart_turn_prob(session: ort.InferenceSession, feats: np.ndarray) -> float:
    (out,) = session.run(None, {"input_features": feats[None, :, :].astype(np.float32)})
    return float(out[0, 0])  # already a sigmoid probability despite the name "logits"


def int8_jitter(session: ort.InferenceSession, feats: np.ndarray, base: float) -> float:
    """Max |dp| over 8 draws of N(0, 1e-5) noise added to the features. The int8 model has
    QuantizeLinear on activations, so near a quantization step a 1e-5 input change can move
    the output a lot. Golden checks on Rust-computed features are only meaningful where this
    is small."""
    rng = np.random.default_rng(7)
    return max(
        abs(smart_turn_prob(session, feats + rng.normal(0.0, 1e-5, feats.shape).astype(np.float32)) - base)
        for _ in range(8)
    )


def score(st: ort.InferenceSession, st32, feats: np.ndarray) -> dict:
    p8 = smart_turn_prob(st, feats)
    out = {"prob_int8": sig(p8), "int8_jitter": sig(int8_jitter(st, feats, p8), 3)}
    if st32 is not None:
        out["prob_fp32"] = sig(smart_turn_prob(st32, feats))
    out["end_of_turn_int8"] = p8 > 0.5
    return out


# ---------------------------------------------------------------------------- pipeline simulation


def simulate_pipeline(probs: list[float], audio: np.ndarray, st: ort.InferenceSession, st32) -> list[dict]:
    """Simplified pipecat flow: VADAnalyzer (confidence 0.7, start 0.2 s, stop 0.2 s; volume gate
    ignored) + BaseSmartTurn (pre_speech 500 ms + vad start_secs, keep-last-8-s), Smart Turn run
    once at each VAD stop. Sample indices replace pipecat's wall-clock timestamps."""
    frames_per_sec = VAD_CHUNK / SR
    start_frames = round(PIPE_VAD_START_SECS / frames_per_sec)  # 6
    stop_frames = round(PIPE_VAD_STOP_SECS / frames_per_sec)  # 6
    state, starting, stopping = "QUIET", 0, 0
    turn_start_sample = None
    events = []
    for i, p in enumerate(probs):
        speaking = p >= PIPE_VAD_CONFIDENCE
        end_sample = (i + 1) * VAD_CHUNK
        if speaking:
            if state == "QUIET":
                state, starting = "STARTING", 1
            elif state == "STARTING":
                starting += 1
            elif state == "STOPPING":
                state, stopping = "SPEAKING", 0
        else:
            if state == "STARTING":
                state, starting = "QUIET", 0
            elif state == "SPEAKING":
                state, stopping = "STOPPING", 1
            elif state == "STOPPING":
                stopping += 1
        if state == "STARTING" and starting >= start_frames:
            state, starting = "SPEAKING", 0
            if turn_start_sample is None:
                turn_start_sample = end_sample
            events.append({"event": "vad_start", "chunk": i, "end_sample": end_sample})
        if state == "STOPPING" and stopping >= stop_frames:
            state, stopping = "QUIET", 0
            pre = int((PIPE_PRE_SPEECH_MS / 1000 + PIPE_VAD_START_SECS) * SR)
            seg_start = max(0, turn_start_sample - pre)
            seg_end = min(end_sample, audio.size)
            window, pad = smart_turn_window(audio[seg_start:seg_end])
            scored = score(st, st32, features_official(window))
            events.append(
                {
                    "event": "vad_stop",
                    "chunk": i,
                    "end_sample": end_sample,
                    "smart_turn_segment": [seg_start, seg_end],
                    "smart_turn_left_pad": pad,
                    **scored,
                }
            )
            if scored["end_of_turn_int8"]:
                turn_start_sample = None
    return events


# ---------------------------------------------------------------------------- main


def main() -> None:
    here = Path(__file__).resolve().parent
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--models-dir", type=Path, default=Path.home() / "Library/Caches/Wingsuit/models")
    ap.add_argument("--fixtures-dir", type=Path, default=here)
    ap.add_argument("--rebuild-wavs", action="store_true")
    args = ap.parse_args()
    fx: Path = args.fixtures_dir

    silero_path = args.models_dir / SILERO_FILE
    st_path = args.models_dir / SMART_TURN_FILE
    gpu_path = args.models_dir / SMART_TURN_GPU_FILE
    for p, h in [(silero_path, SILERO_SHA256), (st_path, SMART_TURN_SHA256)]:
        if not p.exists():
            raise SystemExit(f"missing {p}; run scripts/fetch-models.sh")
        if sha256(p) != h:
            raise SystemExit(f"sha256 mismatch for {p}")
    has_gpu = gpu_path.exists() and sha256(gpu_path) == SMART_TURN_GPU_SHA256

    make_say_wavs(fx, args.rebuild_wavs)
    turn_meta = make_turn_wav(fx, args.rebuild_wavs)
    audio = {n: load_wav(fx / n) for n in WAV_NAMES}

    # ---- Silero
    vad = SileroStream(silero_path)
    silero = {
        "model": {"file": SILERO_FILE, "sha256": SILERO_SHA256, "release": "silero-vad v6.3"},
        "procedure": {
            "sample_rate": SR,
            "chunk_samples": VAD_CHUNK,
            "context_samples": VAD_CONTEXT,
            "input_shape": [1, VAD_CHUNK + VAD_CONTEXT],
            "state_shape": [2, 1, 128],
            "sr_input": SR,
            "pcm_to_float": "int16 / 32768.0",
            "reset": "state and context zeroed at the start of each file",
            "tail": "last partial chunk zero-padded to 512",
        },
        "tolerance_abs": 1e-4,
        "files": {},
    }
    probs_by_file = {}
    for n in WAV_NAMES:
        pr = silero_probs(vad, audio[n])
        probs_by_file[n] = pr
        silero["files"][n] = {
            "sha256": sha256(fx / n),
            "num_samples": int(audio[n].size),
            "num_chunks": len(pr),
            "probs": [sig(p, 7) for p in pr],
        }

    # ---- Smart Turn features (dana.wav in full detail, q4_and_um.wav stats only)
    def feature_block(name: str, detail: bool) -> dict:
        window, pad = smart_turn_window(audio[name])
        f = features_official(window)
        ref, inter = features_reference(window)
        block = {
            "wav": name,
            "source_samples": int(audio[name].size),
            "left_pad_samples": pad,
            "normalization": {"mean": sig(inter["wave_mean"], 10), "std": sig(inter["wave_std"], 10)},
            "log10_max_before_clamp": sig(inter["log10_max"]),
            "clamp_floor_log10": sig(inter["log10_max"] - 8.0),
            "stats": {
                "mean": sig(f.astype(np.float64).mean()),
                "std": sig(f.astype(np.float64).std()),
                "min": sig(f.min()),
                "max": sig(f.max()),
            },
            "max_abs_diff_official_vs_float64_reference": sig(np.abs(f - ref).max(), 3),
        }
        if detail:
            # Frames 0-2 sit in the left zero-padding, so they all equal the clamp floor.
            # Also keep the first 3 frames above the floor (speech onset) and the last 3.
            floor = (inter["log10_max"] - 8.0 + 4.0) / 4.0
            onset = int(np.argmax(f.max(axis=0) > np.float32(floor) + 1e-6))
            picks = [0, 1, 2, onset, onset + 1, onset + 2, N_FRAMES - 3, N_FRAMES - 2, N_FRAMES - 1]
            block["clamp_floor_value"] = sig(floor)
            block["first_frame_above_floor"] = onset
            block["frames"] = {str(t): [sig(v, 8) for v in f[:, t]] for t in picks}
            block["frame_means"] = [sig(v, 7) for v in f.astype(np.float64).mean(axis=0)]
            block["mel_means"] = [sig(v, 7) for v in f.astype(np.float64).mean(axis=1)]
        return block

    mel = mel_filters_slaney()
    features = {
        "extractor": {
            "reference": "transformers.WhisperFeatureExtractor(chunk_length=8), numpy path, do_normalize=True",
            "sample_rate": SR,
            "window_samples": ST_SAMPLES,
            "n_fft": N_FFT,
            "hop_length": HOP,
            "n_mels": N_MELS,
            "n_frames": N_FRAMES,
            "layout": "features[mel][frame], row-major, ONNX input [1, 80, 800]",
        },
        "mel_filters": {
            "shape": [N_FFT // 2 + 1, N_MELS],
            "column_sums": [sig(v, 8) for v in mel.sum(axis=0)],
            "nonzero_bins": [[int(np.nonzero(mel[:, m])[0][0]), int(np.nonzero(mel[:, m])[0][-1])] for m in range(N_MELS)],
        },
        "tolerance_abs": 5e-5,
        "tolerance_mean_abs": 1e-6,
        "dana": feature_block("dana.wav", detail=True),
        "q4_and_um": feature_block("q4_and_um.wav", detail=False),
    }

    # ---- Smart Turn probabilities
    st = smart_turn_session(st_path)
    st_gpu = smart_turn_session(gpu_path) if has_gpu else None
    probs = {
        "model_int8": {"file": SMART_TURN_FILE, "sha256": SMART_TURN_SHA256, "release": "smart-turn v3.2 cpu (int8 QDQ)"},
        "threshold": 0.5,
        "tolerances": {
            "golden_features_to_int8_or_fp32": 1e-4,
            "rust_features_to_fp32": 1e-3,
            "rust_features_to_int8": "0.02, and only where int8_jitter < 0.005; otherwise compare fp32",
        },
        "files": {},
    }
    if has_gpu:
        probs["model_fp32"] = {"file": SMART_TURN_GPU_FILE, "sha256": SMART_TURN_GPU_SHA256, "release": "smart-turn v3.2 gpu (fp32)"}
    for n in WAV_NAMES:
        window, pad = smart_turn_window(audio[n])
        f = features_official(window)
        probs["files"][n] = {"text": SAY_TEXT.get(n, "turn.wav, whole file"), "left_pad_samples": pad, **score(st, st_gpu, f)}
        if n == GOLDEN_FEATURES_WAV:
            f.astype("<f4").tofile(fx / GOLDEN_FEATURES_FILE)
            probs["golden_features"] = {
                "file": GOLDEN_FEATURES_FILE,
                "wav": n,
                "dtype": "float32 little-endian, no header",
                "shape": [1, N_MELS, N_FRAMES],
                "layout": "row-major: index = mel * 800 + frame",
                "sha256": sha256(fx / GOLDEN_FEATURES_FILE),
                "prob_int8": probs["files"][n]["prob_int8"],
                "prob_fp32": probs["files"][n].get("prob_fp32"),
            }
    probs["pipeline_turn_wav"] = {
        "description": "simplified pipecat flow over turn.wav, see simulate_pipeline() in gen_golden.py",
        "vad": {"confidence": PIPE_VAD_CONFIDENCE, "start_secs": PIPE_VAD_START_SECS, "stop_secs": PIPE_VAD_STOP_SECS},
        "pre_speech_ms": PIPE_PRE_SPEECH_MS,
        "turn_wav": turn_meta,
        "events": simulate_pipeline(probs_by_file["turn.wav"], audio["turn.wav"], st, st_gpu),
    }

    versions = {
        "onnxruntime": ort.__version__,
        "numpy": np.__version__,
        "transformers": __import__("transformers").__version__,
        "python": sys.version.split()[0],
    }
    for name, obj in [("silero_vad_probs.json", silero), ("smart_turn_features.json", features), ("smart_turn_probs.json", probs)]:
        obj["generated_with"] = versions
        (fx / name).write_text(json.dumps(obj, indent=1) + "\n")
        print(f"wrote {fx / name} ({os.path.getsize(fx / name)} bytes)")


if __name__ == "__main__":
    main()
