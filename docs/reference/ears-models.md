# Ears models: Silero VAD and Smart Turn v3.2, Wingsuit reference

Written 2026-12-15. **Verified on this Mac** (Apple M2 Pro, 16 GB, macOS 26.5) with Python 3.12, onnxruntime 1.32.0, numpy 2.5.5 and transformers 5.27.1. Everything below was also checked from Rust: `ort` 2.0.0-rc.15 with `load-dynamic`, against both Homebrew's `libonnxruntime` 1.32.0 and the dylib inside the pip wheel. That check lives in a throwaway scratch crate and is not in the repo.

Sources read:
- `snakers4/silero-vad` at tag `v6.3` (commit `63d4a2a7`), especially `src/silero_vad/utils_vad.py` (`OnnxWrapper`, `VADIterator`, `get_speech_timestamps`).
- `pipecat-ai/smart-turn` main @ `4e12f2bb` (2026-11-09): `inference.py`, `audio_utils.py`, `train.py`, `record_and_predict.py`, README.
- `transformers` 5.27.1: `models/whisper/feature_extraction_whisper.py` and `audio_utils.py`.
- `pipecat-ai/pipecat` main @ `8e8f937f` (2026-12-15): `audio/vad/silero.py`, `audio/vad/vad_analyzer.py`, `audio/turn/smart_turn/{base_smart_turn,local_smart_turn_v3,_whisper_features}.py` and `turns/user_stop/turn_analyzer_user_turn_stop_strategy.py`.
- `ort` 2.0.0-rc.15 and `ort-sys` 2.0.0-rc.15 crate sources.

Fixtures are in `crates/ears/tests/fixtures/` (§6). The download script is `scripts/fetch-models.sh`.

---

## 0. The ten things that bite

1. **`ort` silently adds CoreML on macOS.** In rc.15 every `SessionBuilder` starts with `AutoDevicePolicy::MaxEfficiency`. Per `ort`'s own docs, "on macOS, this always registers the CoreML EP". This happens even without the `coreml` cargo feature. Symptoms: the int8 Smart Turn output shifts (0.98584 instead of 0.98704 on the same input), Smart Turn gets much slower (measured back to back: int8 60–70 ms against 15–50 ms, fp32 221–247 ms against 20–94 ms), and "number of partitions supported by CoreML" warnings appear. **Call `.with_auto_device(AutoDevicePolicy::PreferCPU)` on every CPU session.** With that, Rust matches Python bit for bit (§6.3).
2. **Silero needs 64 samples of context.** Each call takes `input` [1, 576]: the last 64 samples of the previous chunk, then the new 512. The graph accepts any length without complaint, so Rust must enforce 576. Without the context, probabilities move by up to 0.97.
3. **Silero `sr` is a rank-0 `int64` tensor** (`Tensor::from_array(((), vec![16000i64]))`). `int32` is rejected. Shape [1] also happens to work.
4. **Smart Turn pads on the LEFT.** Keep the last 8 s (128 000 samples). If the audio is shorter, prepend zeros so the speech sits at the end.
5. **Smart Turn normalizes the waveform first, padding included** (`do_normalize=True`): `(x − mean) / sqrt(var + 1e‑7)` over all 128 000 samples. The left zeros therefore become a non-zero constant. The STFT comes after.
6. **The output called `logits` is already a probability.** The graph ends in a `Sigmoid` node. Do not apply sigmoid again. The deprecated pipecat CoreML analyzer applied a 2-class softmax. That belongs to the old v2 model, so do not copy it.
7. **The int8 model (`smart-turn-v3.2-cpu.onnx`) is jittery.** Its QDQ graph quantizes activations. Feature noise of σ = 1e‑5 can move the output by up to 0.25 on borderline inputs. The fp32 model moves by about 1e‑5 under the same noise. Golden tests must allow for this (§6.4). For the product, prefer fp32 (§7, §9).
8. **Use fp32 + CoreML EP on Apple Silicon:** about 3.2 ms per call (§7). It needs a static batch: `with_dimension_override("s6", 1)`. Without that, the MLProgram build fails with "unbounded dimension". The first compile takes 7–12 s (up to 19 s on a loaded machine), so set a CoreML model cache dir. The int8 model under CoreML is slower (32 ms) and its output drifts.
9. **TTS prosody fools Smart Turn.** `say -v Samantha "open the Q4 sheet and"` scores **0.93, complete**, because `say` ends every utterance on a falling, final contour. "…and, um" scores 0.006 and "…, and then" scores 0.07. Do not use plain TTS fragments as "incomplete" eval data.
10. **One Smart Turn call per pause can be fragile.** On the two-utterance fixture `turn.wav`, the pipecat-style call at the second VAD stop returns 0.22 (incomplete). Moving the window end within 0.1–0.3 s after "Dana." swings the result between 0.08 and 0.87 (int8) and between 0.19 and 0.84 (fp32). With 0.5–1.0 s of trailing silence the fp32 result settles at 0.93–0.98 (§5.4).

