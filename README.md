# Wingsuit

Wingsuit is the open-source (MIT) computer-use fleet for the Mac. Ask the way you'd ask a teammate, by voice or text. Wingsuit does it in your apps with ghost cursors, while your own cursor and keyboard stay yours.

<!-- demo: docs/launch/media/wingsuit-launch-16x9.mp4, added after the shoot -->

- **Several agents at once.** A request that spans apps can be split across up to four agents, each on its own ghost cursor.
- **Your cursor stays yours.** Ask the pill to open something and Wingsuit brings it into view. Say “in the background” to keep your place. Scroll while an agent works and it rechecks what moved. Click or type in its window to pause that agent.
- **Private by default.** A fresh install runs every model on your Mac. Nothing leaves it until you sign in to Claude and agree. Apps on the "Never look at" list are never captured or sent.
- **Visible before it lands.** Each action shows on screen first. Risky actions (send, delete, pay, post) count down, and you can stop them.
- **One small pill.** Drag it anywhere. When your pointer moves to another display, the pill and its open panel follow. You can see what Wingsuit is doing and press Stop at any time.
- **Fast.** Every stage runs on one clock and has a p50/p95 number. A safe first step can start before you finish the sentence.
- **Any model.** Speech-to-text, end of turn, the picker and the LLM roles are all settings.

It needs macOS 26 or later on Apple silicon. The core is Rust (`crates/`). The menu-bar app is a thin Swift shell (`shell/`).

## Things you can say

Say it or type it. Each example has a test behind it, mostly against a fake desktop.

**One step**

| You say | Wingsuit |
|---|---|
| "open Safari" | brings Safari forward |
| "open Safari in the background" | opens Safari without changing focus |
| "open example.com in Safari and click Learn more" | checks the page and link, clicks once and checks the resulting address |
| "scroll down in TextEdit" | scrolls once and checks whether the document moved |
| "play" | presses Playback › Play in Spotify's menu bar |
| "skip this song" | presses Playback › Next |
| "zoom in" | presses View › Zoom In |
| "send it" | counts down first, so you can say "stop" |
| "how do I export a PDF?" | shows you the steps on screen |

**Browser tasks**

For a request such as “Find a way to practice colors and complete two exercises,” Wingsuit can choose a public site and check its controls. It can try another provider before entering anything. It checks each proposed completion against visible results and the goal. A screen change by itself is insufficient. Unreadable controls, a sign-in, or an unverified result can still prevent completion. An open-ended repetition request defaults to five verified outcomes. Ask for a specific count from one to ten to set a different limit.

On a page with an on-screen keypad, Wingsuit can use the arrangement and colors of visible cells even if the browser omits their text. It checks each key against the current page. If you scroll mid-entry it tries to find the same control and preserve the confirmed input. If it cannot tell whether a key landed, it stops before risking a duplicate.

Page overlays can leave the controls underneath exposed to Accessibility. When Wingsuit recognizes a cover, it withholds those controls. A named dismissal needs a fresh match between the visible button and its Accessibility identity. If the page shows a countdown, the pill can show the remaining wait. Stop stays available. An unidentified cover may require your help.

For up to 150 seconds, a short reply in the pill can continue the previous browser task. Wingsuit keeps the goal and recent clarifications in memory and checks the original browser window and page again. Stop, a disconnected shell, or a new unrelated request clears this context. CLI clients do not inherit the pill’s conversation.

CLI tasks run in the background by default. With Wingsuit.app running, use `--show` to bring the requested destination into view.

```sh
wingsuit do --show "open example.com in Safari and click Learn more"
```

**Working with documents**

For a closed file, name the folder in your request, for example “Open budget.pdf from my Work folder in Preview.” If you type “Open budget.pdf in Preview” in the Ask field and Wingsuit asks which folder, reply “Work” or “my Work folder.” This answer applies to one open and expires after 30 seconds. Include the folder in the original request for multi-step tasks and filenames containing spaces.

Wingsuit searches no folders by default. To set one search location for requests that omit the folder, start the app or headless core with `WINGSUIT_FILE_FOLDER=Work` in its environment. Use the exact name of an existing, visible, user-owned folder directly under Home. Links and protected locations such as Desktop, Documents and Downloads are excluded. The setting covers only files directly inside that folder. Unset it and restart the app to clear it. A CLI request sent to a running app uses the app’s setting.

