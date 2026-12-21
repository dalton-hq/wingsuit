# Third-party software and models

Wingsuit is distributed under the [MIT license](LICENSE). Each bundled component retains its own license. In Finder, Control-click **Wingsuit.app**, choose **Show Package Contents**, then open `Contents/Resources/Notices`. Keep these notices with any redistributed copy.

## Included in the macOS download

| Component | License and attribution | Files in `Notices` |
|---|---|---|
| [Cua Driver 0.76.3](https://github.com/trycua/cua/releases/tag/cua-driver-rs-v0.76.3) embedded CLI with [macOS timestamp patch](scripts/cua-event-time.patch) | MIT · Cua AI, Inc. | `Cua Driver LICENSE.txt`, `Cua Driver THIRD_PARTY_NOTICES.md` |
| [Ollama 0.40.25](https://github.com/ollama/ollama/releases/tag/v0.40.25) | MIT · Ollama | `Ollama/GO_LICENSE` includes the Go dependencies |
| llama.cpp, MLX Metal 3 and MLX-C | MIT · ggml authors, Apple Inc. and ml-explore | `Ollama/` contains the component licenses and additional credits |
| XGrammar | Apache-2.0 · XGrammar contributors | `Ollama/XGRAMMAR_LICENSE`, `Ollama/XGRAMMAR_NOTICE` |
| [ONNX Runtime 1.32.0](https://github.com/microsoft/onnxruntime/releases/tag/v1.32.0) | MIT · Microsoft Corporation | `ONNX-Runtime-LICENSE.txt`, `ONNX-Runtime-ThirdPartyNotices.txt`, `ONNX-Runtime-Privacy.md` |
| [Silero VAD 6.3](https://github.com/snakers4/silero-vad/tree/63d4a2a7bfce8cd9bb39ed8fa0afcb5236d73e01) | MIT · Silero Team | `Silero-VAD-LICENSE.txt` |
| [Smart Turn 3.2 CPU](https://huggingface.co/pipecat-ai/smart-turn-v3) and its [Whisper](https://github.com/openai/whisper) encoder | BSD-2-Clause · Daily, MIT · OpenAI | `Smart-Turn-LICENSE.txt`, `Whisper-LICENSE.txt` |
| Rust dependencies and standard library | Individual licenses listed with each component | `Third-party notices.txt`, `Rust standard library.html` |

ONNX Runtime uses [Eigen](https://github.com/eigen-mirror/eigen/tree/bc3b39870ecb690a623a3f49149a358b95c5781d) with [Microsoft’s patches](https://github.com/microsoft/onnxruntime/tree/v1.32.0/cmake/patches/eigen). Cua Driver’s notices link to the source for its UniFFI crates. Both Eigen and UniFFI use MPL-2.0, reproduced in `ONNX-Runtime-ThirdPartyNotices.txt`.

## Separate downloads

Language and vision models such as Qwen are downloaded separately through Ollama. Each model has its own license. Optional setups for [Kev](https://github.com/jaredpalmer/kev), [Laya](https://huggingface.co/verdict-models/laya) with [Verdict](https://github.com/sgyaqing/verdict), and [Voxtral](https://huggingface.co/mistralai/Voxtral-Mini-4B-Realtime-2602) with [voxtral.c](https://github.com/antirez/voxtral.c) also fetch their own software or weights. Wingsuit excludes Cua’s optional perception extension.

The speech filter includes a modified Kev 0.8B pointer head under Apache-2.0. The original Kev adapter, tokenizer and Qwen base weights download separately. See [speech model credits](models/speech/NOTICE.md) and [Kev license](models/speech/KEV-LICENSE). In the signed app both files are under `Contents/Resources/models/speech`.