---

## 1. Model files

| Model | File | Size (bytes) | SHA-256 | License |
|---|---|---|---|---|
| Silero VAD **v6.3** (8 k + 16 k, opset 16) | `silero_vad.onnx` | 2 204 103 | `f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31` | MIT, © 2020-present Silero Team |
| Smart Turn **v3.2 cpu** (int8 static QDQ) | `smart-turn-v3.2-cpu.onnx` | 8 679 182 | `2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f` | BSD-2-Clause, © 2024–2025 Daily |
| Smart Turn **v3.2 gpu** (fp32) | `smart-turn-v3.2-gpu.onnx` | 32 411 198 | `ab8dc64b88713f90b571c15b714bd1330e6c883cad8763dacf65c9376dc539be` | BSD-2-Clause, © 2024–2025 Daily |

Pinned download URLs (used by `scripts/fetch-models.sh`):
- `https://raw.githubusercontent.com/snakers4/silero-vad/63d4a2a7bfce8cd9bb39ed8fa0afcb5236d73e01/src/silero_vad/data/silero_vad.onnx`. The file landed in commit `57053ec6` ("v6.3 models", 2026-11-20), and tag `v6.3` points at `63d4a2a7`. Today `master` serves the same bytes.
- `https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/f766f81d3cfdf7737ac64aad813d91bbfd56bf93/smart-turn-v3.2-cpu.onnx`, and `…/smart-turn-v3.2-gpu.onnx`. HF repo `pipecat-ai/smart-turn-v3`, revision `f766f81d`, last modified 2026-01-07. The repo also holds `smart-turn-v3.0.onnx` and `v3.1-{cpu,gpu}`. **v3.2 is the latest.** Pipecat bundles `smart-turn-v3.2-cpu.onnx`.

`scripts/fetch-models.sh` downloads Silero and Smart Turn cpu into `~/Library/Caches/Wingsuit/models/`, or into `$WINGSUIT_MODELS_DIR` if set. `--fp32` also fetches the gpu file. Each file is checked against its SHA-256, files that already match are skipped, and the move into place is atomic. The script runs under macOS bash 3.2.

Other files in the Silero package, not used: `silero_vad_16k_op15.onnx` (16 k only, opset 15, sha `59892301…`) and `silero_vad_16k_sequence.onnx` (a batched offline "sequence" model, sha `b8918bcf…`). Smart Turn is a Whisper Tiny encoder (`max_source_positions = 400`), attention pooling (Linear 384→256, Tanh, Linear 256→1, softmax over time), and a classifier (Linear 384→256, LayerNorm, GELU, Linear 256→64, GELU, Linear 64→1), then a Sigmoid. About 8 M parameters. Published accuracy on the 31 527-sample v3.2 test set: cpu 92.63% overall and 94.26% on English; gpu 93.71% overall and 94.71% on English (HF `benchmarks/smart-turn-v3.2-*.md`).

**Licenses and attribution.** Silero is MIT. Smart Turn code and weights are BSD-2-Clause. The backbone is Whisper (MIT). The feature math below is the standard librosa/Whisper definition. If code is ported from `transformers` or pipecat's vendored `_whisper_features.py`, keep their Apache-2.0 notice.

---

## 2. ONNX signatures (from `onnxruntime` `get_inputs()` and `get_outputs()`)

### Silero VAD v6.3 (`silero_vad.onnx`, opset 16, IR 8, producer `silero`)

| | Name | Dtype | Shape | Meaning |
|---|---|---|---|---|
| in | `input` | float32 | `[batch, samples]` (both dynamic) | At 16 kHz: **[1, 576]** = 64 context + 512 new samples, range [-1, 1) |
| in | `state` | float32 | `[2, batch, 128]` | Recurrent state; zeros on reset |
| in | `sr` | **int64** | `[]` (scalar) | 16000. The graph is `If(sr == 16000)`: a 16 k branch, otherwise the 8 k branch |
| out | `output` | float32 | `[batch, 1]` | Speech probability for this chunk (already sigmoid) |
| out | `stateN` | float32 | `[2, batch, 128]` | Feed back as `state` on the next call |

