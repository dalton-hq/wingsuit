# Faster voice commands on a 16 GB Mac

16 December 2026 · Apple M2 Pro · macOS 26.5 · Local-only mode

**Keep Apple DictationTranscriber, Silero VAD and Smart Turn v3.2 as the baseline. Benchmark Moonshine v2 Small Streaming first, then Medium if Small struggles with names.** The test Mac requested Voxtral but lacked its weights, so the runtime used Apple’s transcriber. Measure speech and planning separately to locate each delay.

## What sets the speed target

OpenAI reports that Skydive streams voice tokens and desktop video while actions are in flight. It measured 17× and 26× faster perception-to-click times on its two tiers against existing computer use with the same GPT-6.1 Terra model. Those figures measure a whole system. They provide no absolute speech latency or comparable local Mac result. Wingsuit can overlap partial transcription with finding the named window and preparing a candidate list, keep screen access scoped to authorized windows, and recheck state at commit. [OpenAI launch report, 14 December 2026](https://openai.com/index/meet-skydive/)

## Evidence and model choices

| Component | Evidence | Next experiment |
|---|---|---|
| Speech recognition today | The [Mac probes](../reference/apple-shell-apis.md) measured 615–810 ms to the first partial with warm DictationTranscriber and 600–1,270 ms with SpeechTranscriber. Dictation also updated more frequently. Apple documents the accuracy cost of [frequent finalization](https://developer.apple.com/documentation/speech/dictationtranscriber/reportingoption). | Keep [volatile partials](../../shell/Sources/Audio/Transcriber.swift). Compare frequent finalization on and off, with explicit finalization at turn end in both runs. Count changes to app names, numbers and negations. |
| Streaming English challenger | [Moonshine](https://github.com/moonshine-ai/moonshine/blob/main/docs/models/available-models.md) lists MIT English Small and Medium Streaming at 123M and 245M parameters. The authors report 7.84% and 6.65% word error on their floating-point reference benchmark. Their [latency measurement](https://github.com/moonshine-ai/moonshine/blob/main/docs/using/benchmarks.md) starts after speech stops. | Replay the same clips through a local adapter. Try 80 and 160 ms update intervals and measure actual first words. Avoid the default 500 ms cadence. Preserve Apple for unsupported languages. |
| Voice activity and endpoint | [Silero VAD](https://github.com/snakers4/silero-vad) is MIT. [Smart Turn v3.2](https://huggingface.co/pipecat-ai/smart-turn-v3/tree/main) is BSD-2-Clause. Both are already cached. The [existing settings](../../crates/ears/src/turn.rs) give the first decision 300 ms of silence, with a second look for borderline pauses. | Measure feature extraction separately from ONNX. Benchmark the cached FP32 Core ML path against CPU under simultaneous planning. Confirm cold compilation cost and [cache behavior](../reference/ears-models.md). Keep the pause threshold until cut-ins are measured. |
| Larger local option | [Voxtral Mini 4B Realtime](https://huggingface.co/mistralai/Voxtral-Mini-4B-Realtime-2602) supports 13 languages under Apache-2.0. Its minimum configured delay is 240 ms. The [current runner](https://github.com/antirez/voxtral.c/blob/main/README.md) downloads about 8.9 GB of BF16 weights. | Reserve for higher-memory trials. Measure memory pressure, cold load and finalization with the picker and planner resident. |
| Hosted option | [GPT-Realtime-Whisper](https://developers.openai.com/api/docs/models/gpt-realtime-whisper) offers streaming transcription at $0.017 per audio minute. [GPT-Realtime-2.1](https://developers.openai.com/api/docs/models/gpt-realtime-2.1) supports speech, images and tool calls. Its predecessor [GPT-Realtime-2](https://developers.openai.com/api/docs/models/gpt-realtime-2) is deprecated. | Only test with explicit cloud consent, outside local-only mode. Start with audio-only transcription. Consider 2.1 if conversational interruptions and spoken feedback justify extra cost. |

## Measurement and rollout

1. **Validate trace alignment.** VAD counts segments that produce no words. The speech recognizer skips them. The [first-partial report](../../crates/trace/src/metrics.rs) now matches the first nonempty partial to the latest unused onset within a run. It uses capture time so a word arriving before the 250 ms VAD confirmation still counts. Historical samples with conflicting IDs are excluded. Report the sample count alongside percentiles.
2. **Check the tail.** A read-only sample from two local runs with speech partials contained 15 automatic turn ends with a preceding VAD speech end. From the last voiced frame to the turn decision, nearest-rank p50 was 481 ms and p95 was 1,504 ms, including one forced end. The 14 model decisions alone had p95 of 718 ms. This is a small engineering sample with no cut-in labels. Collect at least 100 real, opt-in turns before tuning thresholds.
3. **Compare paired clips.** Use identical 16 kHz audio paced in 32 ms frames. Include commands with pauses, corrections, side conversations, spoken numbers, website and app names, and a hard stop. Separate cold and warm sessions and repeat during planning. Keep clips local. Report first nonempty partial, first stable action and target, final delay, cut-ins, command success, and peak memory. Count missing transcripts as failures.
4. **Promote on both speed and accuracy.** Aim for p50 below 300 ms to the first partial and 500 ms to the turn decision, report both p95s, and require under 5% early cut-ins. Reject any candidate that increases wrong-target actions or lowers verified completion. Keep send, delete, payment and posting behind final intent and confirmation. Treat a synthetic speech result as a regression check only.

## Paired replay of 20 English commands

**Keep Apple Dictation for live commands.** [Moonshine Small Streaming](https://github.com/moonshine-ai/moonshine/blob/main/docs/models/available-models.md) produced text sooner, but the first word changed on all 20 clips at both settings. For “turn on do not disturb” it briefly said “turn it off” and then completed a line after “turn on”. It split all seven commands with a mid-sentence pause. Keep turn detection separate from line completion and verify the target before acting.

| Recognizer | First nonempty text p50 / p95 | First correct stable word p50 / p95 | Exact final transcript |
|---|---:|---:|---:|
| Apple Dictation | 780 / 793 ms | 780 / 804 ms (20 clips) | 18/20 |
| Moonshine Small, 80 ms | 388 / 437 ms | 797 / 1,261 ms (19 clips) | 15/20 |
| Moonshine Small, 160 ms | 387 / 597 ms | 802 / 1,289 ms (19 clips) | 15/20 |

The table covers one real-time pass per setting after model loading on the M2 Pro. Nearest-rank timings start at the **annotated speech onset**, 300 ms into each synthetic WAV. Wingsuit’s VAD clock gave Apple 757 / 803 ms on the same files. A stable first word matches the reference and survives every later revision. Both Moonshine runs replaced “save” with “say”. Exact matches ignore case, punctuation and apostrophes. No app actions or microphone input were involved.

<details>
<summary>Reproduce from generated WAVs</summary>

From the repo root, use [the fixture generator](../../evals/audio/generate.sh) if needed. For Apple, run `shell/build/Wingsuit.app/Contents/MacOS/Wingsuit --transcribe-file evals/audio/generated/t001.wav --realtime --no-install` for each ID below and subtract the annotated onset from each `t_ms`.

Use a disposable Python 3.12 environment with [moonshine-voice 0.1.6](https://pypi.org/project/moonshine-voice/0.1.6/). This loads only the [MIT English model](https://github.com/moonshine-ai/moonshine/blob/main/docs/license.md) (`quantized_26_11_02`, 142,465,862 bytes) and paces 512-sample frames at 16 kHz. Set both the Python update interval and the [native transcription interval](https://github.com/moonshine-ai/moonshine/blob/main/core/moonshine-c-api.cpp). The last three columns report first text in ms, stable word in ms and exact match.

```bash
venv=$(mktemp -d)
python3 -m venv "$venv"
"$venv/bin/python" -m pip install --no-cache-dir moonshine-voice==0.1.6
"$venv/bin/python" - <<'PY'
import json, re, sys, time, wave
from pathlib import Path
import moonshine_voice as m
import numpy as np
from moonshine_voice.download import download_model_from_info, find_model_info

def words(text):
    return re.findall("[a-z0-9]+", text.lower().replace("'", "").replace("’", ""))

info = find_model_info("en", m.ModelArch.SMALL_STREAMING)
path, arch = download_model_from_info(info, cache_root=Path(sys.prefix))
for interval in (0.08, 0.16):
    model = m.Transcriber(path, arch, options={"transcription_interval": interval})
    for n in (1,2,3,4,5,6,7,8,10,11,12,19,21,22,24,31,32,37,39,42):
        wav = Path(f"evals/audio/generated/t{n:03}.wav")
        truth = json.loads(wav.with_suffix(".truth.json").read_text())["segments"]
        ref = words(" ".join(s["text"] for s in truth))
        with wave.open(str(wav)) as f:
            pcm = np.frombuffer(f.readframes(f.getnframes()), "<i2").astype("f") / 32768
        frames = np.pad(pcm, (0, -len(pcm) % 512)).reshape(-1, 512).tolist()
        stream = model.create_stream(update_interval=interval)
        lines, events = {}, []
        def receive(e):
            ms = (time.monotonic_ns()-start)//10**6 - truth[0]["start_ms"]
            lines[e.line.line_id] = e.line.text
            text = " ".join(lines.values())
            if text.strip():
                events.append((ms, words(text)[:1]))
        stream.add_listener(receive)
        stream.start()
        start = time.monotonic_ns()
        for k, frame in enumerate(frames, 1):
            time.sleep(max(0, k*0.032 - (time.monotonic_ns()-start)/1e9))
            stream.add_audio(frame, 16000)
        final = words(" ".join(line.text for line in stream.stop().lines))
        stable = None
        if final[:1] == ref[:1]:
            for ms, first in reversed(events):
                if first != ref[:1]:
                    break
                stable = ms
        print(interval, wav.stem, events[0][0] if events else None, stable, final == ref, flush=True)
        stream.close()
    model.close()
PY
```

</details>
