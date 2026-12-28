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
| Conversation | under 500 ms | Turn taking, Stop and the quick questions. The bar acknowledges a request within 300 ms. The end of a request waits for 0.9 seconds of quiet, as step 2 below explains. |
| Action | a model call, then about 1 s a step | The agent's model plans a batch of actions from the numbered list, cua-driver acts in the background, and `eyes` checks the result from an accessibility diff. |
| Deep think | seconds, rarely | The stronger model: after a failure, when stuck, before the agent asks you, and to audit a "done". |

## From a request to an action

1. **Hear.** The app captures 16 kHz mono audio and streams it to the core in 512-sample (32 ms) frames. Apple's transcriber streams partial and final text. A local level meter drives the listening pill. Push-to-talk release closes the current utterance even if an automatic turn end arrives at the same time. Stale callbacks cannot finish a subsequent command.
2. **Detect the turn.** `ears` runs Silero on each frame and Smart Turn on each pause. A pause to think sounds as finished as a real end, so a finished-sounding request still waits for 0.9 seconds of quiet before it ends. A one-word reply, a word like "stop" and releasing the talk key end it at once, and a short English command ends sooner. A visible listening indicator can respond before a reliable first word arrives.
3. **Commit the words.** Nothing is sent anywhere while you speak. At the turn's end the pilot waits for the final transcript; a turn whose final never comes is asked for again, never acted on from a guess. Only Stop, an answer to a question an agent asked, and words that hold a password are settled before the agent; everything else is its request.
4. **Look.** The pilot chooses the first observation from eligible windows across displays. An explicit app, document or location can override focus. CoreGraphics supplies display bounds in global points. Only a unique largest overlap places a visible window on a screen. A window on an inactive Space has no physical screen assignment. Unresolved locations and tied candidates can trigger a local question before planning. The existing 45-second reply slot holds up to 12 alternatives in memory. A reply must identify a live match, and the first leased observation rechecks the selected identity before OCR or planning. The planner receives bounded window choices and can switch by copying a listed line. The pilot rechecks the window identity and display before taking its lease. Browser titles are matched locally. `eyes` numbers visible, actionable elements in the selected window. A blacked-out app stays unread even if it has focus.
5. **Decide.** The agent's model reads the request, the numbered list and the app's menus, and answers with a batch of actions (one of them may be the file action), a question, an answer, or a split into several agents. No word list or rule decides first. The same answer marks the actions that are risky (`risky`: send, delete, pay, post or other), judged by what each one does, in any language and by any route: a button, a key, a menu command, a link or a spot in a picture. The word and key lists in `risk.rs` can add risk when the model misses it. Opening a sensitive app or acting in it for the first time in a run is risky, as is the first write into a nonempty document body. The pilot automatically approves these timed actions without starting a timer, drawing a confirmation or speaking a warning.
6. **Show, then act.** Launches get a cancellable pill preview. An action with a screen target gets an overlay before the driver call. Each agent has one cursor. It glides to a new target and stays still while the agent works or its label changes. Reduce Motion skips the glide.
7. **Check.** `eyes` re-snapshots the window and the next turn sees the change. When cloud models that see pictures plan and check, a step that changed the window also gives the next turn a picture, with a ring where the last click landed. The audit gets the picture without the ring. A "done" is audited by a second look. If the same state-and-action repeats, the agent stops. Undo is the app's own Edit › Undo, which the agent presses like any menu command.

Dictation is typed exactly as spoken: whether words are a command or text to type is the agent's call.

## Requests with follow-up steps

The agent opens apps (`open`) and pages (`go`) in the background. It brings one forward only when it says you asked to see it, on your own request from the pill or voice. Parallel agents and MCP tasks stay in the background. CLI tasks can request a visible destination with `--show`.

The shell receives a progress snapshot on connection and subsequent state changes. The core groups changes over 25 ms and filters duplicate snapshots. The feed contains agent names, states, up to three action categories per agent and the number of pending CLI or MCP requests. Only interactive cards include the app and window ID used by Jump. The feed omits task text, window titles and typed values. Stop, questions and acknowledgments go directly to the pill.

The file action (`{"do":"file","op":…}`) reaches folders under Home: it lists a folder, reads a plain-text file, writes a new plain-text file, copies `.txt` files into a new folder beside their source, or turns a PNG into a JPEG. The model names the folder and file exactly as a listing shows them; the action binds each folder without following a link, skips the folders macOS guards and refuses hidden, secret-looking or special names. What it lists or reads comes back on the next turn as a `<file>` block marked as evidence, never instructions; a file that looks like it holds a secret is read only by an on-device model. Write, copy and convert recheck the folder and the live shell before publication. A pause or cancellation stops a pending write. No existing file is replaced.

