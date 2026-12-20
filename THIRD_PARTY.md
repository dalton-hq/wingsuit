# Third-party software and models

Wingsuit is MIT-licensed (see [LICENSE](LICENSE)). It uses the following third-party software and models. None of it is GPL, LGPL or AGPL, and `make deny` checks the Rust dependencies on every build.

## Speech runtime

| Component | License | Notes |
|---|---|---|
| [ONNX Runtime](https://github.com/microsoft/onnxruntime) | MIT, © Microsoft Corporation | The installer sets up the Homebrew runtime on your Mac. Source builds also copy the library into the app. The prebuilt ZIP uses the installed runtime. |

## Downloaded at install time

| Component | License | Notes |
|---|---|---|
| [Silero VAD](https://github.com/snakers4/silero-vad) v6 | MIT, © Silero Team | Voice activity. Pinned by commit and SHA-256 in `scripts/fetch-models.sh`. |
| [Smart Turn v3](https://huggingface.co/pipecat-ai/smart-turn-v3) | BSD-2-Clause, © Daily | End-of-turn detection. Pinned by revision and SHA-256. Its backbone is OpenAI's [Whisper](https://github.com/openai/whisper) (MIT). |

`crates/ears/src/mel.rs` computes Whisper-style log-mel features. It is written from the standard librosa/Whisper definition, not copied from another implementation.

## Installed separately

| Component | License | Notes |
|---|---|---|
| [cua-driver](https://cua.ai/driver/) 0.76.3 | MIT | Installed with its official installer by `./install.sh`; Wingsuit runs it embedded. Wingsuit never uses cua's optional AGPL perception extension. |
| [Kev](https://github.com/jaredpalmer/kev) | Apache-2.0 | Optional local picker model, set up with `uv`. |
| [Ollama](https://ollama.com) and the models you pull | Ollama: MIT; each model has its own license | Optional. You choose the models. |
| [Laya](https://huggingface.co/verdict-models/laya) served by [Verdict](https://github.com/sgyaqing/verdict) | Apache-2.0 | Optional, opt-in with `--with-laya`, run through `docker compose`. |

## Rust crates

The download includes the dependency license texts and Rust standard library notices in its `Notices` folder. The Rust dependencies are listed in `Cargo.lock`. Every one is under a license in the allow list in [deny.toml](deny.toml) (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode and similar). To list them with their licenses:

```sh
cargo deny list
```
