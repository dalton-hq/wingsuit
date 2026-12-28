# Wingsuit: design (build decisions)

Date: 2026-12-15 · Status: draft for approval

This document turns the research plan into build decisions. It does not repeat the plan. Read these first:

- `docs/research/2026-12-15-wingsuit-research-and-build-plan.md`: the source plan (the why, targets, loops, pipeline, commit rules, UX rules, milestones M0–M6).
- `docs/design/wingsuit-overlay-designs.pdf`: the visual spec (hero moment, bar states, overlay kit, agents panel, settings).

Where this document and the plan disagree, this document wins, and the reason is stated.

## 1. Intent

Wingsuit is an open-source (MIT) macOS pilot you talk to or type to. It hears you while you are still talking, turns the screen into a short numbered list, picks actions with small decision models in tens of milliseconds, and runs several agents in the background, each on its own ghost cursor, while you keep your own mouse. The north star, in order: **extremely fast, works extremely well, talks like a person**. The wedge against Skydive: parallel agents, your cursor stays yours, any model, private by default, no caps, open source.

"Start to finish" means all seven milestones (M0–M6) exist as working, tested software on this Mac. Every milestone exit number has a one-command measurement. Numbers that need real people, real recordings or paid benchmark runs are labelled as such (section 12).

## 2. Goals, non-goals, anti-goals

**Goals (this build)**
- M0–M6 from the plan, on macOS 26, Apple Silicon.
- The UI exactly as the overlay designs PDF shows: the bar with eight states, the overlay kit (eight marks), the agents panel, the settings window.
- Every stage timed on one shared clock, with p50/p95 reports from day one.
- Swappable models per role through config: speech-to-text, end of turn, quick questions, picker endpoint, LLM.
- Local-only mode that provably makes no cloud calls.

**Non-goals (later, not this build)**
- Windows and Linux.
- Full-desktop continuous video, to the cloud or anywhere.
- Training our own models. We only collect opt-in logs that could tune Laya and Kev later.
- Scheduled and background jobs, and VM isolation through Lume. Both are in the plan's "Beat" list but not in M0–M6.
- Speech-native full-duplex models. Streaming speech-to-text is the front door.
- Pinch-to-zoom, mobile.
- Publishing the repo or a release publicly without the user's explicit go-ahead.

**Anti-goals (it fails even if it technically works)**
- An agent steals focus, raises a window, or moves the user's real cursor without asking. Zero stolen focus is a hard rule.
- A risky action (send, delete, pay, post) lands without a visible countdown the user could stop.
- Screen content from a "Never look at" app leaves its process, or anything leaves the Mac in local-only mode.
- A silent wrong guess where the picker was below the ask threshold (0.45 by default).
- Overlays that eat clicks or cover what the user is working on.
- Latency that regresses without a number going red.
- Any GPL or AGPL dependency, including cua's perception add-on.

## 3. Constraints found on this Mac

| Fact | Consequence |
|---|---|
| macOS 26.5, Apple Silicon, **16 GB RAM** | Memory budget matters (section 10). Kev-4B (32 GB per its README) and Voxtral Realtime (~9 GB) are opt-in, not defaults. |
| Command Line Tools only, no Xcode. CLT has a stale 2023 `usr/include/swift/module.modulemap` that breaks `import Foundation`. SwiftPM's manifest link also fails. | Swift builds with plain `swiftc` plus a VFS overlay that hides the stale file (verified: AppKit, ApplicationServices and Speech compile and run). No SwiftPM, no XCTest. Swift tests are a small `swiftc`-built test executable. The Makefile applies the overlay only when the stale file exists, so a fixed toolchain also works. |
| No Rust toolchain installed | Install rustup per-user (no sudo). Pin the version in `rust-toolchain.toml`. |
| No `ANTHROPIC_API_KEY`, no `ant` CLI | Cloud LLM roles need `ant auth login` or `ANTHROPIC_API_KEY` from the user. Until then, private mode (Ollama) is the working default. |
| Ollama has qwen3.5:9b, Holo-3.1-9B and Fara1.5-9B (all vision-capable, ~6.3–6.6 GB each at Q4) | Local LLM for private mode and the pixel grounding fallback. One at a time. |
| Docker Desktop present, but Docker on macOS has no GPU | Laya (CPU-friendly) can run in `docker compose`. Kev runs natively on MLX. |
| cua-driver: MIT, macOS 14+. Its Rust SDK crate is `publish = false`. Its stable public boundary is `cua-driver mcp` (stdio MCP). | Rust core drives cua-driver through `cua-driver mcp` over stdio, behind our own `Driver` trait. |
| The terminal already has Accessibility trust. `SpeechTranscriber.isAvailable` is true. | Apple's on-device streaming speech-to-text is available on this machine. |

