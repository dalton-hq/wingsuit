# Wingsuit: notes for agents working in this repo

Wingsuit is an open-source (MIT) macOS voice pilot: a Rust core (`crates/`) plus a thin Swift menu-bar app (`shell/`).

Before changing anything, read:
- `docs/superpowers/specs/2026-12-15-wingsuit-design.md`: the build decisions. This wins over the plan.
- `docs/superpowers/plans/2026-12-15-wingsuit.md`: the task plan.
- `docs/research/2026-12-15-wingsuit-research-and-build-plan.md`: the source plan (targets, loops, commit rules, UX rules).
- `docs/design/wingsuit-overlay-designs.pdf`: the visual spec for the bar, overlay, panel and settings.
- `docs/reference/*.md`: verified facts about cua-driver, `/v1/systemone`, the ONNX models, Apple APIs and the Anthropic HTTP API. Use them instead of memory.

## Rules
- **TDD.** Write the failing test first, see it fail, then write the code. Every feature has tests.
- **Hermetic tests.** `make test` (`cargo test --workspace`) must never drive real apps, open the mic or call the network. Use the fakes (`FakeDriver`, `FakeDecider`, `FakeLlm`, a fake shell peer). Tests that touch the real desktop, sidecars (Kev, Laya, Ollama, cua-driver) or the network are `#[ignore]` and run through `make e2e`, `make eval` or `cargo test -- --ignored`. Local ONNX model tests (Silero, Smart Turn) run when the files are in `~/Library/Caches/Wingsuit/models/` (`scripts/fetch-models.sh`) and skip with a printed note otherwise.
- **Dependencies.** Add external crates only through `[workspace.dependencies]` in the root `Cargo.toml`, and only with permissive licenses. `make deny` fails on GPL or AGPL. Never use cua's AGPL perception extension.
- **Docker.** Use `docker compose`, never `docker-compose`.
- **One clock.** Timestamps are `CLOCK_UPTIME_RAW` nanoseconds (`wingsuit_proto::clock::now_ns()` in Rust, `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` in Swift).
- **Zero stolen focus.** Never activate or raise an app, move the user's cursor, or retry in the foreground automatically.
- **Privacy.** Apps on the blackout list are never captured or sent anywhere. In local-only mode, nothing may leave loopback.
- **Disk.** A Rust build folder is 6–19 GB. Delete any build folder you made yourself (a `CARGO_TARGET_DIR` in a scratchpad, a verify worktree) as soon as you have your result. `make prune` deletes the build folders of worktrees that are merged, clean, idle and not in use.

## Toolchain quirks on this Mac
- Rust: `~/.cargo/bin/cargo` (1.100.1, pinned in `rust-toolchain.toml`). Run `source ~/.cargo/env` if `cargo` is not on PATH.
- ONNX Runtime is loaded at runtime (`ort` with `load-dynamic`). The Makefile exports `ORT_DYLIB_PATH=/opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib`. Export it yourself when running `cargo test` for `wingsuit-ears` outside `make`.
- Swift: Command Line Tools only, no Xcode. SwiftPM and XCTest are broken. A stale `module.modulemap` in CLT breaks `import Foundation` unless `swiftc` gets a VFS overlay. `shell/Makefile` handles this. Build Swift only through `make -C shell …`.

## Commands
- `make test`: all hermetic tests.
- `make lint`: rustfmt and clippy with `-D warnings`.
- `make deny`: the license gate.
- `make prune`: delete the build folders (`target/`) of worktrees that are done. `scripts/prune-builds.sh --dry-run` lists them first.
- `cargo test -p wingsuit-<crate>`: one crate.

## Commits
Small commits, conventional prefixes (`feat:`, `fix:`, `test:`, `docs:`, `chore:`). End every commit message with:

```
Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
```