Open the source documents as separate plain-text windows in TextEdit. The names below refer to the window titles. If a source is missing, ambiguous or on another desktop, Wingsuit asks for it before proceeding.

| You say | Wingsuit |
|---|---|
| "Add up the totals in the north doc and the south doc" | reads the two invoices separately and adds the labelled totals locally |
| "How did the rehearsal day move between the original doc and the revised doc?" | gives the planner just the relevant documents, then checks that neither changed |
| "Add up the totals in the east doc and the west doc, then append the result to the summary doc and save it" | shows the result for review, checks all three windows again and saves only the summary |
| "Write “Lunch at four” in a new file" followed by "lunch.txt in Work" | checks the destination, gives you time to stop and shows the saved path |
| "Pull the action items from the standup notes and save them in a new doc, save as todo.txt in Work" | copies explicitly marked tasks and leaves the rest out |
| "What is the amount due for Acme in my invoices folder?" | checks the open Finder folder and returns the amount for one matching vendor |
| "Read exhibit.txt and options.txt. What's the latest route I can take and how many minutes will I have left?" | reads the named notes, checks the alternatives and verifies the arithmetic |
| "Use agenda.txt and locations.txt to make a new plain text file called events.txt in my Work folder. List each session and room, one per line." | checks the selections against the source text and shows a review before saving |
| "Read routing.txt in TextEdit. In my Archive folder create a new folder named Sets alongside Drawings and copy the selected files into it. Show Sets in Finder." | matches the open brief to filenames, reviews the selection and verifies the folder shown in Finder |

The Finder lookup shows what it will read and counts down before opening any invoice. It checks up to 12 plain-text files of at most 4 KiB each in one verified local folder. When Finder exposes only file URLs, Wingsuit checks only those listed files. Ambiguous matches stop the lookup.

Use a folder that already exists directly under Home, such as `~/Work`. Direct file creation supports short UTF-8 `.txt` files up to 16 KiB. It skips protected folders such as Desktop, Documents and Downloads, refuses links and never replaces an existing file. Stop cancels a pending save. Undo after creation leaves the file in place.

For selected copies, open the source folder in Finder and the saved brief in TextEdit. The source and new folder must share a parent directly under Home. Selection works from the brief and eligible `.txt` names, up to 64 files of at most 256 KiB each. The copies retain their original names. Review the list before the countdown ends. If either window changes or the destination already exists, Wingsuit leaves the destination alone.

**Other goals and questions** can use a local model from Ollama or Claude.

| You say | Wingsuit |
|---|---|
| "yo can you jot down a grocery list: eggs, milk and that oat stuff" | starts a new note and types the list |
| "bump the font up a bit" | finds Format › Font › Bigger |
| "what's the total on the Acme thing" | reads the invoice you have up and answers |

**Two apps at once**

| You say | Wingsuit |
|---|---|
| "reply to Dana in Mail, then update totals in Numbers" | sends one agent to each app, side by side |
| "Scroll down in TextEdit and open Calculator" | one agent verifies that the document moved while another opens Calculator |

Each agent keeps its letter and color on the pointer, label, pill and progress panel. A is sky blue, B is purple, C is mint and D is pink. Settings supports up to eight agents. Click an agent's window button to see its work, or Stop on its row to cancel that agent. The amber countdown includes the agent's letter.