User instructions that bind the build: TDD, tests for every feature, `docker compose` (never `docker-compose`).

## 4. Approaches considered

| Approach | Trade-off | Status |
|---|---|---|
| Python core plus a thin Swift app | One runtime with Kev, fastest to build. Bigger install, slower start. | Proposed first, **rejected by the user** in favour of Rust. |
| **Rust core plus a thin Swift app** | Fast, small, one core binary, strong concurrency for parallel agents. The heavy model code (ONNX Runtime, MLX in Kev) is native under any choice. Costs: slower to build than Python, no official Anthropic Rust SDK (we call the HTTP API directly), and Kev's server stays a Python sidecar. | **Chosen.** |
| All-Rust, UI through `objc2` AppKit bindings | One language. Loses Apple's `SpeechTranscriber` (Swift-only API), and SwiftUI motion for the bar becomes several times more code. | Rejected. |
| TypeScript core | Good MCP and LLM tooling, official cua-driver TS package. Smart Turn's audio features would need porting anyway, and Kev still needs Python. | Not chosen. |

The Swift app is needed because the bar, overlay and panel must be native non-activating, click-through windows above every app. The mic permission, global hotkeys, the input event tap, Apple's transcriber, Vision text recognition and speech synthesis are only reachable from native code. It stays thin: it hears and shows, and the Rust core decides.

## 5. Architecture

```
┌──────────────────────── Wingsuit.app (Swift, menu bar app) ────────────────────────┐
│ Mic (AVAudioEngine → 16 kHz mono) ──┬─► PCM frames ─────────────────────────────┐ │
│                                     └─► SpeechTranscriber ─► partial/final text ─┤ │
│ Bar · overlay kit · agents panel · settings (SwiftUI in non-activating NSPanels)│ │
│ Hotkeys (⌥Space hold/tap, Esc Esc) · listen-only event tap (takeover)           │ │
│ Vision text recognition (on request) · AVSpeechSynthesizer (short confirms)     │ │
└──────────────▲──────────────────────────────────────────────────────────────────┼─┘
   render/state│ events                         audio, text, input, UI answers    │
               │      Unix socket, framed: JSON control + binary PCM              │
┌──────────────┴────────────────────── wingsuit core (Rust, tokio) ───────────────▼─┐
│ ears   Silero VAD + Smart Turn v3 (ONNX Runtime), turn state machine, barge-in    │
│ pilot  intent on every word, span labels, commit rules, confirms, agents, leases  │
│ eyes   candidate list from one window's AX snapshot, diffs, vision fallback        │
│ decide /v1/systemone client, question bundles, routing, stale-request cancel      │
│ llm    Anthropic Messages API (HTTP) and Ollama                                    │
│ hands  Driver trait → cua-driver MCP over stdio, one session per agent             │
│ trace  spans on one monotonic clock → SQLite → p50/p95, dashboard                  │
└────┬──────────────┬──────────────────┬───────────────────┬────────────────────────┘
     │ stdio MCP    │ HTTP             │ HTTP              │ HTTPS / HTTP
 cua-driver     Kev (MLX, native,   Laya (Verdict,      Anthropic API, Ollama :11434
                started with uv)    docker compose)
```

**Processes.** The user launches `Wingsuit.app` (menu bar app, no Dock icon). It starts the bundled `wingsuit` core binary as a child process and connects over a Unix socket in `~/Library/Application Support/Wingsuit/`. The core also runs headless (`wingsuit run --headless`, `wingsuit do "…"`, `wingsuit bench`, `wingsuit eval`, `wingsuit mcp`) with audio and text from files, so most behaviour is testable without the UI. Sidecars (cua-driver, Kev, Laya, Ollama) are started or health-checked by `wingsuit models up` and `wingsuit doctor`.

**One clock.** Both processes stamp events with `CLOCK_UPTIME_RAW` nanoseconds (the same clock as `mach_absolute_time`). Every audio frame carries its capture time, so spans line up across processes.

**Socket framing.** Each frame is a u32 big-endian length, a u8 kind and a payload. Kind 1 is a UTF-8 JSON message. Kind 2 is audio: a u64 capture timestamp followed by PCM16 mono 16 kHz samples. The message types live in one Rust crate (`serde`) and are mirrored in Swift (`Codable`). Shared JSON fixtures in `proto/fixtures/` are round-tripped by tests on both sides so the two cannot drift.

