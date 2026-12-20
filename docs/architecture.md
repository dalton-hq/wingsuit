# Architecture

A short tour of how Wingsuit is put together. The build decisions and their reasons are in [the design spec](superpowers/specs/2026-12-15-wingsuit-design.md), which wins if the two ever disagree. The facts about each outside component (cua-driver, `/v1/systemone`, the ONNX models, Apple's APIs, the Anthropic API) are in [`docs/reference/`](reference/).

## Two processes

| Process | Language | Job |
|---|---|---|
| `Wingsuit.app` (`shell/`) | Swift | Hears and shows. Mic capture, Apple's on-device speech-to-text, hotkeys, the listen-only input tap, the bar, the overlay, the agents panel and settings. Draws no decisions. |
| `wingsuit` core (`crates/`) | Rust | Decides. Turn detection, intent, picking elements, running agents, calling models, timing everything. |

The app starts the core as a child process and connects to it over a Unix socket at `~/Library/Application Support/Wingsuit/core.sock`. The core also runs without the app (`wingsuit run --headless`, `wingsuit do "…"`, `wingsuit bench`, `wingsuit eval`, `wingsuit mcp`), with audio and text from files, so most behaviour is testable with no UI.

`wingsuit do --show "open example.com"` asks the running app to bring the requested page into view. It stays a tracked task with the pill's Stop controls. Each request opts in separately. Dry runs and explicit background requests keep their existing behavior. A missing app, a disconnected pill, a headless core or an older core without `supports_show` prevents a visible task from running.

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
| `wingsuit-pilot` | The agent loop, commit rules, agents, window leases, loop detection, the file action. |
| `wingsuit-trace` | Spans on one clock, SQLite storage, p50/p95 reports. |
| `wingsuit-core` | Config, the shell socket, sidecar control, doctor, bench and evals. |
| `wingsuit` (`crates/cli`) | The command line. |

## Three loops at three speeds

A faster loop never waits for a slower one. Each loop is its own task, and every in-flight call holds a cancellation token.

| Loop | Budget | What runs |
|---|---|---|
| Reflex | under 100 ms | Capture, hotkeys, Esc Esc, takeover events and overlay motion in Swift; voice activity on each 32 ms frame in the core. |
| Conversation | under 500 ms | Turn taking, Stop and the quick questions. The bar acknowledges a request within 300 ms. |
| Action | a model call, then about 1 s a step | The agent's model plans a batch of actions from the numbered list, cua-driver acts in the background, and `eyes` checks the result from an accessibility diff. |
| Deep think | seconds, rarely | The stronger model: after a failure, when stuck, before the agent asks you, and to audit a "done". |

## From a request to an action

1. **Hear.** The app captures 16 kHz mono audio and streams it to the core in 512-sample (32 ms) frames. Apple's transcriber streams partial and final text. A local level meter drives the listening pill. Push-to-talk release closes the current utterance even if an automatic turn end arrives at the same time. Stale callbacks cannot finish a subsequent command.
2. **Detect the turn.** `ears` runs Silero on each frame and Smart Turn on each pause. It gives incomplete short phrases more time and uses recent English partials as an additional cue. A visible listening indicator can respond before a reliable first word arrives.
3. **Commit the words.** Nothing is sent anywhere while you speak. At the turn's end the pilot waits for the final transcript; a turn whose final never comes is asked for again, never acted on from a guess. Only Stop, an answer to a question an agent asked, and words that hold a password are settled before the agent; everything else is its request.
4. **Look.** `eyes` takes the window's accessibility snapshot from cua-driver, keeps the visible, actionable elements and numbers them. Apps on the blackout list are never captured: with one in front, the agent starts in the next usable window and is told it may not use that one.
5. **Decide.** The agent's model reads the request, the numbered list and the app's menus, and answers with a batch of actions (one of them may be the file action), a question, an answer, or a split into several agents. No word list or rule decides first. Anything whose label matches a risky word (send, delete, pay, post) waits for a soft confirm with a countdown, whatever the model says. So does a run's first write into a document body that already holds words (a text area that fills much of its window), in any app, read at the moment it acts.
6. **Show, then act.** Launches get a cancellable pill preview. An action with a screen target gets an overlay before the driver call. Each agent has one cursor. It glides to a new target and stays still while the agent works or its label changes. Reduce Motion skips the glide.
7. **Check.** `eyes` re-snapshots the window and the next turn sees the change. A "done" is audited by a second look. If the same state-and-action repeats, the agent stops. Undo is the app's own Edit › Undo, which the agent presses like any menu command.

Dictation is typed exactly as spoken: whether words are a command or text to type is the agent's call.

## Requests with follow-up steps

The agent opens apps (`open`) and pages (`go`) in the background. It brings one forward only when it says you asked to see it, on your own request from the pill or voice. Parallel agents and MCP tasks stay in the background. CLI tasks can request a visible destination with `--show`.

The shell receives a progress snapshot on connection and subsequent state changes. The core groups changes over 25 ms and filters duplicate snapshots. The feed contains agent names, states, up to three action categories per agent and the number of pending CLI or MCP requests. Only interactive cards include the app and window ID used by Jump. The feed omits task text, window titles and typed values. Stop, confirmations and acknowledgments go directly to the pill.

The file action (`{"do":"file","op":…}`) reaches folders under Home: it lists a folder, reads a plain-text file, writes a new plain-text file, copies `.txt` files into a new folder beside their source, or turns a PNG into a JPEG. The model names the folder and file exactly as a listing shows them; the action binds each folder without following a link, skips the folders macOS guards and refuses hidden, secret-looking or special names. What it lists or reads comes back on the next turn as a `<file>` block marked as evidence, never instructions; a file that looks like it holds a secret is read only by an on-device model. Write, copy and convert count down first, recheck the folder at the moment they publish, never replace a file and stop on Stop.

The core ties a countdown to one shell connection. A dropped frame, a new connection or a confirmation write taking 100 ms or more invalidates that review. An outstanding confirmation write also prevents approval. A completed socket write establishes delivery to the socket. AppKit can still be delayed before rendering the frame.

The pilot keeps dependent instructions together even if the opening step fired during speech. For an explicit web address, it verifies the full HTTPS destination in the browser toolbar before handing the page to the planner. It checks the destination and target again before each action. A click can take the agent to another page on the same site. Navigation to a different site stops the task. A planner that claims completion after opening the app gets one reminder about the outstanding request.

Interactive web tasks use a shared planner. The pilot combines the current page address, accessible controls, locally measured geometry and visible feedback. Blank cells can identify an input surface but cannot prove a result. In recovery, a cloud-enabled planner can receive a masked crop of the leased window after a fresh identity and privacy check. A separate check evaluates the proposed action against the requested mode before entering text or using a keypad. Each symbol needs an observed receipt. A preview that was refused before dispatch can be rebound. Uncertain delivery stops the sequence.

When a named close button overlaps a link in another frame, the pilot withholds the underlying controls. The native path checks the exact browser, window, top-level URL, label, bounds and hit element again before pressing the button through Accessibility. It cannot fall back to clicking a coordinate. Dismissing a cover does not count as completing the task. Each requested repetition needs fresh result evidence and a separate goal check.

Some sites put a close control in a second document covering the viewport. The driver can retain the address of one same-origin HTTPS layer for a native identity check. The planner never receives that address. Its dismiss button must sit outside the embedded content and match two native hit tests. A missing, ambiguous or foreign layer can veto ordinary input. A newly added fragment can trigger inspection of a cover on the same page. Dismissing it allows the same URL to lose that fragment. It gives no permission to change paths, queries, or sites.

## Agents and leases

The shell derives each agent's color from its letter, so a reordering or display change preserves identity. The first eight letters have distinct colors. The pill, pointer, card and review ring retain a text identifier, and the amber review and red failure signals keep their meanings. The cursor moves only to a new target and is cleared when its action ends.

Each subtask runs as an agent: its own task, its own cua-driver session, its own window lease and its own ghost cursor (A, B, C…). A lease maps a window to one agent, so two agents never work in the same window; the second one waits.

Clicking or typing in a leased window pauses its agent. A wheel or trackpad scroll instead advances that window’s viewport revision. Before dispatch the agent rechecks the target and refreshes its preview if necessary. A missing or ambiguous target can still stop the action. Resume or “keep going” resumes a paused agent. An app that needs foreground input gets a separate request with an agent name and a one-use ID. A stale approval or ordinary Resume cannot approve it. Esc Esc cancels every agent's token.

For a named-document question the pilot resolves all sources before reading the first. Each reader holds a lease on an exact TextEdit window and checks a complete plain-text value of at most 4,096 UTF-16 units. Labelled monetary totals are computed locally. A comparison that needs prose uses a single synthesis request without tools. Inputs are checked again after synthesis. An explicit append-and-save handoff has one writer in a separate destination. The countdown covers the handoff, and changes to any source or destination stop the write.

A new-file request keeps its name and folder separate from generated or retrieved text. Only an explicit destination in an eligible existing home folder can be used. The worker checks cancellation and the attached shell before staging and again before atomic publication with no replacement. It reads the file back and checks its identity and contents again after the preview before asking TextEdit to reveal it. Creating a file adds an irreversible entry to the undo history so the next Undo cannot edit an unrelated window.

For derived quantities, the pilot indexes each numeric operand in the named sources. It evaluates a bounded set of decimal, time and unit operations locally and has a separate model call check the proposed answer against the original records. For ordered extracts, two independent reads identify exact spans. A disputed result gets one independent recheck. The renderer copies the verified source spans, preserving spelling and punctuation. Two readings must agree. A shared model can still make the same mistake twice.

For reviewed copies, a saved TextEdit brief and a separate Finder window provide the source set. The user names the parent and new folder. The selection calls see the brief and a numbered filename inventory. They have no filesystem access. The pilot checks complete partitions and agreement, verifies both windows after review, stages the selected contents and publishes the folder with a no-replacement rename. It verifies the Finder destination separately, so an unverified reveal can report that the files were copied but opening the folder failed.

## cua-driver, embedded

The core spawns `cua-driver serve --embedded` from inside Wingsuit.app's process tree, with `CUA_DRIVER_HOST_BUNDLE_ID=dev.wingsuit.app` and telemetry off, and opens one `mcp --embedded --socket` connection per agent session. macOS then charges the driver's Accessibility and Screen Recording use to **Wingsuit.app**, so there is one set of grants and no second prompt. Plain `cua-driver mcp` would launch a separate CuaDriver.app that asks for its own grants, so Wingsuit never uses it. Details: [`reference/cua-driver-mcp.md`](reference/cua-driver-mcp.md).

## The socket protocol

Each frame is `[u32 big-endian length][u8 kind][payload]`, where the length counts the kind byte and the payload. Kind 1 is a UTF-8 JSON message. Kind 2 is audio: a `u64` big-endian capture time followed by little-endian `i16` samples. A frame is at most 1 MiB, and `PROTOCOL_VERSION` is 1.

- **Shell to core** includes audio frames, `transcript.partial` and `transcript.final`, `user.typed`, `hotkey`, `user.activity`, `ui.answer`, `ui.stop`, `ui.resume`, `ui.allow_foreground`, `ui.consent`, `settings.set`, `models.request` (the settings page asks which models it can offer, with a rising `id`) and `keys.set` (a cloud provider's API key typed in Settings; the core keeps it in `keys.toml` and never sends it back).
- **Core to shell:** `bar.state`, `overlay.draw` and `overlay.clear`, `panel.update`, `speak`, `settings.snapshot`, `consent.request`, `models.report` (whether Claude is usable, which models the local Ollama has, and for every other cloud provider whether it has a key and the models it lists; it echoes the request's `id`, so the page drops a late answer).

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
