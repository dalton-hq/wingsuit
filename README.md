<p align="center">
  <img src="docs/media/wingsuit-icon.png" width="96" height="96" alt="Wingsuit icon">
</p>

<h1 align="center">Wingsuit</h1>

<p align="center">
  <b>Talk to your Mac. Agents do the work in your apps, in the background, while your mouse stays yours.</b>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3fb950" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/macOS-26%2B-0a84ff" alt="macOS 26 or later">
  <img src="https://img.shields.io/badge/Apple%20silicon-arm64-555" alt="Apple silicon">
  <a href="https://github.com/dalton-hq/wingsuit/actions/workflows/ci.yml"><img src="https://github.com/dalton-hq/wingsuit/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/runs-100%25%20local%20by%20default-8957e5" alt="Local by default">
</p>

<p align="center">
  <img src="docs/media/wingsuit-demo.gif" width="860" alt="Wingsuit filling in the blanks of a TextEdit note by looking the answers up in Safari, with its own ghost cursor, while the user's cursor stays still">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#what-you-can-ask-for">What you can ask for</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#privacy">Privacy</a> ·
  <a href="#models">Models</a> ·
  <a href="docs/guide.md">Full guide</a>
</p>

---

Wingsuit is an open-source computer-use agent for the Mac. Hold **⌥ Space** and say what you want done, the way you'd ask a teammate. Wingsuit reads the window, works out the steps and does them, in the app's own window, in the background. It clicks and types through macOS Accessibility, so your cursor, your keyboard and the app you're in stay yours the whole time.

- **Your mouse stays yours.** Agents act inside background windows. Nothing gets raised, focused or taken over. If a page only answers a real mouse, the agent asks to borrow yours for a moment, and "no" is a fine answer.
- **A fleet, not a bot.** Ask for two things at once and two agents go, each with its own letter, color and ghost cursor. Watch one, stop one, or keep working while they finish.
- **It looks before it acts.** Every step starts from the window's accessibility tree, plus a picture when words aren't enough. Before an agent says "done", it checks the result against what you asked for.
- **It goes and finds what it needs.** "Fill in the blanks in my trip notes" sends it to Safari to look the answers up, then back to your notes to type them in.
- **Private by default.** A fresh install runs every model on your Mac through Ollama and Apple's on-device speech. Nothing leaves it until you connect a provider and say yes. Password managers are never looked at.
- **Any model.** Claude, OpenRouter, OpenAI, Gemini, xAI Grok, Groq, Mistral, DeepSeek and more, or local models. Pick a Fast, a Think and a Sees-the-screen model, or press **Pick for me**.
- **Visible before it lands.** Risky actions (send, delete, pay, post) count down on screen first, and **Esc Esc** stops everything.

## Quick start