### Smart Turn v3.2 (`smart-turn-v3.2-cpu.onnx`: opset 18, IR 10, producer `onnx.quantize 0.1.0`, 406 nodes, 114 DequantizeLinear and 78 QuantizeLinear; `-gpu.onnx`: opset 18, producer `pytorch 2.9.0+cu128`, 210 nodes)

| | Name | Dtype | Shape | Meaning |
|---|---|---|---|---|
| in | `input_features` | float32 | `[s6, 80, 800]` (`s6` = dynamic batch) | Whisper log-mel, mel-major, 8 s window |
| out | `logits` | float32 | `[s6, 1]` | **P(turn complete)**, already sigmoid. `> 0.5` means complete |

Both graphs use only standard `ai.onnx` ops. The int8 file declares the `com.microsoft*` domains but uses none of their ops.

---

## 3. Silero VAD: exact streaming procedure (16 kHz)

This is `OnnxWrapper.__call__` (v6.3) for batch size 1. Our numpy port matches the official package with a difference of exactly 0. The Rust port matches within 5e‑8.

```text
CHUNK = 512            // 32 ms at 16 kHz (8 kHz would be 256 + 32 context)
CTX   = 64
state   = zeros[2][1][128]
context = zeros[64]

fn push(chunk: [f32; 512]) -> f32:        // chunk = i16 / 32768.0
    x = context ++ chunk                   // [1, 576]
    (p, stateN) = run(input = x, state = state, sr = 16000_i64 /* rank 0 */)
    state   = stateN
    context = x[512..576]                  // = last 64 samples of this chunk
    return p[0][0]

fn reset(): state = 0; context = 0         // also when sr or batch size changes
```

- **Chunking:** fixed 512-sample chunks, no overlap. The wrapper raises if a chunk is not exactly 512 samples. For offline audio, `audio_forward` zero-pads the tail to a multiple of 512, and the fixtures do the same.
- **Reset:** `reset_states()` zeroes state and context. The official offline helpers reset per file. For streaming, nobody resets on every utterance:
  - **pipecat** (`SileroVADAnalyzer`) resets after at least **2 s of audio** since the last reset, but only when the VAD state is QUIET and the last **5 windows** all scored **< 0.1**. Its reason: non-speech such as music, or long silence at 8 kHz, pushes the state toward under-reporting the speech that follows. A reset during speech makes the model briefly lose confidence.
  - smart-turn's `record_and_predict.py` resets every 5 s of wall clock, unconditionally.
- **Thresholds:**

| Source | Start (speech) | End (non-speech) | Timing |
|---|---|---|---|
| silero `get_speech_timestamps` and `VADIterator` | `p ≥ 0.5` | `p < neg_threshold = max(0.5 − 0.15, 0.01) = 0.35` | `min_silence_duration_ms 100`, `speech_pad_ms 30`, `min_speech_duration_ms 250` (timestamps only) |
| pipecat `VADParams` (defaults) | `p ≥ 0.7` **and** smoothed volume ≥ 0.6 | below either | `start_secs 0.2`, `stop_secs 0.2`: 6 consecutive 32 ms windows (`round(0.2 / 0.032)`) to enter SPEAKING or QUIET |
| smart-turn `record_and_predict.py` | `p > 0.5` | `p ≤ 0.5` | pre-speech 200 ms, end after 1000 ms of trailing silence, 8 s cap |

- On the fixtures, the noise floor scores 0.0008–0.03, except the first chunk after a reset (0.10). Pure zeros from a zero state score 0.0108. Speech scores 0.95–1.0, and onsets and offsets pass through 0.2–0.8 within one or two chunks.
- One call costs about 0.09 ms (§7). Running Silero on every 32 ms chunk is negligible.

---

## 4. Smart Turn: exact preprocessing

### 4.1 Parameters (`WhisperFeatureExtractor(chunk_length=8)`, called as in `inference.py`)

