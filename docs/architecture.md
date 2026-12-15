# Architecture

A short tour of how Wingsuit is put together. The build decisions and their reasons are in [the design spec](superpowers/specs/2026-12-15-wingsuit-design.md), which wins if the two ever disagree. The facts about each outside component (cua-driver, `/v1/systemone`, the ONNX models, Apple's APIs, the Anthropic API) are in [`docs/reference/`](reference/).

## Two processes

| Process | Language | Job |
|---|---|---|
| `Wingsuit.app` (`shell/`) | Swift | Hears and shows. Mic capture, Apple's on-device speech-to-text, hotkeys, the listen-only input tap, the bar, the overlay, the agents panel and settings. Draws no decisions. |
| `wingsuit` core (`crates/`) | Rust | Decides. Turn detection, intent, picking elements, running agents, calling models, timing everything. |

The app starts the core as a child process and connects to it over a Unix socket at `~/Library/Application Support/Wingsuit/core.sock`. The core also runs without the app (`wingsuit run --headless`, `wingsuit do "…"`, `wingsuit bench`, `wingsuit eval`, `wingsuit mcp`), with audio and text from files, so most behaviour is testable with no UI.

The app is native because the bar and overlay must be non-activating, click-through windows above every other app, and because the mic, global hotkeys, the input tap, Apple's transcriber and text recognition are only reachable from native code.

## The core's crates

| Crate | What it does |
|---|---|
| `wingsuit-proto` | The socket messages, the frame codec and the clock. Mirrored in Swift; shared JSON fixtures in `proto/fixtures/` are round-tripped on both sides so the two cannot drift. |
| `wingsuit-ears` | Silero VAD and Smart Turn v3 on ONNX Runtime, the turn state machine, barge-in. |
| `wingsuit-eyes` | Turns one window's accessibility tree into a short numbered candidate list. Enforces the blackout list in one place. |
| `wingsuit-decide` | The `/v1/systemone` client for Kev and Laya: question bundles, routing, cancelling stale requests. |
| `wingsuit-llm` | The Anthropic Messages API (over HTTP) and Ollama, with the local-only allowlist. |
| `wingsuit-hands` | The `Driver` trait. `CuaMcpDriver` talks to cua-driver; `FakeDriver` is for tests. |
| `wingsuit-pilot` | Commit rules, spans, agents, window leases, loop detection, rollback, skills. |
| `wingsuit-trace` | Spans on one clock, SQLite storage, p50/p95 reports. |
| `wingsuit-core` | Config, the shell socket, sidecar control, doctor, bench and evals. |
| `wingsuit` (`crates/cli`) | The command line. |

## Three loops at three speeds

A faster loop never waits for a slower one. Each loop is its own task, and every in-flight call holds a cancellation token.

| Loop | Budget | What runs |
|---|---|---|
| Reflex | under 100 ms | Capture, hotkeys, Esc Esc, takeover events and overlay motion in Swift; voice activity on each 32 ms frame in the core. |
| Conversation | under 500 ms | The quick questions on every new word. The bar shows what Wingsuit understood within 300 ms. |
| Action | about 1 s a step | The picker chooses from the numbered list, cua-driver acts in the background, and `eyes` checks the result from an accessibility diff. |
| Deep think | seconds, rarely | An LLM, only when the picker is unsure, text must be composed, or a step needs recovery. |

## From a request to an action

1. **Hear.** The app captures 16 kHz mono audio and streams it to the core in 512-sample (32 ms) frames. At the same time Apple's transcriber streams partial and final text.
2. **Detect the turn.** `ears` runs Silero on each frame and Smart Turn on each pause, and decides whether you are finished or only thinking.
3. **Look.** `eyes` takes the target window's accessibility snapshot from cua-driver, keeps the visible, actionable elements, scores them against your words, and numbers the top ones. Apps on the blackout list are never captured.
4. **Decide.** On every new partial transcript, `decide` sends the transcript and the numbered list to the picker and drops any request still in flight. The reply carries calibrated probabilities.
5. **Commit or ask.** `pilot` applies the commit rules. Above 0.8 a safe, reversible step starts mid-sentence. A state change waits for the end of the turn at 0.7. A risky step (send, delete, pay, post) also waits for a soft confirm with a countdown. Below 0.45 Wingsuit shows numbered badges and asks "Which one?". Anything whose label matches a risky word is risky whatever the model says.
6. **Show, then act.** The core sends `overlay.draw`: the ghost cursor glides to the target. When it arrives, `hands` makes the driver call.
7. **Check.** `eyes` re-snapshots the window and looks for the expected change. If the same state-and-action repeats three times, the agent stops and shows the "Stuck" card. Reversible steps can be rolled back.

Dictation is typed exactly as spoken. An utterance is split into command and dictation spans, and a low-confidence span goes to the LLM.

## Agents and leases

Each subtask runs as an agent: its own task, its own cua-driver session, its own window lease and its own ghost cursor (A, B, C…). A lease maps a window to one agent, so two agents never work in the same window; the second one waits.

When the input tap sees you use a leased window, only that agent pauses, and it resumes on Resume or when you say "keep going". An agent never takes focus on its own: if an app refuses background input, it asks for a few seconds of the foreground and waits for a yes. Esc Esc cancels every agent's token.

## cua-driver, embedded

The core spawns `cua-driver serve --embedded` from inside Wingsuit.app's process tree, with `CUA_DRIVER_HOST_BUNDLE_ID=dev.wingsuit.app` and telemetry off, and opens one `mcp --embedded --socket` connection per agent session. macOS then charges the driver's Accessibility and Screen Recording use to **Wingsuit.app**, so there is one set of grants and no second prompt. Plain `cua-driver mcp` would launch a separate CuaDriver.app that asks for its own grants, so Wingsuit never uses it. Details: [`reference/cua-driver-mcp.md`](reference/cua-driver-mcp.md).

## The socket protocol

Each frame is `[u32 big-endian length][u8 kind][payload]`, where the length counts the kind byte and the payload. Kind 1 is a UTF-8 JSON message. Kind 2 is audio: a `u64` big-endian capture time followed by little-endian `i16` samples. A frame is at most 1 MiB, and `PROTOCOL_VERSION` is 1.

- **Shell to core:** audio frames, `transcript.partial` and `transcript.final`, `user.typed`, `hotkey`, `user.activity`, `ui.answer`, `ui.stop`, `ui.resume`, `ui.consent`, `settings.set`.
- **Core to shell:** `bar.state`, `overlay.draw` and `overlay.clear`, `panel.update`, `speak`, `settings.snapshot`, `consent.request`.

The UI state on the Swift side is a pure reducer, `(state, message) → state`, so every bar state is testable without drawing a window.

## One clock

Every timestamp, in both processes, is `CLOCK_UPTIME_RAW` in nanoseconds: `wingsuit_proto::clock::now_ns()` in Rust and `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` in Swift. Each audio frame carries its capture time, so spans from the two processes line up. The span names (`stt.first_partial`, `turn.end`, `decide.request`, `driver.action`, `stop_all.done` and the rest) are fixed in the spec, and the reports derive their metrics from them: reply gap, first partial word, end-of-turn latency, early cut-in rate, decision latency, click latency and Esc Esc to all stopped.

## Privacy in the code

- **Local-only** (`privacy.local_only`, on by default): the LLM and decide clients, and the HTTP layer under them, allow loopback hosts only, and the core refuses a non-loopback endpoint at start. The Anthropic client exists only when you have consented and credentials resolve. A test checks that no other request is made.
- **Blackout and leases:** `eyes` is the one place that captures. It refuses blackout apps, and by default it captures only windows an agent holds a lease on.
- **Traces:** timings and short text in a local SQLite file. No audio, no screenshots.

## Where things live

| What | Path |
|---|---|
| Socket | `~/Library/Application Support/Wingsuit/core.sock` |
| Config | `~/Library/Application Support/Wingsuit/config.toml` |
| Traces | `~/Library/Application Support/Wingsuit/traces.db` |
| Skills | `~/Library/Application Support/Wingsuit/skills.db` |
| Speech models | `~/Library/Caches/Wingsuit/models/` |
| Live-test files | `~/WingsuitTests/` |

## Models and sidecars

`wingsuit models up|down|status|fetch` starts and checks the sidecars: Kev through `models/kev.sh` (native, MLX, started with `uv`), Laya through `docker compose -f models/compose.yaml` (opt-in; under Docker on Apple silicon it runs emulated and is slower than the 500 ms budget, so it must earn its place on `make eval`), and the speech models through `scripts/fetch-models.sh`. Ollama runs separately and is only checked. `wingsuit doctor` verifies the whole stack and prints a fix for each failure.