**Message families**
- Shell → core: audio frames; `transcript.partial` and `transcript.final` (text, word timings if available); `user.typed` (quiet mode); `hotkey` (ptt down/up, toggle, esc-esc); `user.activity` (pid, window id, kind) from the event tap; `ui.answer` (agent, choice); `ui.stop` (one agent or all); `ui.resume`; `settings.changed`; `ocr.result`.
- Core → shell: `bar.state`; `overlay.draw` and `overlay.clear` (ghost cursor, circle, arrow and note, highlight, numbered steps, badges, confirm, stuck; each with screen rects, label and time to live); `panel.update` (the "You said" text, per-agent steps and questions, and whether typed text now changes the running task); `speak` (short confirm); `ocr.request`.

UI state on the Swift side is a pure reducer, `(state, message) → state`, so all bar states are testable without drawing.

## 6. The loops in this architecture

| Loop | Budget | Where it runs here |
|---|---|---|
| Reflex | < 100 ms | Swift: capture, hotkeys, Esc Esc, takeover events, overlay motion. Rust `ears`: Silero VAD per 32 ms frame, Smart Turn on pauses, barge-in. |
| Conversation | < 500 ms | Rust `pilot` with Laya's quick questions on every new word; the bar shows "Finding Q4 totals" or a spoken/onscreen ack within 300 ms. |
| Action | ~1 s a step | Kev picks from the numbered list, cua-driver acts in the background, `eyes` verifies with an AX diff. |
| Deep think | seconds, rare | Claude, only when the picker is unsure, text must be composed, or recovery is needed. |

A slower loop never blocks a faster one. Each runs as its own tokio task and communicates by channels. Every in-flight call holds a cancellation token.

## 7. Components

### 7.1 Ears (M1)
- **VAD:** Silero VAD (ONNX, MIT) through the `ort` crate, 512-sample frames at 16 kHz.
- **End of turn:** Smart Turn v3 (ONNX, BSD-2) on the last up to 8 s of audio at each pause, with Whisper-style log-mel features computed in Rust. A golden test compares our features and model output with the Python reference on fixture audio.
- **Turn state machine:** idle → speech → pause → (continue | end of turn). Barge-in: speech during an agent action or a spoken confirm cancels at the next safe point.
- **Speech-to-text** sits behind an `Stt` trait. Defaults are chosen by RAM, and the user can override them in settings:
  - **Apple `SpeechTranscriber`** (the default on every Mac). It runs in the Swift app and streams volatile and final results to the core. No download, no RAM competition with Kev.
  - **Voxtral Realtime** through `voxtral.c` (Metal) as a streaming subprocess. Opt-in on every Mac and never a default, whatever the RAM: it is a 9 GB download and holds 1.5–2.5 GB of memory while it is selected. Lower priority inside M1. It must not block the M1 exit. Verify the `voxtral.c` license before shipping it.
  - **File transcript** for tests and replay.
- If Apple's transcriber misses the 300 ms first-word target, the M1 report says so. The next candidate is a Rust streaming model (for example sherpa-onnx with a streaming Zipformer or Parakeet), added behind the same trait.

### 7.2 Eyes: screen to a short list (M2)
- Only the target window, never the whole desktop. Get its Accessibility state from cua-driver (role, label, value, frame, element token).
- Keep visible, enabled, actionable elements. Score each one on overlap with the live transcript (exact, prefix, fuzzy), a role prior for the likely action, and focus or proximity. Take the top 20 for Laya questions and up to 100 for Kev. Number them 1…N. The same numbers become the on-screen badges when Wingsuit asks.
- Render each candidate as one compact line (for example `7. button "Send" · toolbar`), and keep the whole list within each model's context budget (Laya: 512 tokens total).
- Cache one snapshot per window. Refresh after each action, or on change events if cua-driver exposes them.
- **Vision fallback** when Accessibility is empty or useless (canvas apps, games, some web content):
  1. Capture the window through cua-driver.
  2. Apple Vision text recognition in the Swift app turns it into numbered text boxes, and we ask the same questions.
  3. For "where do I click X" with no text match, Holo-3.1-9B (or Fara1.5-9B) through Ollama returns a point. It loads on demand and unloads after use.
  4. Claude with the screenshot, in cloud mode only.

  Image-capable decision models (Elephant-1, Karpo) are config options, not defaults.
- **Blackout:** apps in "Never look at" are never captured, snapshotted or sent anywhere, enforced in one place in `eyes` and covered by tests. "Capture only leased windows" is on by default.

### 7.3 Decide: the `/v1/systemone` client (M2)
- One client for the Kev, Jev and Verdict servers. Request: `state` (transcript plus the numbered list), `model`, and `questions` of type `noul` (yes/no), `choice` (options with criteria) and `score`. Responses carry calibrated probabilities. Use Kev's README example as the contract and test against a recorded fixture.
- **Routing (configurable).**
  - Quick questions: for me? still talking? risky? what kind of speech? which window?
  - Element and action picks go to Kev.
  - Hosted Jev or Karpo is an optional cloud picker.