| Parameter | Value | Notes |
|---|---|---|
| sample rate | 16 000 Hz mono float32 | pipecat: `int16 / 32768.0`; resample to 16 k first if needed |
| window | **8 s = 128 000 samples** | `truncate_audio_to_last_n_seconds`: keep the last 128 000, or left-pad with zeros |
| `do_normalize` | **True** | zero-mean, unit-variance over the full 128 000 samples, including the left padding; eps **1e‑7** inside the sqrt; population variance |
| `padding` / `max_length` / `truncation` | `"max_length"` / 128 000 / True | no-ops, because the input is already exactly 128 000 |
| `padding_value` | 0.0 | |
| `dither` | 0.0 | |
| `n_fft` | 400 (25 ms) | rFFT size 400, so 201 bins with 40 Hz spacing |
| `hop_length` | 160 (10 ms) | |
| window function | **periodic** Hann, length 400 | `w[i] = 0.5 − 0.5·cos(2πi/400)` (= `torch.hann_window(400)`) |
| centering | `center=True`, **reflect** padding of 200 samples on each side | numpy `mode="reflect"` does not repeat the edge sample |
| frames | 801 computed, **the last is dropped**, so **800** | `log_spec[:, :-1]` |
| spectrum | power (squared magnitude, re² + im²) | no 1/N scaling |
| mel bank | 80 filters, 0–8000 Hz, **Slaney mel scale and Slaney area normalization** | the same as `librosa.filters.mel(sr=16000, n_fft=400, n_mels=80)` and Whisper's `mel_filters.npz` |
| log | `log10(max(mel, 1e‑10))` | |
| dynamic range | `max(L, max(L) − 8.0)` | global max over the whole 80×800 matrix |
| scaling | `(L + 4.0) / 4.0` | |
| output | float32 `[1, 80, 800]`, row-major, `index = mel·800 + frame` | |

### 4.2 Pseudo-code in the order Rust must do it

```text
const SR = 16000, WIN = 128000, N_FFT = 400, HOP = 160, N_MELS = 80, N_FRAMES = 800, N_BINS = 201

// 0. turn audio: f32 at 16 kHz, i16 / 32768.0, from the turn start (including pre-speech) to now
fn smart_turn_input(turn: &[f32]) -> [f32; 80 * 800]:
    // 1. window: keep the last 8 s, else LEFT-pad with zeros
    w = if turn.len() >= WIN { turn[len - WIN ..] } else { zeros(WIN - len) ++ turn }

    // 2. normalize over all 128000 samples (padding included); accumulate in f64
    mean = Σ w / WIN
    var  = Σ (w − mean)² / WIN                          // population variance
    y    = (w − mean) / sqrt(var + 1e-7)                 // back to f32

    // 3. reflect-pad 200 on each side, giving 128400 samples
    p = [y[200], y[199], …, y[1]] ++ y ++ [y[WIN−2], y[WIN−3], …, y[WIN−201]]

    // 4. STFT plus mel, frames t = 0..800 (frame 800 is never computed)
    hann[i] = 0.5 − 0.5·cos(2π·i / 400)                  // periodic
    for t in 0..800:
        X = FFT_400( p[t·160 + i] · hann[i]  for i in 0..400 )
        P[k] = re(X[k])² + im(X[k])²     for k in 0..=200
        M[m][t] = Σ_k W[m][k] · P[k]     for m in 0..80

    // 5. log, clamp, scale
    L = log10(max(M, 1e-10))
    L = max(L, max_all(L) − 8.0)
    L = (L + 4.0) / 4.0
    return L                                             // ONNX input [1, 80, 800]

// Slaney mel bank, computed once in f64, stored as f32
hz_to_mel(f) = f < 1000 ? 3f/200 : 15 + ln(f/1000) · 27/ln(6.4)
mel_to_hz(m) = m < 15  ? 200m/3 : 1000 · exp(ln(6.4)/27 · (m − 15))
pts[i] = mel_to_hz( i · hz_to_mel(8000) / 81 )           // i = 0..=81 (hz_to_mel(0) = 0)
bin_hz[k] = 40 · k                                       // k = 0..=200
W[m][k] = max(0, min( (bin_hz[k] − pts[m]) / (pts[m+1] − pts[m]),
                      (pts[m+2] − bin_hz[k]) / (pts[m+2] − pts[m+1]) )) · 2 / (pts[m+2] − pts[m])

// 6. inference
prob = run(input_features = L)["logits"][0][0]           // already a probability
complete = prob > 0.5
```

Notes:
- After normalization the left padding is a constant `−mean/std`, which is about 4e‑4 for these clips. A periodic Hann window leaks a constant only into FFT bins 0 and 1, and bin 0 has zero weight in every filter. So in these fixtures the padding frames sit exactly at the clamp floor `(max(L)−8+4)/4`, which is `−0.0807198` for `dana.wav`. A wrong floor shows up immediately in frames 0–2. Audio with a real DC offset would lift those frames above the floor, so do not hard-code it.
- Each filter is non-zero over only 1–14 of the 201 bins (`nonzero_bins` in the fixture). A sparse mel product makes features much cheaper than the naive 80×201×800 multiply. The naive f32 Rust version takes about 9 ms (§7).
- A pure f32 implementation (rustfft) is accurate enough: a maximum abs difference of 1.65e‑5 from the golden values, with a mean of 2.7e‑8 (§6.3). f64 is not required, except for the normalization sums.
- Do not hand unpadded audio to a transformers-style extractor and let it pad. It would pad on the right and normalize only over the real samples. That is not what Smart Turn was trained on (`train.py` calls the same left-pad-then-extract path as `inference.py`).