`./install.sh --pull-models` downloads the local models (about 13 GB, with [Ollama](https://ollama.com/download) installed and running).

### How it decides

1. **Rules first, no model.** Words that name an app to open, or one menu command, are done straight away.
2. **Then the picker,** a small local model (Kev), for other one-step commands.
3. **Goals get a loop:** look at the window, act a few steps, look again, until done. A local LLM runs it, or Claude if you allow it.
4. **Vision only when the list isn't enough:** the window can't be read, or the models aren't sure.

Local-only is the default: the Provider switch in Settings › Models and safety reads On this Mac. On a 16 GB Mac, install `qwen3.5:4b` with `ollama pull qwen3.5:4b`, then pick it for Writing and Plans on the same page. The first request can still take several seconds while Ollama loads the model. See the [planner timings and test plan](docs/research/2026-12-16-speed-and-accuracy.md).

## Quick start

You need macOS 26 or later on Apple silicon, the Command Line Tools (`xcode-select --install`) and [Homebrew](https://brew.sh).

```sh
git clone <this repository>
cd wingsuit
./install.sh
```

**The picker.** Wingsuit needs a small local model, called the picker, to decide what to click for each request. It is [Kev](https://github.com/jaredpalmer/kev) (Apache-2.0), and it runs on your Mac. `./install.sh` asks once whether to set it up; press Enter for yes. It takes about 3 GB of disk, or about 11 GB on a Mac with 32 GB of memory or more, which gets the larger picker. Opening an explicit web address also works without the picker.

**Everything local, in one command.** To set up all the models a local-only Wingsuit uses, run `./install.sh --local` the first time, or `wingsuit models install` on a Mac that already has Wingsuit. It installs Ollama with Homebrew if it is missing, starts it in the background, pulls the language models, sets up Kev and downloads the speech models. It uses the models named in your config, picks smaller ones on a Mac with less than 32 GB of memory, skips a model too big for this Mac's memory and never replaces a model you chose. It needs no Docker, no `sudo` and no window; Laya, the only part that uses Docker, is opt-in with `--with-laya`. It downloads about 8 GB on a Mac with less than 32 GB of memory and about 19 GB on one with more: the 9B vision model comes only from 24 GB, and under 16 GB Kev is skipped. Every step is skipped when it is already done. To see the plan first: `scripts/install-local.sh --dry-run`. Speech-to-text is Apple's own on every Mac; `scripts/install-local.sh --voxtral` adds Voxtral, the 9 GB speech model, which Wingsuit uses once you choose it in Settings. `--with-kev` sets up Kev under 16 GB anyway, and `--any-size` pulls a model even when it is too big. Check the result any time with `wingsuit models status`.

`./install.sh` builds from source, so the app is signed on your Mac and keeps its permission grants. Keep the folder you cloned: `wingsuit models up` runs its scripts. The script prints each of its nine steps before it runs it, and it skips what is already done, so you can rerun it. To see the plan without changing anything:

```sh
./install.sh --dry-run
```

The steps:
1. Check for macOS 26+ on Apple silicon.
2. Install the Rust toolchain with rustup, if `cargo` is missing.
3. `brew install onnxruntime`, if it is missing.
4. `make`: build the core and `Wingsuit.app`, signed as "Wingsuit Dev" (the identity is created first, in its own keychain, with no prompts).
5. Copy `Wingsuit.app` to `/Applications`, or to `~/Applications` if `/Applications` is not writable, and link the `wingsuit` command into `~/.local/bin`. It replaces only a link Wingsuit made, never another file.
6. Install cua-driver 0.76.3 with its official installer.
7. Set up Kev, the picker, with `uv` and start it on `127.0.0.1:8080`. Laya and the Ollama models are optional (below).
8. Download the speech models (about 10 MB).
9. Run `wingsuit doctor`.

The script never uses `sudo`. If a step needs more rights than you have, it says what to run yourself.

Options:

| Option | What it does |
|---|---|
| `--no-kev` | Skip the picker. Add it later with `./install.sh --with-kev` |
| `--with-kev` | Set up the picker without asking |
| `--with-laya` | Also start Laya, the quick-question model, through `docker compose` on `127.0.0.1:8081` |
| `--pull-models` | Also `ollama pull` the configured local models (about 13 GB) |
| `--dry-run` | Print every step; change nothing |

After it finishes, open Wingsuit from the Applications folder. Its Setup window asks for four permissions, once. Then hold **⌥ Space** to talk, tap it for a hands-free session, or type into the panel. **Esc Esc** stops everything.

If `~/.local/bin` is not on your `PATH`, the script says so. This adds it, for new terminals:

```sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
```

Kev does not start on its own after a restart. Start it again with:

```sh
wingsuit models up
```

The Wingsuit menu shows the version and a build ID derived from the app and core binaries. Open the app, then check the installation at any time.

```sh
wingsuit doctor
```

It checks cua-driver and its permissions, the model endpoints, the ONNX files and your Claude credentials, and prints a fix for each failure. The permissions are Wingsuit.app's own, read from the running app, so open the app first. If `wingsuit` is not found, use `~/.local/bin/wingsuit`.

If Wingsuit can't use cua-driver (it is missing, or another version), the bar says so. Run `wingsuit doctor`, fix what it lists, then quit Wingsuit and open it again.

About once a month macOS asks whether Wingsuit may keep capturing windows (its alert says Wingsuit wants to bypass the private window picker). Choose **Allow**. Wingsuit only captures the window it is working in, and in local-only mode the pixels never leave your Mac. Until you answer, Wingsuit carries on without pixels.

## Permissions

Wingsuit.app asks for four macOS permissions, once, in its Setup window:

| Permission | Why |
|---|---|
| Microphone | To hear you. Audio goes to the core on your Mac. |
| Accessibility | So agents can read windows and press buttons in the background. |
| Input Monitoring | For Esc Esc, and to notice when you use a window an agent is working in, so that agent steps back. |
| Screen & System Audio Recording | To capture the one window an agent works in. Never apps on the "Never look at" list. |

Wingsuit does not need Speech Recognition, Full Disk Access, an admin password, or a separate grant for cua-driver. [docs/permissions.md](docs/permissions.md) explains each permission. [docs/onboarding.md](docs/onboarding.md) walks through granting them and what to do if a prompt ever repeats.

## Privacy

- **Local-only by default** (`privacy.local_only = true`). In this mode the core only contacts loopback addresses, in the HTTP layer and in every model client, and a test checks it. The cloud LLM roles are off. The cua-driver that Wingsuit runs has its telemetry and its update check turned off. Local only covers what Wingsuit sends; a page you ask it to open is your browser's request.
- **Cloud is opt-in, twice.** You sign in (`ant auth login` or `ANTHROPIC_API_KEY`), and then you agree to Wingsuit's one-time question: *Use Claude for hard steps? Text and, for deep think, screenshots of the window an agent is working in will be sent.* Only after both does Wingsuit send anything to Claude. You can switch back in Settings.
- **What is sent when you agree:** text for composed replies and plans, and, for deep think only, a screenshot of the window an agent is working in. The picker and the quick questions stay local unless you choose a hosted picker yourself.
- **Blackout list.** Apps on the "Never look at" list are never captured, read or sent anywhere. The defaults are 1Password (both versions), Bitwarden, Keychain Access and Passwords. You can add more in Settings.
- **Leased windows only.** By default Wingsuit captures only the window an agent has been given, never the whole desktop.
- **Traces stay on your Mac.** They hold timings and short text, no audio and no screenshots. The training log is off unless you turn it on.

## Models

These are the defaults on a 16 GB Mac. Everything is a setting, and the first column of each row is what you can swap.

| Role | Default | Where it runs | Notes |
|---|---|---|---|
| Speech-to-text | Apple `DictationTranscriber` | on device, in the app | Voxtral Realtime is opt-in on any Mac (a 9 GB download), never a default |
| Voice activity | Silero VAD (ONNX) | the core | about 2 MB |
| End of turn | Smart Turn v3 (ONNX) | the core | decides when you are done, on every pause |
| Picker (which element, which action) | Kev 0.8B (4B at 32 GB or more) | MLX on your Mac, started with `uv` | `http://127.0.0.1:8080/v1/systemone` |
| Quick questions ("is this for me?", "still talking?", "risky?") | the picker; Laya if it scores better on `make eval` | Laya through `docker compose` on `:8081`, when used | Laya is optional: it is used only if it earns it |
| Composed text, plans (private mode) | `qwen3.5:9b` | Ollama | loads on demand, one 9B model at a time |
| Deep think (private mode) | Holo-3.1-9B (vision) | Ollama | for screen understanding when the list is not enough |
| Composed text (Claude, opt-in) | `claude-haiku-5-5` | Anthropic API | needs sign-in and consent |
| Plans (Claude, opt-in) | `claude-haiku-5-5`, low effort | Anthropic API | needs sign-in and consent |
| Deep think (Claude, opt-in) | `claude-haiku-5-5`, low effort | Anthropic API | the only role that sends screenshots |

Fresh installs use Haiku with [low effort](https://platform.claude.com/docs/en/build-with-claude/effort) for all three cloud roles once you opt in. Existing choices are preserved. Each job's Claude menu also offers Sonnet, Opus, Opus Fast and Fable, and Other… takes any other `claude-…` id. Only the optional `claude-opus-5-5:fast` preset asks for [premium Fast mode](https://platform.claude.com/docs/en/build-with-claude/fast-mode). The optional `claude-haiku-5-5:no-thinking` preset disables thinking. Changing a model leaves the privacy settings alone.

Acting goes through [cua-driver](https://cua.ai/driver/) (MIT), which Wingsuit runs embedded so that it uses Wingsuit.app's permissions.

## Architecture

```
┌──────────────────── Wingsuit.app (Swift, menu bar) ────────────────────┐
│ mic · Apple speech-to-text · hotkeys · input tap · bar · overlay · panel │
└───────────────▲─────────────────────────────────────────────┬───────────┘
        render, state                    audio, text, input, answers
                │            Unix socket, framed JSON + PCM    │
┌───────────────┴──────────────── wingsuit core (Rust) ────────▼───────────┐
│ ears    Silero VAD + Smart Turn, turn state machine, barge-in            │
│ pilot   intent on every word, commit rules, agents, window leases        │
│ eyes    one window's accessibility tree → a numbered list                │
│ decide  /v1/systemone client                                             │
│ llm     Anthropic Messages API and Ollama                                │
│ hands   cua-driver (embedded) behind a Driver trait                      │
│ trace   spans on one clock → SQLite → p50/p95                            │
└───┬──────────────┬─────────────────┬────────────────────┬────────────────┘
    │ MCP          │ HTTP            │ HTTP               │ HTTPS / HTTP
cua-driver     Kev (MLX)         Laya (Docker)       Anthropic · Ollama
```

The app only hears and shows. The core decides. [docs/architecture.md](docs/architecture.md) covers the loops, the message protocol, the clock and how a request flows through.

## Measure it

Start with offline checks. The [teammate suite](evals/teammate/README.md) also has focused live checks for scrolling, opening a page and collaborating across documents. The [December 16 test report](docs/research/2026-12-16-flight-check.md) explains which checks ran on the real Mac and where the latency targets still need work.

**Tests (hermetic).** No real apps, no mic, no network:

```sh
make test      # Rust workspace tests and the Swift test executable
make lint      # rustfmt and clippy with -D warnings
make deny      # license gate: fails on GPL or AGPL dependencies
```

**Bench.** Latency on synthetic speech: first partial word, end of turn, early cut-ins, decision latency, click latency. Numbers from synthetic audio are cleaner than real speech, so they are optimistic, and the report says so.

```sh
make bench                      # generate the audio, run it, print the p50/p95 table
wingsuit bench report --last    # print the last run again
make dashboard                  # write the static HTML dashboard
```

**Evals.** Labelled test sets in `evals/`: quick questions, command-versus-dictation spans, and 200 commands across ten built-in apps. `make eval` drives the real desktop, so it runs only when you start it, never in `make test`. Close your own documents first, and read [evals/README.md](evals/README.md). A one-time `make setup-evals` raises the macOS Automation prompts it needs, in one sitting.

```sh
make eval
```

**End to end.** `make e2e` drives TextEdit, Notes and other real apps through the whole pipeline and checks that the frontmost app never changes. It needs the permissions granted, a test mail address in your local config, and you at the keyboard:

```sh
wingsuit config set evals.mail_test_address you@example.com
make e2e
```

Live tests write only to `~/WingsuitTests/` and send mail only to that address.

## Latency dashboard

[docs/latency/index.html](docs/latency/index.html) is the latest bench report as a static page. Regenerate it with `make dashboard`. It names the stack each run used, and its numbers are synthetic unless a run says otherwise.

## Developing

Read [CLAUDE.md](CLAUDE.md) first: it lists the rules (TDD, hermetic tests, one clock, zero stolen focus) and the toolchain quirks of a Mac with only the Command Line Tools. The design decisions are in [docs/superpowers/specs/2026-12-15-wingsuit-design.md](docs/superpowers/specs/2026-12-15-wingsuit-design.md). `make setup` does the one-time developer setup without building the app.

## License

MIT. See [LICENSE](LICENSE). Wingsuit uses no GPL or AGPL code, and `make deny` enforces that. In particular it never uses cua's optional AGPL perception extension.