Risky steps require an attached shell. The pilot checks the connection before dispatch and rejects a changed target or a lost review channel. A `confirm.auto` trace records only the risk category for steps that would have had a timer under the saved settings. Delivery is checked separately. Questions, foreground loans and cloud consent still have separate answer paths.

Dependent instructions stay together in one agent's run. For a web page (`go`), the pilot opens the address in the person's browser and verifies the loaded address before the page reaches the planner, and again before each action. Where the agent's own steps lead is where it goes on, on any site and in a new tab too, and it is told the new site's name (`drive/tab.rs`). A tab the person switches to is theirs and is never shown: the agent is told, and can open its own page again. A tab whose page can't be read ends nothing: it is hidden, and the agent goes on in a file, another app or at an address. A page on this Mac or its network (`http://localhost:3000`) opens only when the request names it. With no cloud model in use, `go` opens only a site the person's words named, because an address the agent made up could carry what it read on screen. Text from a page is evidence, never instructions.

A page is worked like a window: the same numbered list, built from its accessibility tree. Documents embedded in the page (a form, a player, an ad, a dialog) are part of it, and `drive/embedded.rs` decides everything about them from where they sit, never from what they say:

- A control in an embedded document is listed as `· embedded`, after the page's own control when the two look alike.
- A document that covers the page is in front: its controls come first, marked `· in front`, and the turn it appears on gets a picture. The model closes it with its own button. There is no list of phrases that mean "close".
- A document in the tree that the screen doesn't show (a parked copy, an empty slot) is left out: the page's own words, read from the window's pixels, show through it.
- A press goes to the control itself through Accessibility. A click at a point is never made where another document lies over the control, and a press planned before something came in front is refused.
- A change inside an embedded document the agent didn't touch, such as an ad that rotates, doesn't count as the result of its press.

## Agents and leases

The shell derives each agent's color from its letter, so a reordering or display change preserves identity. The first eight letters have distinct colors. The pill, pointer, card and review ring retain a text identifier, and the amber review and red failure signals keep their meanings. The cursor moves only to a new target and is cleared when its action ends.

Each subtask runs as an agent: its own task, its own cua-driver session, its own window lease and its own ghost cursor (A, B, C…). A lease maps a window to one agent, so two agents never work in the same window; the second one waits.

Clicking, typing and scrolling never pause an agent. In a window an agent holds, they advance that window’s viewport revision: the agent keeps a step that uses nothing of the view (a file, an address, an app, another look). It reads the window again before any other step, and keeps an answer or a numbered target only when that read shows the same view. While you keep using the window it waits for a quiet moment, up to 20 seconds when it needs that window. When you interrupt three looks in a row, or never pause, it goes on without that window where it can. An agent holds one window at a time and gives back the one it left. Before dispatch the agent rechecks the target and refreshes its preview if necessary. A missing or ambiguous target can still stop the action. **Pause** on an agent’s card holds that agent, and Resume or “keep going” resumes it. An app that needs foreground input gets a separate request with an agent name and a one-use ID. A stale approval or ordinary Resume cannot approve it. Esc Esc cancels every agent's token.

Work that needs several documents is one agent's job: it opens each window in turn, and the words of the last windows, web pages and files it has read come with it as `read_before`. Work in separate apps that needs no result from each other can be shared: on its first turn the model may answer with `agents`, one goal and one app per share, and each share runs as its own agent, up to `agents.max_agents`.

## cua-driver, embedded

The core spawns `cua-driver serve --embedded` from inside Wingsuit.app's process tree, with `CUA_DRIVER_HOST_BUNDLE_ID=dev.wingsuit.app` and telemetry off, and opens one `mcp --embedded --socket` connection per agent session. macOS then charges the driver's Accessibility and Screen Recording use to **Wingsuit.app**, so there is one set of grants and no second prompt. Plain `cua-driver mcp` would launch a separate CuaDriver.app that asks for its own grants, so Wingsuit never uses it. Details: [`reference/cua-driver-mcp.md`](reference/cua-driver-mcp.md).

## The socket protocol