### 4.3 Output and threshold

`prob = P(complete)`. The official threshold is `> 0.5` (`inference.py`, pipecat). The README says to "run Smart Turn on the entire recording of the user's turn, truncating from the beginning". If more speech arrives before the result, re-run on the whole turn including the new audio, not on the new segment alone. Audio from previous turns is not needed.

---

## 5. How the official pipeline combines VAD and Smart Turn

### 5.1 pipecat (`LocalSmartTurnAnalyzerV3` + `SileroVADAnalyzer`, main @ 8e8f937)

1. Silero scores every 512-sample window. The VAD state machine runs QUIET → STARTING → SPEAKING → STOPPING → QUIET with `confidence 0.7`, `start_secs 0.2`, `stop_secs 0.2` and `min_volume 0.6`. Pipecat recommends keeping `stop_secs = 0.2` with Smart Turn, and warns when it differs.
2. All input audio is appended to the turn analyzer's buffer, as int16 with a timestamp. The speech start time is set when the VAD first reports SPEAKING.
3. On **VAD stop** (`VADUserStoppedSpeakingFrame`, which is about 0.2 s after speech ends), `analyze_end_of_turn()` runs Smart Turn once. The segment runs from `speech_start − (pre_speech_ms 500 + vad start_secs 0.2 s)` to now, keeping the last 8 s.
4. `prob > 0.5` → COMPLETE: the buffer is cleared. Otherwise INCOMPLETE: the buffer is kept. If the user speaks again, the next VAD stop re-runs Smart Turn on the whole turn from the original start.
5. **Fallback:** if Smart Turn said INCOMPLETE and silence reaches `SmartTurnParams.stop_secs = 3 s`, the turn is forced COMPLETE.
6. Session options: `ORT_SEQUENTIAL`, `inter_op 1`, `intra_op = cpu_count` (default **1**), `ORT_ENABLE_ALL`, bundled **int8** cpu model.

### 5.2 smart-turn `record_and_predict.py` (demo)

VAD `p > 0.5` per 512 chunk. A segment starts with 200 ms of pre-speech, ends after **1 s** of trailing non-speech or at 8 s, and Smart Turn runs once per segment.

### 5.3 What the fixture simulation shows

`smart_turn_probs.json → pipeline_turn_wav` replays §5.1 over `turn.wav`. The volume gate is ignored, and sample indices replace timestamps.
- VAD start at chunk 21. The first VAD stop at chunk 85 (after "…and, um") gives **0.0059, incomplete**, and is stable (jitter 2e‑4).
- VAD start at chunk 111. The second stop at chunk 153 (0.18 s after "Dana.", whole turn) gives **0.221 int8 / 0.219 fp32, incomplete**. That point is unstable for int8 (jitter 0.23). Pipecat would wait for the 3 s fallback here.

### 5.4 Implication for Wingsuit (observation, not yet a decision)

Smart Turn's answer depends heavily on where the window ends during the first few hundred ms of silence:

| Cut after "Dana." | whole turn int8 / fp32 | "Dana" segment only, int8 / fp32 |
|---|---|---|
| +0.00 s | 0.736 / 0.939 | 0.984 / 0.987 |
| +0.18 s | 0.539 / 0.440 (the pipeline's own cut at +0.184 s gives 0.221 / 0.219) | 0.860 / 0.968 |
| +0.50 s | 0.878 / 0.942 | 0.966 / 0.987 |
| +1.00 s | 0.920 / 0.976 | 0.972 / 0.989 |

These are cheap calls (3 ms with fp32 + CoreML), so it is worth considering re-running Smart Turn every 100–200 ms of continued silence, rather than once at VAD stop followed by a 3 s fallback. This belongs in the M1 turn-state-machine design and should be measured on real recordings.

---

## 6. Golden fixtures (`crates/ears/tests/fixtures/`, 676 KB total)

### 6.1 Files

| File | What it is |
|---|---|
| `q4_and.wav` | `say -v Samantha "open the Q4 sheet and"`, then `afconvert -f WAVE -d LEI16@16000 -c 1`. 24 599 samples (1.54 s). Smart Turn: **0.928, complete** (the surprise in §0.9). |
| `q4_and_um.wav` | `"open the Q4 sheet and, um"`, 32 957 samples (2.06 s). **0.0057, incomplete.** |
| `dana.wav` | `"send the reply to Dana."`, 22 151 samples (1.38 s). **0.987, complete.** |
| `turn.wav` | 0.5 s noise, `q4_and_um`, 0.8 s noise, `dana`, 1.0 s noise, with a seeded Gaussian floor (σ = 16 LSB, about −66 dBFS) over everything. 91 908 samples. Layout in `smart_turn_probs.json`. |
| `silero_vad_probs.json` | Per-chunk Silero probabilities (7 significant digits) for all 4 WAVs: reset per file, tail zero-padded. 49 / 65 / 44 / 180 chunks. Includes each WAV's SHA-256. |
| `smart_turn_features.json` | For `dana.wav`: normalization mean/std (−2.72603035e‑5 / 0.06748815444), `log10_max_before_clamp` 3.6771206, clamp floor, stats over the 80×800 matrix (**mean 0.061725958, std 0.37717997, min −0.080719829, max 1.9192802**), all 80 values of frames **0, 1, 2** (padding, at the floor), **661–663** (the first frames above the floor), and **797–799**, plus all 800 `frame_means` and 80 `mel_means`. For `q4_and_um.wav`: stats and normalization only. Also the mel bank's 80 column sums and the non-zero bin range of each filter. |
| `dana_features.f32` | The full golden feature matrix for `dana.wav`: 64 000 float32 little-endian values, no header, `[1, 80, 800]` row-major. This lets the ONNX call be tested apart from the Rust feature code. |
| `smart_turn_probs.json` | For each WAV: `prob_int8`, `prob_fp32`, `int8_jitter`, `left_pad_samples`. Also the `golden_features` entry and the `pipeline_turn_wav` simulation (§5.3). |
| `gen_golden.py` | Regenerates everything: `uv run crates/ears/tests/fixtures/gen_golden.py` (inline deps, no torch, models from the cache dir). WAVs are never overwritten without `--rebuild-wavs`, because `say` output varies between macOS releases. Verified: a clean `uv run --script` run reproduces all JSON and `.f32` outputs byte for byte. |

| WAV | Smart Turn int8 | fp32 | int8 jitter (σ = 1e‑5) |
|---|---|---|---|
| `q4_and.wav` | 0.92825359 | 0.87893367 | **0.163** (unstable) |
| `q4_and_um.wav` | 0.0057105124 | 0.0052351654 | 0.0007 |
| `dana.wav` | 0.98703671 | 0.98999929 | 0.0034 |
| `turn.wav` (whole) | 0.91702676 | 0.97645295 | 0.028 |

### 6.2 How the reference is computed

- Silero: our numpy port of `OnnxWrapper` (CPU EP, intra and inter threads 1). It equals the official `silero_vad` 6.3 package (`load_silero_vad(onnx=True).audio_forward`) with a difference of exactly 0.
- Features: `transformers.WhisperFeatureExtractor(chunk_length=8)` called exactly as in `inference.py`, forced onto the **numpy path**. That is the path `requirements_inference.txt` gives you, since it has no torch.
- Probabilities: CPU EP, `ORT_SEQUENTIAL`, inter 1, intra 1, `ORT_ENABLE_ALL`. The Python output does not depend on the optimization level (checked at all 5 levels).

### 6.3 Measured agreement (this Mac)

| Comparison | Max abs diff | Mean abs diff |
|---|---|---|
| Features: transformers torch path vs numpy path | 1.6e‑5 | 3e‑8 |
| Features: pipecat vendored numpy vs numpy path | 1.2e‑7 | 5e‑8 |
| Features: independent f64 reference (`features_reference`) | 5.8e‑6 | 5e‑8 |
| Features: same reference in f32 (numpy) | 1.2e‑5 | 7e‑8 |
| **Features: Rust f32 + rustfft (scratch crate)** | **1.65e‑5** | **2.7e‑8** |
| Silero: Rust (`ort`, Homebrew ORT 1.32) vs JSON | 5e‑8 | n/a |
| Smart Turn int8 and fp32, golden features, Rust with `PreferCPU` | **0** (identical to 8 digits) | n/a |
| Smart Turn int8, golden features, Rust with the **default** policy (CoreML auto-added) | 1.2e‑3 (fp32: 2.3e‑6; Rust features on `q4_and`: 1.5e‑2) | n/a |
| Smart Turn fp32, Rust features vs JSON (`PreferCPU`) | 6.5e‑7 | n/a |
| Smart Turn int8, Rust features vs JSON (`PreferCPU`) | ≤ 5e‑9 for `q4_and`, `q4_and_um`, `dana`; **8.6e‑3 on `turn.wav`** (jitter 0.028) | n/a |

### 6.4 Suggested Rust golden tests and tolerances

The model tests read the real models and therefore sit behind the `models` feature or `#[ignore]` (spec §11). The fp32 file is fetched only with `scripts/fetch-models.sh --fp32`, so fp32 tests should skip with a clear message when it is missing.

1. **Mel bank:** the column sums match `mel_filters.column_sums` within 1e‑6, and the non-zero ranges match exactly.
2. **Features** (`dana.wav` vs `dana_features.f32` and the JSON): max abs ≤ **5e‑5**, mean abs ≤ **1e‑6**, stats within 1e‑5, chosen frames within 5e‑5. Also check `left_pad_samples` and `first_frame_above_floor = 661`.
3. **Smart Turn ONNX call:** feed `dana_features.f32` and expect int8 0.98703671 and fp32 0.98999929 within **1e‑4**. Observed: exact. A 1e‑3 miss means the session is not CPU-only (§0.1).
4. **Smart Turn end-to-end** (Rust features): with fp32, every WAV within **1e‑3**. With int8, within **0.02**, but only where `int8_jitter < 0.005` (`q4_and_um`, `dana`). Otherwise assert only the class, or use fp32.
5. **Silero:** per-chunk probabilities within **1e‑4** (observed 5e‑8), and `num_chunks` equal.
6. **Turn state machine:** replay `turn.wav` and assert the VAD start and stop chunks (21, 85, 111, 153) from `pipeline_turn_wav.events`. Assert the first stop's probability (stable). Check the second stop with fp32 only.

---

## 7. Latency baseline (median of 20 calls after 5 warm-ups)

Python numbers come from the scripts in §6.2. Rust numbers come from the scratch crate (`ort` rc.15, `load-dynamic`, Homebrew ORT 1.32.0, `PreferCPU` unless noted). **The machine was busy:** a VM held 7–10 cores for most of the session. Treat the "lighter load" column (15-min load average about 10) as the baseline, and the loaded column as a realistic worst case. The M0 harness should re-measure on a quiet machine.

| Step (ms, median) | Python, lighter load (18:35) | Python, heavy load (18:55, 1-min load 26–40) | Rust, load 20–26 |
|---|---|---|---|
| Silero, one 512-sample call, 1 thread | **0.095** | 0.098 | **0.095** |
| Silero, all 180 chunks of `turn.wav` streamed | 17.5 | 242 | n/a |
| Smart Turn features, 8 s window | transformers numpy **5.2**; transformers torch 1.2; pipecat vendored numpy 1.5 | 10.3 / 16.2 / 4.3 | **9.2** (naive f32 rustfft, dense mel product) |
| int8, CPU EP, 1 thread (pipecat default) | 45.6 | 302 | 49.4–50.7 |
| int8, CPU EP, 4 threads | 13.9 | 59.0 | n/a |
| int8, CPU EP, default threads | **11.2** | 56.8 | 14.7–26.8 |
| fp32, CPU EP, 1 thread | 89.2 | 169 | 89.8–93.8 |
| fp32, CPU EP, 4 threads | 27.3 | 80.0 | n/a |
| fp32, CPU EP, default threads | 21.5 | 149 | 20.1–20.6 |
| **fp32, CoreML EP** (MLProgram, ALL, `s6 = 1`) | **3.24** (first load 11.4 s) | 3.83 (load 14.2 s) | **3.21** (18:40); 12.1 (18:57, loaded); first load 11.7–18.6 s |
| fp32, CoreML MLProgram, CPUAndGPU / CPU+ANE | 3.29 / 10.96 | n/a | n/a |
| fp32, CoreML NeuralNetwork format | 51.0 | n/a | n/a |
| int8, CoreML EP (MLProgram, ALL) | 32.4 (output drifts: 0.321 vs 0.375 on CPU) | 80.0 | n/a |
| int8 / fp32 with `ort`'s **default** policy (CoreML auto-added) | n/a | n/a | int8 60–70, fp32 221–247 |

Takeaways:
- Silero costs about 0.1 ms per 32 ms chunk, which is noise.
- Smart Turn end to end (features plus model) takes about **6–12 ms** with fp32 on CoreML, about **20–30 ms** with int8 on the CPU EP using all threads, and **45–60 ms** with pipecat's single-thread int8 default. All of these fit the M1 "end-of-turn call under 500 ms" budget. The CoreML compile (7–19 s) must happen at startup or come from the model cache, never on the first pause.
- A sparse mel product (each filter spans at most 14 bins) and a real-input FFT should bring Rust features well under the naive 9 ms.

---

## 8. The `ort` crate

`ort` is at **2.0.0-rc.15** (2026-10-19). 2.0 has no stable release yet. The license is **MIT OR Apache-2.0** and the MSRV is 1.92; the workspace pins rustc 1.100.1. With the default features (`std`, `ndarray`, `tracing`, `download-binaries`, `tls-native`, `copy-dylibs`, `api-31`), the `ort-sys` build script downloads a prebuilt **static** ONNX Runtime **1.31.0** from pyke's CDN. For `aarch64-apple-darwin` there is exactly one build, `https://cdn.pyke.io/0/pyke:ort-rs/ms@1.31.0/aarch64-apple-darwin+coreml.tar.lzma2`, with SHA-256 `4033efca…ed68c` pinned in `ort-sys/build/download/dist.tsv`. It is built with the CoreML EP and cached under `~/Library/Caches/ort.pyke.io`. Set `ORT_SKIP_DOWNLOAD`/`ORT_OFFLINE` to skip the download, or `ORT_LIB_PATH` to link your own build.

**Wingsuit uses `load-dynamic` instead** (root `Cargo.toml`: `default-features = false`, `["std", "ndarray", "tracing", "load-dynamic", "api-31"]`). Nothing is linked. `ort::init_from(path)?.build()?` returns the `Environment` that `Session::builder(&env)` needs in rc.15, or ORT is found through `ORT_DYLIB_PATH`. Homebrew's `onnxruntime` **1.32.0** (MIT) exports `OrtSessionOptionsAppendExecutionProvider_CoreML` and works, and its outputs match the pip wheel's exactly.

The typed `ep::CoreML` builder (`with_model_format(ModelFormat::MLProgram)`, `with_compute_units(ComputeUnits::All | CPUAndGPU | CPUAndNeuralEngine | CPUOnly)`, `with_static_input_shapes`, `with_model_cache_dir`) only compiles with the **`coreml` cargo feature, which the workspace does not enable yet**. Without it, CoreML still gets attached through the auto-device policy (§0.1), but you get no control over its options.

Verified rc.15 API surface:

```rust
use ort::{session::{Session, builder::{AutoDevicePolicy, GraphOptimizationLevel}}, value::Tensor};

let env = ort::init_from("/opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib")?.build()?;

// Silero (CPU only)
let mut vad = Session::builder(&env)?
    .with_auto_device(AutoDevicePolicy::PreferCPU)?          // see §0.1
    .with_intra_threads(1)?.with_inter_threads(1)?
    .commit_from_file(models.join("silero_vad.onnx"))?;
let out = vad.run(ort::inputs![
    "input" => Tensor::from_array(([1usize, 576], x))?,     // Vec<f32>, 64 ctx + 512
    "state" => Tensor::from_array(([2usize, 1, 128], state))?,
    "sr"    => Tensor::from_array(((), vec![16000i64]))?,   // rank-0 int64
])?;
let (_, p) = out["output"].try_extract_tensor::<f32>()?;     // p[0]
let (_, s) = out["stateN"].try_extract_tensor::<f32>()?;     // next state

// Smart Turn fp32 on CoreML (needs the `coreml` cargo feature)
let mut st = Session::builder(&env)?
    .with_dimension_override("s6", 1)?                        // static batch, required by MLProgram
    .with_execution_providers([ort::ep::CoreML::default()
        .with_model_format(ort::ep::coreml::ModelFormat::MLProgram)
        .with_compute_units(ort::ep::coreml::ComputeUnits::All)
        .with_model_cache_dir(cache_dir)                      // avoids the 7–19 s compile on each launch
        .build()])?
    .commit_from_file(models.join("smart-turn-v3.2-gpu.onnx"))?;
let out = st.run(ort::inputs!["input_features" => Tensor::from_array(([1usize, 80, 800], feats))?])?;
let (_, prob) = out["logits"].try_extract_tensor::<f32>()?;  // prob[0], already sigmoid
```

`Session::run` takes `&mut self` in rc.15.

---

## 9. Open items

- **Which Smart Turn file to ship.** The measurements point to fp32 (`-gpu.onnx`, 32 MB) on CoreML: 3.2 ms per call, more accurate (+1.1 points), and stable. The fallback is fp32 on the CPU EP. The int8 model is the pipecat default, but on this Mac it is both jittery and slower under CoreML. Enabling `ort`'s `coreml` feature in `[workspace.dependencies]` is the builder's call. `fetch-models.sh --fp32` already fetches the file.
- **Re-running Smart Turn during silence** (§5.4) needs real recordings to tune.
- **TTS is not valid eval data for "incomplete"** unless it ends in a filler or a clearly continuing phrase (§0.9). M1's "early cut-ins under 5% on our recordings" target needs human recordings.