You need macOS 26 or later on Apple silicon, the Command Line Tools (`xcode-select --install`) and [Homebrew](https://brew.sh).

```sh
git clone https://github.com/dalton-hq/wingsuit
cd wingsuit
./install.sh
```

Then open **Wingsuit** from Applications. Its Setup window asks for four permissions, once. Hold **⌥ Space** to talk, tap it for a hands-free session, or type into the pill.

`./install.sh` builds from source and signs the app on your Mac, so it keeps its permissions across updates. It never uses `sudo`, prints each step before it runs it, and `./install.sh --dry-run` shows the plan without changing anything. For everything local in one go, including the models: `./install.sh --local`. Check your setup any time with `wingsuit doctor`. The [full guide](docs/guide.md#quick-start) covers every option.

From a terminal:

```sh
wingsuit do "fill in the blanks in my trip notes, look them up in Safari"
```

## What you can ask for

Say it or type it. Wingsuit works in any app that macOS Accessibility can read, which covers most native apps and the web pages in your browser.

| You say | Wingsuit |
|---|---|
| "fill in the blanks in my trip notes, look them up in Safari" | searches in Safari, comes back and types each answer into your TextEdit note |
| "reply to Dana in Mail, then update the totals in Numbers" | sends one agent to each app, side by side |
| "fill in this order form from the customer note" | reads the note, fills the page's fields, and asks you only for the part that needs your own mouse |
| "open example.com in Safari and click Learn more" | checks the page and the link, clicks once and checks where it landed |
| "scroll down in TextEdit and open Calculator" | two agents: one scrolls and checks the document moved, one opens Calculator |
| "bump the font up a bit" | finds Format › Font › Bigger |
| "skip this song" | presses Playback › Next in your music app |
| "how do I export a PDF?" | answers, and points at the controls on screen |
| "send it" | counts down first, so you can say "stop" |

More examples, and how Wingsuit handles files, forms and pages, are in the [full guide](docs/guide.md#things-you-can-say).

## See it

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/panel-light.jpg">
        <img src="docs/media/panel-dark.jpg" alt="The Wingsuit panel with two agents: A in Safari, reading; B in Notes, paused">
      </picture>
      <p><b>The panel.</b> Each agent's steps, live. Stop one, resume one, or add another task.</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/ghost-cursors-light.png">
        <img src="docs/media/ghost-cursors-dark.png" alt="Three ghost cursors labelled A Replying, B Waiting for you, and Done">
      </picture>
      <p><b>Ghost cursors.</b> Each agent points with its own cursor and label. Yours never moves.</p>
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/pill-agents-light.png">
        <img src="docs/media/pill-agents-dark.png" alt="The pill showing agent A replying and agent B updating Q4">
      </picture>
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/pill-confirm-light.png">
        <img src="docs/media/pill-confirm-dark.png" alt="The pill counting down before sending, with a Stop button">
      </picture>
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/pill-allow-light.png">
        <img src="docs/media/pill-allow-dark.png" alt="The pill asking to borrow the screen for a moment, with an Allow button">
      </picture>
      <p><b>The pill.</b> One small bar you can drag anywhere, horizontal or vertical. Risky steps count down, and it asks before it ever borrows your mouse.</p>
    </td>
  </tr>
</table>

<details>
<summary><b>Settings › Models</b></summary>
<br>
<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/media/settings-models-light.jpg">
  <img src="docs/media/settings-models-dark.jpg" width="700" alt="Wingsuit's model settings: Runs on, Fast, Think, Sees the screen, Backup and the providers list">
</picture>
</details>

## How it works

```
 you: "fill in the blanks in my trip notes"
        │
        ▼
 ┌─ look ──────┐    ┌─ decide ─────────────┐    ┌─ act ───────────────┐
 │ the window's│ ─► │ Fast model plans a    │ ─► │ click, type, choose │
 │ a11y tree,  │    │ few steps; Think model│    │ in the background,  │
 │ + a picture │    │ when stuck; Sees-the- │    │ via cua-driver      │
 │ when needed │    │ screen model for      │    │ (no cursor moves)   │
 └─────▲───────┘    │ pictures              │    └─────────┬───────────┘
       │            └───────────────────────┘              │
       └──────────── check what changed, then again ───────┘
```

- **Look.** Each agent leases one window. It reads that window's accessibility tree as a numbered list of controls, and takes a picture of the window only when the list isn't enough.
- **Decide.** Every request, typed or said, goes to the agent: no word list or rule decides what it means first. The Fast model plans several steps at once, so a simple task is one round trip. After a failure, or before it would ask you, the turn goes to the Think model.
- **Act.** [cua-driver](https://cua.ai/driver/) presses, types and picks inside the window without activating the app. If a control only answers a real mouse, the agent asks to borrow your mouse and keyboard for a moment.
- **Check.** The next look shows what really changed. "Done" is checked against your goal, not against "something moved".

The app is a thin Swift menu-bar shell that hears and shows. A Rust core decides. They talk over a local Unix socket. [docs/architecture.md](docs/architecture.md) has the details.

```
shell/          Swift menu-bar app: mic, speech-to-text, hotkeys, pill, overlay, panel, settings
crates/ears     Silero VAD + Smart Turn: knows a pause from a finish
crates/pilot    the agents: the look-decide-act loop, window leases, commit rules
crates/eyes     one window's accessibility tree, as a numbered list
crates/hands    cua-driver, embedded, behind a Driver trait
crates/decide   the picker client (/v1/systemone): Kev or Laya
crates/llm      Claude, OpenAI-compatible providers and Ollama
crates/core     the core server and socket, config, keys, doctor, bench
crates/cli      the wingsuit command
crates/trace    every stage on one clock, into SQLite, as p50/p95
```

## Privacy

- **Local-only by default.** In this mode the core only talks to loopback, in the HTTP layer and in every model client, and a test checks it.
- **Cloud is opt-in, twice.** Connect a provider, then pick Cloud under Settings › Models › Runs on and answer one question: *Use cloud models? Your requests and the text of the window an agent works in go to the provider you pick, and a picture of that window when an agent needs to see it. Apps on your Never look at list are never sent.* Switching back to On this Mac withdraws your yes.
- **One window, never the desktop.** An agent reads the window it is working in. Of your other windows it sees only the app's name and title, so it can move to one when the job needs it.
- **"Never look at."** 1Password, Bitwarden, Keychain Access and Passwords are never captured, read or sent anywhere. Add your own apps in Settings.
- **"Confirm before using."** Opening an app like System Settings, Terminal or Activity Monitor counts down first. The list is yours to change.
- **Sites you name.** With every model on your Mac, agents open only sites you name by address. Pick Cloud to let them search the web on their own.
- **Traces stay on your Mac.** Timings and short text, no audio and no screenshots.

## Models

| Slot | What it does | On this Mac | Cloud default |
|---|---|---|---|
| **Fast** | Writes, plans, takes the simple steps | `qwen3.5` through Ollama | Claude Haiku 5.5 |
| **Think** | Hard steps: after a failure or before asking you | the Fast model | Claude Opus 5.5 |
| **Sees the screen** | Reads a picture when words aren't enough | Holo-3.1-9B through Ollama | Claude Haiku 5.5 |
| **Backup** | Takes over when a model fails | — | Claude Haiku 5.5 |

Speech-to-text is Apple's on-device transcriber, with Voxtral Realtime as an option. Voice activity is Silero VAD, end of turn is Smart Turn v3, and in Always listening [Kev](https://github.com/jaredpalmer/kev) decides whether words are for Wingsuit. All of them run on your Mac. See the [models section of the guide](docs/guide.md#models).

## FAQ

**Does it move my mouse?** No. Agents act inside background windows through Accessibility. A few web controls only answer a real mouse; then the agent asks first and uses your mouse only after you say yes.

**Which apps does it work with?** Anything macOS Accessibility can read: Mail, Notes, TextEdit, Numbers, Finder, Music, Safari, Chrome and other browsers, and most third-party apps. When an app's tree is thin, it reads a picture of the window instead.

**What does it cost?** Wingsuit is free and MIT-licensed. Local models cost nothing. Cloud models bill your own provider account.

**Intel Mac, or an older macOS?** Not yet. Wingsuit needs Apple silicon and macOS 26 for its on-device speech and accessibility APIs.

**Is it safe to let it drive my apps?** It shows each action before it lands, counts down before anything risky, pauses an agent the moment you click or type in a window it is working in, and stops everything on **Esc Esc**. Report safety bugs privately: see [SECURITY.md](SECURITY.md).

## Contributing

Wingsuit is built test-first. `make test` runs the hermetic suite (no real apps, no mic, no network), `make lint` runs rustfmt and clippy, and `make deny` blocks GPL and AGPL dependencies. Read [CONTRIBUTING.md](CONTRIBUTING.md) before your first PR, and [CLAUDE.md](CLAUDE.md) for the rules agents follow in this repo.

## License

MIT. See [LICENSE](LICENSE) and [THIRD_PARTY.md](THIRD_PARTY.md). Wingsuit uses no GPL or AGPL code, and never cua's optional AGPL perception extension.
