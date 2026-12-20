<p align="center">
  <img src="docs/media/wingsuit-icon.png" width="88" height="88" alt="">
</p>

<h1 align="center">Wingsuit</h1>

<p align="center">
  <strong>Give your Mac a task. Keep using your mouse.</strong><br>
  Talk or type to agents that work in your apps in the background.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-26%2B-0a84ff" alt="macOS 26 or later">
  <img src="https://img.shields.io/badge/Apple%20silicon-arm64-555" alt="Apple silicon">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3fb950" alt="MIT license"></a>
  <a href="https://github.com/dalton-hq/wingsuit/actions/workflows/ci.yml"><img src="https://github.com/dalton-hq/wingsuit/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  <img src="docs/media/wingsuit-demo.gif" width="860" alt="Illustrated walkthrough of Wingsuit using Safari to fill in the blanks in a TextEdit document">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#try-it">Try it</a> ·
  <a href="#controls">Controls</a> ·
  <a href="#models-and-privacy">Models and privacy</a> ·
  <a href="docs/guide.md">Full guide</a>
</p>

Wingsuit is an open-source menu bar app for macOS. Hold <kbd>⌥ Space</kbd> and say **“Summarize this page in a new TextEdit document.”** Wingsuit reads the page in your browser, opens a document and types the summary while you keep working in another window.

You can give independent tasks to several agents at once. Each gets a letter, a color and its own on-screen pointer. Speech recognition and AI models run on your Mac by default. **No API key required.**

## Quick start

You'll need an **Apple silicon Mac running macOS 26 or later**, [Homebrew](https://brew.sh) and Apple's Command Line Tools (`xcode-select --install`).

```sh
git clone https://github.com/dalton-hq/wingsuit.git
cd wingsuit
./install.sh --local
```

The installer builds and signs Wingsuit on your Mac, installs the command-line tool and sets up Ollama. Model downloads take several gigabytes and depend on your Mac's memory. Preview the steps with `./install.sh --local --dry-run`. Keep the cloned folder for model management.

1. Open **Wingsuit** from Applications.
2. In **Setup**, grant [Microphone, Accessibility, Input Monitoring and Screen & System Audio Recording](docs/permissions.md) to Wingsuit. Relaunch the app once when you're done.
3. Hold <kbd>⌥ Space</kbd>, say **“Open example.com in Safari and tell me the page title”**, then release. Look for **Example Domain** in the answer.

If something's missing, run `wingsuit doctor` with the app open. If your shell can't find the command, use `~/.local/bin/wingsuit doctor`. See the [setup guide](docs/guide.md#quick-start) for installer options and [troubleshooting](docs/onboarding.md#if-something-asks-again) for permission prompts.

## Try it

**Try the [Alpine Rail demo](docs/demo/index.html) from your clone.** Open the included page in a browser, then ask Wingsuit to fill in the form. The pass uses fictional details. Everything on the page runs offline, and **Review ticket** only shows a preview.

```sh
open -a Safari docs/demo/index.html
wingsuit do "In Safari, fill in the Alpine Rail form from the pass on the left and click Review ticket."
```

You should see a ticket for Mara Keller on the 10:15 train to Lugano. Click **Reset** to try again.

### More requests

- **Read a table.** “Which three items on this page have the longest delivery times?”
- **Fill a form.** “Use the details in my TextEdit note to fill in this form. Leave it unsubmitted.”
- **Run two tasks.** “Write a haiku in a new TextEdit document and open Calculator.”
- **Find a control.** “Show me where to export this document as a PDF.”

You can also type in the Wingsuit panel or send a request from Terminal. With the app open, you can follow and stop command-line tasks in the same panel.

```sh
wingsuit do "Summarize the current Safari page in three bullets"
```

## Controls

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/panel-light.jpg">
        <img src="docs/media/panel-dark.jpg" alt="Agents panel showing Safari reading a window and Notes paused">
      </picture>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/ghost-cursors-light.png">
        <img src="docs/media/ghost-cursors-dark.png" alt="Agent pointers labeled Replying, Waiting for you and Done">
      </picture>
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/pill-confirm-light.png">
        <img src="docs/media/pill-confirm-dark.png" alt="Three-second countdown with a Stop button before sending a message">
      </picture>
      <picture>
        <source media="(prefers-color-scheme: light)" srcset="docs/media/pill-allow-light.png">
        <img src="docs/media/pill-allow-dark.png" alt="Wingsuit asking to borrow the mouse">
      </picture>
    </td>
  </tr>
</table>

| To do this | Use |
| --- | --- |
| Speak one request | Hold <kbd>⌥ Space</kbd> and release when finished |
| Start or end hands-free listening | Tap <kbd>⌥ Space</kbd> |
| Take over a window an agent is editing | Click or type in it to pause that agent |
| Stop one agent | Click **Stop** on its row |
| Stop all agents | Press <kbd>Esc</kbd> twice quickly |

**When the countdown ends, the action goes ahead.** By default, Wingsuit gives you three seconds to stop an action it recognizes as sending, deleting, paying or posting. Adjust the timer in **Settings → Safety**. Agents can miss a risky action, so supervise tasks that affect other people, money or important data.

Some controls only respond to a real mouse. Wingsuit asks before borrowing yours. You can decline.

## Models and privacy

**On this Mac** is the default under **Settings → Models → Runs on**. Apple transcribes speech on device. Ollama runs Qwen for planning and writing. The installer skips models that would use too much memory. For a canvas or unlabeled controls, check that **Sees the screen** has a vision model installed.

- **Web access.** In local mode, give Wingsuit the site address when asking it to open a page. Your browser still connects to that site using your existing session.
- **Window access.** By default, each agent captures only the window it's working in. **Settings → Safety → Never look at** excludes 1Password, Bitwarden, Keychain Access and Passwords. You can add other apps.
- **Local traces.** Wingsuit stores timings and short text on your Mac. Traces exclude audio and screenshots.
- **Cloud models.** Connect a [supported provider](docs/guide.md#models) such as Claude, OpenAI, Gemini or OpenRouter and approve **Cloud**. Your provider can receive your request, window text, relevant file contents and, when needed, a picture of the window. Provider charges may apply. Switching back to **On this Mac** withdraws consent.

<details>
<summary>See model settings</summary>
<br>
<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/media/settings-models-light.jpg">
  <img src="docs/media/settings-models-dark.jpg" width="700" alt="Settings for Fast, Think, Sees the screen, Backup and connected providers">
</picture>
</details>

## How it works

The [Swift app](shell/Sources) handles speech, shortcuts and overlays. It talks over a local Unix socket to the [Rust core](crates/core), which coordinates the agents. Each agent reads controls through macOS Accessibility, uses a window image when it needs visual context, then acts through [cua-driver](https://cua.ai/driver/). It reads the window again to check what changed.

Start with the [architecture guide](docs/architecture.md), the [agent loop](crates/pilot/src/drive.rs) or the [contributing guide](CONTRIBUTING.md). Please [report security issues privately](SECURITY.md).

[MIT license](LICENSE) · [Third-party software](THIRD_PARTY.md)