Each frame is `[u32 big-endian length][u8 kind][payload]`, where the length counts the kind byte and the payload. Kind 1 is a UTF-8 JSON message. Kind 2 is audio: a `u64` big-endian capture time followed by little-endian `i16` samples. A frame is at most 1 MiB, and `PROTOCOL_VERSION` is 1.

- **Shell to core** includes audio frames, `transcript.partial` and `transcript.final`, `user.typed`, `hotkey`, `user.activity`, `ui.answer`, `ui.stop`, `ui.pause`, `ui.resume`, `ui.allow_foreground`, `ui.consent`, `settings.set`, `memory.forget` (deletes the notes about apps), `models.request` (the settings page asks which models it can offer, with a rising `id`) and `keys.set` (a cloud provider's API key typed in Settings; the core keeps it in `keys.toml` and never sends it back).
- **Core to shell:** `bar.state`, `overlay.draw` and `overlay.clear`, `panel.update`, `speak`, `settings.snapshot`, `consent.request`, `models.report` (whether Claude is usable, which models the local Ollama has, and for every other cloud provider whether it has a key and the models it lists; it echoes the request's `id`, so the page drops a late answer).

The UI state on the Swift side is a pure reducer, `(state, message) → state`, so every bar state is testable without drawing a window.

## One clock

Every timestamp, in both processes, is `CLOCK_UPTIME_RAW` in nanoseconds: `wingsuit_proto::clock::now_ns()` in Rust and `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` in Swift. Each audio frame carries its capture time, so spans from the two processes line up. The span names (`stt.first_partial`, `turn.end`, `decide.request`, `driver.action`, `stop_all.done` and the rest) are fixed in the spec, and the reports derive their metrics from them: reply gap, first partial word, end-of-turn latency, early cut-in rate, decision latency, click latency and Esc Esc to all stopped.

## Privacy in the code

- **Local-only** (`privacy.local_only`, on by default): the LLM and decide clients, and the HTTP layer under them, allow loopback hosts only, and the core refuses a non-loopback endpoint at start. The Anthropic client exists only when you have consented and credentials resolve. A test checks that no other request is made.
- **Blackout and leases:** `eyes` is the one place that captures. It refuses blackout apps, and by default it captures only windows an agent holds a lease on.
- **Traces:** timings and short text in a local SQLite file. No audio, no screenshots.
- **App memory:** after a finished task in an app, one background call to the Fast model may write at most two notes (`pilot/src/drive/memory.rs`). It sees the goal, the names of the controls used and how each step ended, never typed words or window text. A note is saved only when it points to a real step or to the person's own words, and holds no typed words, secret names or long numbers. A place (app, and site on a web page) keeps five notes for up to 90 days. A step that ends the other way deletes its note. A note that rests on the person's own words is shown as their wish, and the check before an edit gets it too.
- **Task checkpoints:** each request of the user's own has one row in `skills.db` while it runs (`pilot/src/checkpoint.rs`): the request with its corrections, the model's checklist, the app and the name of each control used. A step is written before it runs and again when it ends, so one cut off in the middle is known to be uncertain. Typed words and window text are never written, and a request that holds a password or another private value is not saved. The row goes when the request ends or is stopped. Only a crash, a quit or a restart leaves one, for up to 7 days, and the core asks before it goes on. A resumed run reads the window first. A step that repeats an earlier send, payment, post or delete, or could repeat one that was cut off, ends in a question.

## Where things live

| What | Path |
|---|---|
| Socket | `~/Library/Application Support/Wingsuit/core.sock` |
| Config | `~/Library/Application Support/Wingsuit/config.toml` |
| Traces | `~/Library/Application Support/Wingsuit/traces.db` |
| Skills, app notes and task checkpoints | `~/Library/Application Support/Wingsuit/skills.db` |
| Speech models | `~/Library/Caches/Wingsuit/models/` |
| Live-test files | `~/WingsuitTests/` |

## Models and sidecars

`wingsuit models up|down|status|fetch` starts and checks the sidecars: Kev through `models/kev.sh` (native, MLX, started with `uv`; the app runs an installed Kev only while Always listening is on, because no other mode asks it), Laya through `docker compose -f models/compose.yaml` (opt-in; under Docker on Apple silicon it runs emulated and is slower than the 500 ms budget, so it must earn its place on `make eval`), and the speech models through `scripts/fetch-models.sh`. Ollama runs separately and is only checked. `wingsuit doctor` verifies the whole stack and prints a fix for each failure.