- **Laya is earned, not assumed** (builder's call, after review). The plan warns that base Laya checkpoints are near chance until fine-tuned, and fine-tuning is out of scope. So quick questions go to whichever of Laya (through Verdict) or Kev scores better on `evals/quick/`. If Laya wins, Laya serves them on CPU. If not, Kev answers them in the same request as the picks, and the Laya container is optional.
- **Risk has a rule floor that no model can lower.** An element whose label or role matches a send, delete, pay, post or purchase vocabulary (Send, Delete, Move to Trash, Pay, Buy, Post, Submit order, …, plus their key equivalents such as ⌘⌫ in Mail) is always treated as risky. The model's risk score can only raise risk.
- **Default endpoints.**
  - Picker: `http://localhost:8080/v1/systemone` (Kev, as in the settings mockup).
  - Quick questions: `http://localhost:8081/v1/systemone` (Laya through Verdict).
- **On every new partial transcript**, send the bundle and abort any in-flight bundle (latest wins). Record the model, question count and latency as spans.
- **Kev size by RAM:** 0.8B below 32 GB, 4B at 32 GB and above. This answers the plan's open question for this machine; M2's report gives measured latency per size.

### 7.4 Pilot: from words to committed actions (M2, M4, M5)
- **Commit rules** exactly as the plan's "When to act" table:
  - safe and reversible: mid-sentence at 0.8 or higher
  - dictation: word by word
  - state change: end of turn at 0.7 or higher
  - risky: end of turn plus a soft confirm
  - below 0.45: badges and "Which one?"

  All thresholds live in config. The ask threshold and the countdown (2, 3 or 5 s) are in the settings UI.
- **Command vs dictation spans.** Segment the utterance into candidate spans (connectives, punctuation, quote verbs such as "that", "saying"). Label each span with the decision model (command, dictation, edit of dictation, question, chatter). Dictation spans are typed exactly as spoken. Edits ("make that a colon") change the text already typed. Low confidence goes to the LLM. This has its own test set (`evals/spans/`) from day one.
- **Text sources:** your words (dictation, typed verbatim and labelled "Typed from your words, not rewritten"), composed text (LLM, streamed into the field), and fixed text (from the element list).
- **Soft confirm:** the target is circled, and a countdown toast sits next to it ("Sending in 3 s · Say stop to cancel · Stop"), plus an optional short spoken line. "Stop", Esc Esc, the Stop button, or touching that window cancels it.
- **Agents (M5).** The pilot holds the conversation and the bar. It splits a request into subtasks (rules for an obvious "…, then …" split, the LLM for anything else) and runs each subtask as an agent: a tokio task with its own cua-driver session (named "A", "B", …), its own window lease, and its own action loop.
- **Window leases.** A lease table maps (pid, window) to an agent. When the event tap reports user input in a leased window, only that agent pauses: the bar shows "Agent A paused in Mail · Resume", and it resumes on Resume or when you say "keep going". Two agents never hold the same window; the second one queues.
- **Corrections mid-task.** Words said over the user's one running task loop (after a barge-in), or typed while it runs, join its goal as "They added: …". The loop drops the plan it was making and plans again from the goal as it now reads, and its done check reads the corrected goal. It never ends as done with words unread: words that come in while it makes its last plan, checks its work, or does the goal with a shortcut make it plan again, told what is already done. A loop held by the user's hand keeps the words until resumed, and its bar still says it is paused. Over two loops at once, or over an agent's task, it is unclear which task they correct, so they run as a request of their own. So do words the loop took but ended before planning with (it failed, or ran out of turns or time), from where they came (typed text is never checked as overheard speech), unless the user stopped it.
- **Borrow, never grab.** If an app refuses background input, the agent asks for a few seconds of foreground on the bar and waits for a yes or a pause in your typing. It never takes focus on its own.
- **Esc Esc and Stop all** cancel every agent's token. The target is under 100 ms from the second key-down to "all stopped", measured as a span.
- **Talking back:** short spoken confirms and acknowledgments only, through `AVSpeechSynthesizer`, with a toggle in Voice settings. Full voice replies stay the plan's open question until M3 user tests.
- **Listening modes:**
  - Hold ⌥Space to talk.
  - Tap ⌥Space to start a hands-free session, which uses addressed-or-not detection ("Is this for Wingsuit?") until 30 s of quiet or another tap.
  - Always on (setting, off by default): the plan's "no push-to-talk" table stake. It uses the same addressed-or-not detection and keeps the mic open; the menu bar icon shows a mic dot while it does.
  - Type into the panel box (quiet mode, same pipeline).

  *Builder's call:* always-on ships, but off by default, because an always-open mic is a privacy and battery cost the user should opt into. "Is this for Wingsuit?" has its own eval in `evals/quick/` (side-conversation lines must be ignored).
- **Teach mode (M3)** is a feature, not just a drawing kit. When the kind of speech is a how-to question about the current app ("how do I add a mask?"), the pilot shows instead of acts:
  1. Find the targets with the same pipeline.
  2. Draw numbered steps, a circle on the first target, and a short note. Composed text comes from the LLM; with no LLM, it uses the element label.
  3. Wait for the user's own click on that target (from the event tap), then advance to the next step.

  "Just do it" switches to acting. The arrow-and-note and highlight marks are also used during normal acting: highlight marks the words Wingsuit read and copied, and arrow-and-note points at a field the user must fill.

### 7.5 Hands: the driver (M2, M5)
- A `Driver` trait in Rust, with:
  - `CuaMcpDriver`: spawns `cua-driver mcp` and speaks JSON-RPC over stdio.
  - `FakeDriver`: scripted window states, for tests.
- **Calls used:** list apps and windows, window state with element tokens, element-token click with explicit background delivery, type text, key press, scroll, window capture. The exact tool names and arguments come from cua-driver's MCP tool reference at build time. Pin the cua-driver version.
- **Never use a foreground retry automatically** (cua-driver's own guidance). An unsupported background route becomes a "borrow the screen" request.
- **Ghost cursors** are drawn by our overlay, per the designs. Turn off cua-driver's own cursor, or give it an invisible theme, so there is only one cursor per agent. Verify how at build time.
- **"Every action is visible before it lands":** the core sends `overlay.draw` (ghost cursor glides to the target, the target highlights), then fires the driver call when the cursor arrives. Cursor speed is a setting. The fastest setting replaces the glide with a brief flash so it costs about 50 ms instead of about 200.

### 7.6 Checking, loops and rollback (M4)
- **After each action:** re-snapshot the window and look for the expected change (focus moved, value changed, title changed, new window). If Accessibility shows no change, compare downscaled window pixels. Neither check calls a model.
- **Loop detection:** if the same (window state digest, action) pair repeats 3 times, or the state cycles, stop. Show the "Stuck" card ("I tried twice and can't find Save. Point at it, or tell me where it is. · I'll point · Skip"). "I'll point" waits for your click and records it as the answer (its wire value stays `show_me`).
- **Rollback, best effort:** undo reversible steps (typed text, field edits) with background ⌘Z in reverse order, back to the last state that passed its check. Anything not undoable is reported, never hidden.
- **Skills replay:** store each successful sequence with the app, the normalized intent, step selectors (role, label, path) and a fingerprint of the starting state. When a new request matches and the fingerprint matches, replay with no model calls and check every step. On any mismatch, fall back to the normal loop.

### 7.7 LLM roles
| Role | Default (cloud) | Private mode |
|---|---|---|
| Composed text ("reply that I'm in"), streamed into the field | `claude-haiku-5-5` (the plan asks for a small fast model here) | `qwen3.5:9b` through Ollama |
| Plans, subtask split, fallback picks when the pickers are unsure | `claude-opus-5-5`, low effort | `qwen3.5:9b` |
| Deep think and recovery, with screenshots | `claude-fable-5-2` (the plan says "the strongest model the user can call") | Holo-3.1-9B (vision) |

- **No official Anthropic Rust SDK exists**, so the core calls the Messages API over HTTPS with `reqwest`, following the documented request shape.
- Streaming is on. Thinking is adaptive (the models above reject `budget_tokens`). The refusal check runs before any content is read. Server-side refusal fallbacks (`fallbacks: "default"`) are on. Prompts keep a stable cached prefix.
- **Credentials:** `ANTHROPIC_API_KEY`, or the user's `ant auth login` profile through `ant auth print-credentials --access-token`.
- **Every model ID is a config value.** The settings dropdown ("LLM for plans and text") lists them.

### 7.8 Privacy
- **Private by default** (builder's call, after review): a fresh install runs local-only. Cloud LLM roles turn on only after the user signs in (`ant auth login` or a key) **and** accepts a one-time consent: "Use Claude for hard steps? Text and, for deep think, screenshots of the window an agent is working in will be sent." Pickers and quick questions stay local unless a hosted picker is chosen explicitly. This reconciles "private by default" with "default to the strongest model the user can call". The evals and the dashboard report which stack they ran on.
- **Local-only mode** (`privacy.local_only = true`) routes every role to local models. Both the HTTP layer and the LLM and decide clients enforce an allowlist of loopback hosts, and a test proves that no non-loopback request is made.
- **Traces** stay local in SQLite. They hold no audio and no screenshots, only timings and short text.
- **Opt-in training log** (off by default): transcript, the numbered list, the pick and the outcome, exportable later for fine-tuning Laya and Kev.

### 7.9 MCP server and CLI
- **`wingsuit mcp`** exposes `do_task`, `status` and `stop`, so other agents can drive Wingsuit.
- **`wingsuit do "…"`** is the scriptable text front door.

## 8. UI (from the designs PDF)

Build to the PDF. Sample colors and sizes from it. Wingsuit has its own look and never copies Skydive's pixels.
- **Bar:**
  - 36 px tall, white pill, quiet shadow, bottom center 28 px above the Dock.
  - Drag it to any corner and it snaps and stays.
  - Eight states, one color and one motion each:

    | State | What it shows |
    |---|---|
    | Idle | A dot. Nothing moves. |
    | Listening | Waveform and your last few words. |
    | Thinking | Spinner and "Finding Q4 totals". |
    | Acting | Sage accent, step text, "1 / 3", Stop. |
    | Two agents | One dot per agent and a joint summary. |
    | Waiting for you | Hollow dot and the question. |
    | Confirm | Soft sand, countdown ring, Stop. |
    | Paused by you | Pause glyph and Resume. |

  - The menu bar icon (the Wingsuit chevron) shows the active agent count.
- **Overlay kit:** one click-through layer per screen. It holds:
  - ghost cursors with a name tag and state (A · replying, B · waiting for you, C · done)
  - circle (teach mode)
  - arrow and note
  - highlight with a caption ("Copied to the Q4 sheet")
  - numbered steps (File › Export › PDF)
  - ask with badges plus a "Which one?" card
  - soft confirm toast with a countdown
  - the Stuck card with I'll point and Skip

  Marks fade after a few seconds. Badges, confirm and Stuck are the only marks that take clicks. Everything else passes clicks through.
- **Agents panel:**
  - Click the bar to open it.
  - It shows "You said", and a card per agent: name, app chip, Jump to window, Stop, title, a check list of steps, and inline answer buttons for questions.
  - Stop all sits at the top. The bottom has a box ("Type, or hold ⌥ Space to talk") and a mic button.
  - The box's hint says what typed text will do: "Change this task…" while it would join the user's running task, "Add another task…" while it would queue.
  - The footer names the live model stack.
  - It's a non-activating panel that can still take typing.
- **Settings window:**
  - Sections: General, Voice, Models and safety, Bar and overlay, Custom instructions, Latency.
  - Models and safety matches page 5 of the PDF:
    - dropdowns for speech-to-text, end of turn and quick questions
    - the picker endpoint field with a detected model chip
    - the LLM dropdown
    - "Confirm before" checkboxes (Send, Delete, Pay, Post) and the countdown choice (2, 3 or 5 s)
    - the ask threshold slider (default 0.45)
    - "Capture only leased windows" (on)
    - the "Never look at" app list
  - The Latency section shows live p50/p95 per stage.
- **Change from the mockups:** they show Voxtral Realtime and Kev 4B as the defaults. On this 16 GB Mac the defaults are Apple's transcriber and Kev-0.8B (section 3). Kev 4B becomes the default on 32 GB Macs. Voxtral stays selectable on any Mac but is never a default (section 7.1).
- Settings are stored in `~/Library/Application Support/Wingsuit/config.toml`, owned by the core. The app edits them through messages.

## 9. Latency harness (M0) and evals

- **Span vocabulary (fixed):**
  - `audio.frame`, `vad.speech_start`, `vad.speech_end`
  - `stt.first_partial`, `stt.partial`, `stt.final`, `turn.end`
  - `ack.shown`
  - `decide.request` and `decide.response` (with model and question count)
  - `candidates.built`, `driver.snapshot`
  - `overlay.shown`, `driver.action`, `verify.done`
  - `llm.first_token`, `llm.done`
  - `confirm.start`, `stop_all.requested`, `stop_all.done`
- **Derived metrics, p50/p95 each:**
  - reply gap (end of speech to first ack or action)
  - first partial word (speech start to first partial)
  - end-of-turn latency (last voiced frame to `turn.end`)
  - early cut-in rate (`turn.end` fired while the ground truth says the speaker is still going)
  - decision latency
  - click latency (`turn.end` to `driver.action`)
  - first action relative to utterance end (negative means mid-sentence)
  - Esc Esc to all stopped
  - task time and steps per task
- **Storage and reports:** traces go to SQLite. `wingsuit bench report` prints a table, and the same data also comes out as JSON and a static HTML dashboard, which is the public latency dashboard at M6. `make bench` runs the fixture suite. Run it on every commit; a git hook is optional.
- **Synthetic audio fixtures:** `evals/audio/generate.sh` uses macOS `say` and `afconvert` to make 16 kHz WAVs. It inserts silences to create mid-turn pauses and writes ground-truth segment timings alongside. These numbers are labelled synthetic (cleaner than real speech, so optimistic). The same commands run on real recordings dropped into `evals/audio/real/`.
- **Test sets, written from day one:**
  - `evals/commands/`: 200 commands across 10 built-in apps (Finder, Safari, Mail, Notes, TextEdit, Calendar, System Settings, Music, Numbers, Preview), each with the expected element and action. They run in text mode and synthetic-voice mode. **The user decided:** the live suites may drive all 10 apps on the real account with full commands, including changing settings and sending Mail to a test address. The user watches, so these suites run only when started by hand (`make e2e`, `make eval`) and never in `make test`. Guard rails that still apply:
    - Every test that changes a setting records the old value first and restores it afterwards.
    - Mail sends only to the address in `evals.mail_test_address`, which the user sets locally and which never goes in the repo.
    - Nothing is ever purchased.
    - Test files live in a dedicated `~/WingsuitTests/` folder.
  - `evals/spans/`: command vs dictation spans.
  - `evals/turns/`: end-of-turn cases with thinking pauses.
  - `evals/tasks/`: about 30 multi-step macOS tasks for M4 timing and success, modeled on OSWorld's categories (office docs, file management, browser, settings reads, multi-app). Each has a scripted setup, a checker and a human-minimum step count, so step efficiency against a human can be reported.
  - `evals/quick/`: labelled lines for the quick questions, including side conversations that must be ignored.
  - **OSWorld 2.1 itself** (builder's call, after review) runs in Linux and Windows VMs, which this macOS-only build cannot drive. M4 reports on `evals/tasks/`. If cua's `cua-bench` offers a macOS OSWorld-style subset, the builder reuses it. A real OSWorld run needs the Linux driver path and is listed as later work.
- **Hero demo:** the PDF's first page (reply to Dana and send it, then update Q4 totals) is a scripted demo and an end-to-end test, using Mail for the reply and Numbers for the sheet. Numbers has good Accessibility data. A browser spreadsheet is best-effort through the vision fallback. The demo never actually sends: it targets a draft to a test address and cancels at the countdown.

## 10. Memory budget on 16 GB

| Piece | Approx. resident | When |
|---|---|---|
| Wingsuit core + app | < 300 MB | Always |
| Silero VAD + Smart Turn v3 | ~35 MB | While listening. They leave after a minute without audio and load again in about 35 ms |
| Apple SpeechTranscriber | System-managed | While listening |
| Kev-0.8B (MLX) | ~1.5 GB | Only while Always listening is on. No other mode asks it, so the app stops it |
| Laya via Verdict (CPU, Docker) | ~1–2 GB including the VM share | Always, in local quick-question mode |
| Holo-3.1-9B or qwen3.5:9b (Ollama, Q4) | ~6.5 GB | On demand only, unloaded after use, never both at once |

## 11. Build, test and dependencies

- **Repo layout:**
  - `Cargo.toml` (workspace)
  - `crates/`: proto, trace, ears, eyes, decide, llm, hands, pilot, and the `wingsuit` CLI binary. The exact split is the builder's call.
  - `shell/` (Swift app and its test executable)
  - `proto/fixtures/`
  - `models/`: `compose.yaml` for Laya through Verdict, and the Kev start script
  - `evals/`, `docs/`, `Makefile`
- **`make`** builds the Rust core (release) and the Swift app with `swiftc`, bundles the core into `Wingsuit.app/Contents/MacOS/`, and signs it. Signing uses a stable self-signed "Wingsuit Dev" identity created once in the login keychain, so macOS permission grants survive rebuilds; ad-hoc signatures change every build and macOS forgets the grants.
- **`make test`** runs the following.
  - **Rust unit tests**, for the pure logic:
    - commit rules
    - candidate scoring
    - span labelling plumbing
    - lease table
    - loop detector
    - framing codec
    - turn state machine
    - mel features
  - **Rust component tests**, with fakes: `FakeDriver`, `FakeDecider` (scripted answers and latency), `FakeLlm`, and a fake shell peer on the socket.
  - **The Swift test executable**: codec fixtures, the UI state reducer, and the corner-snap math.
  - **Proto fixture round-trips** in both languages.
- **Model tests** (real ONNX files, downloaded to `~/Library/Caches/Wingsuit/models`) sit behind a `models` feature.
- **Real-desktop end-to-end tests**, against TextEdit and Notes on the live desktop, are `#[ignore]` and run with `make e2e`. They need permissions granted, and they assert the frontmost app never changes.
- **`make snapshots`** renders every bar state and overlay mark to PNG for side-by-side checks against the PDF.
- **TDD throughout:** a failing test first, then code.
- **Rust crates:** `tokio`, `tokio-util`, `serde`/`serde_json`, `ort` (ONNX Runtime), `rustfft`, `reqwest` (rustls), `rusqlite` (bundled), `tracing`, `clap`, `toml`, `thiserror`/`anyhow`.
- **License gate:** `cargo deny` checks licenses and fails on GPL or AGPL. Check Verdict's and `voxtral.c`'s licenses before depending on them; Verdict runs as a separate process either way.
- **Where the dependencies come from:**
  - cua-driver: its official installer or the `cuadriver` Homebrew cask (MIT).
  - Kev: `github.com/jaredpalmer/kev`, served with `uv run --extra serve python -m kev.serve --run jaredpalmer/kev-0.8b --port 8080`.
  - Laya: `convaiinnovations/laya` (Apache-2.0), served through the Verdict image that the `odecide-models/laya` model card describes.
  - Silero VAD and Smart Turn v3: their Hugging Face ONNX releases.
  - Holo, Fara and qwen: already in Ollama.
- **Install (M6), builder's call after review.** `install.sh` builds from source on the user's Mac: rustup, the repo, `make`, and a locally signed `Wingsuit.app`. Without an Apple Developer ID, only a locally built app passes Gatekeeper and keeps its permission grants. A notarized download for other people needs a Developer ID and the user's go-ahead to publish, and is later work. Beyond the build, it:
  - installs the built `Wingsuit.app` with the core
  - installs cua-driver through its official installer
  - optionally sets up Kev with uv and Laya with `docker compose`
  - pulls the Ollama models the user picks
  - finishes with `wingsuit doctor`, which checks permissions, sidecars and credentials

  Publishing the repo or a release needs the user's go-ahead.

## 12. Milestone exits: what gets verified how

**The user decided:** exit numbers are reported, not gates. Each milestone gets one focused tuning pass against its number. Then its report records:
- the measured p50/p95 or accuracy
- which stack it ran on
- what limits it
- what would close the gap

and building moves on.

| Milestone | Exit (from the plan) | Verified here, automatically | Needs the user |
|---|---|---|---|
| M0 | p50/p95 for end of turn, first partial, decision call, click, on every commit | `make bench` on synthetic fixtures produces the full table | Nothing |
| M1 | First partial < 300 ms, end of turn < 500 ms, early cut-ins < 5% on our recordings | Measured on synthetic speech with pauses | Recordings of real speech for the real number |
| M2 | Safe first step before you finish; right target in 90% of 200 commands across 10 apps | The 200-command suite in text mode and synthetic-voice mode, on the live desktop | Real-voice run of the same suite |
| M3 | Every action visible before it lands; Esc Esc stops all in < 100 ms | Trace assertion that `overlay.shown` precedes every `driver.action`; Esc Esc span on a synthetic key event | M3 user tests (also decide voice talk-back) |
| M4 | OSWorld 2.1 subset ≤ 2 min per task | `evals/tasks/` (macOS, OSWorld-style): success rate, time per task, steps compared with the human minimum | A real OSWorld 2.1 run (needs the Linux driver path, VMs, API spend): later work |
| M5 | Two agents and you at once, zero stolen focus | E2E: two agents in TextEdit and Notes while a script types into a third app; frontmost app sampled every 10 ms never changes | Nothing |
| M6 | One-command install | `install.sh` builds from source and installs on this Mac, and `wingsuit doctor` passes | Go-ahead to publish; an Apple Developer ID for a notarized download |

## 13. Needed from the user, not blocking the start

1. `ant auth login` or an `ANTHROPIC_API_KEY`, for the cloud LLM roles. Private mode works without it.
2. Granting Microphone, Speech Recognition, Accessibility and Input Monitoring to `Wingsuit.app`, and Accessibility and Screen Recording to cua-driver, the first time they run.
3. Optional: fixing the Command Line Tools (`sudo rm` of the stale modulemap, or reinstalling CLT or Xcode). The build works either way.
4. Real recordings, user tests, the OSWorld run, and the go-ahead to publish (section 12).
5. A Mail test address in the local, uncommitted config, and being present while `make e2e` and `make eval` drive real apps.

## 14. Left to the builder

- Crate boundaries and module layout.
- Exact message fields beyond section 5.
- Candidate scoring weights.
- The span segmentation heuristics.
- cua-driver tool call details.
- Which Silero and Smart Turn file versions to use.
- Animation curves.
- Pixel-level sampling of colors and sizes from the PDF.
- How the core starts and supervises sidecars.
- The shape of the skills store.

Each of these should be measured or tested, not guessed.
