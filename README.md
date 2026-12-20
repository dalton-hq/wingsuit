<p align="center">
  <img src="docs/media/wingsuit-icon.png" width="80" height="80" alt="">
</p>

<h1 align="center">Wingsuit</h1>

<p align="center">
  <strong>Run AI agents side by side in your Mac apps.</strong><br>
  Say it or type it. Each agent gets a pointer. You keep yours.
</p>

<p align="center">
  <a href="https://github.com/dalton-hq/wingsuit/releases/download/v0.1.1/Wingsuit-0.1.1-macOS-arm64.zip"><strong>Download for Mac ↓</strong></a> ·
  <a href="#quick-start">Install</a> ·
  <a href="docs/demo/">Try both demos</a> ·
  <a href="#controls">Controls</a> ·
  <a href="#models-and-privacy">Privacy</a> ·
  <a href="docs/guide.md">Guide</a>
</p>

<a href="docs/demo/#design-night"><img src="docs/media/wingsuit-demo.gif" width="100%" alt="Agent A changes the venue, address and time in Chromium while agent B drafts a note to all 64 attendees in TextEdit."></a>

**You’re still working on your slides when the venue calls. The new room is across town.**

> We’re moving to The Foundry, 80 Water Street, at 7. Update the event page and draft a note to everyone coming. Leave it for me to send.

Watch the two pointers. While **A** changes the listing in Chromium, **B** writes the email in TextEdit. You can keep working on your slides. If you want to rewrite the opening line, click into the draft. B pauses and A keeps going.

### Launch morning

Four tickets came in while you were shipping. Which customers are stuck, and what can you tell them right now?

<a href="docs/demo/#launch-morning"><img src="docs/media/wingsuit-triage.gif" width="100%" alt="One agent flags expired sign-in links and PDF export crashes. The other turns an engineer’s notes into a status update explaining the PNG workaround."></a>

**A** flags the two bugs and leaves the feature requests alone. **B** turns a developer’s shorthand into an update that gives customers a workaround without promising a fix date.

Both clips are screen recordings of a development build using Gemini and Claude. Each started with one request. We used fictional data, added titles and cut wait time. [Try the same requests with the original files →](docs/demo/)

## Quick start

Wingsuit lives in the macOS menu bar. You can talk, type in the panel or use the CLI. Speech and models run locally by default. **No API key required.**

The v0.1.1 download and the recorded demos use countdowns. Builds from `main` use [automatic approval](docs/guide.md#automatic-approval-on-this-branch).

**[Download Wingsuit v0.1.1 for Apple silicon ↓](https://github.com/dalton-hq/wingsuit/releases/download/v0.1.1/Wingsuit-0.1.1-macOS-arm64.zip)** · [Release notes and checksum](https://github.com/dalton-hq/wingsuit/releases/tag/v0.1.1)

You’ll need **macOS 26 or later** and [Homebrew](https://brew.sh). The ZIP includes the app, CLI and both demos. Setup downloads the driver, speech tools and local models separately. Allow several gigabytes of free space. On larger Macs the download can exceed 20 GB.

1. Unzip the download. Quit any running copy of Wingsuit.
2. Double-click **Install Wingsuit.command**, review the plan and type **y**. Keep Terminal open until setup finishes.
3. Open **Wingsuit** from Applications. Grant [the four permissions](docs/permissions.md) in Setup, then quit and reopen Wingsuit. Choose your input under [Settings → Voice → Microphone](docs/guide.md#choose-a-microphone).
4. Hold <kbd>⌥ Space</kbd>, say **“Open example.com in Safari and tell me the page title”**, then release. You should hear or see **Example Domain**.

**First launch.** The app is ad-hoc signed and hasn’t been notarized by Apple. macOS may block the installer or the app. Review [Apple’s guidance](https://support.apple.com/en-us/102445) before deciding whether to open it. You can also build it yourself.

<details>
<summary><strong>Build from source</strong></summary>

Install Apple’s Command Line Tools with `xcode-select --install`. The commands below build `main`. To build the same version as the download, run `git switch --detach v0.1.1` after `cd wingsuit`.

```sh
git clone https://github.com/dalton-hq/wingsuit.git
cd wingsuit
./install.sh --local
```

The installer builds and signs Wingsuit on your Mac. Preview the steps with `./install.sh --local --dry-run`. Keep the clone for model management.

</details>

If setup stalls, run `~/.local/bin/wingsuit doctor` with the app open. See [installer options](docs/guide.md#quick-start) and [permission troubleshooting](docs/onboarding.md#if-something-asks-again).

**Updates.** If you’re on 0.1.0, [install 0.1.1](https://github.com/dalton-hq/wingsuit/releases/tag/v0.1.1) manually once. For future releases, choose **Check GitHub for Updates…** in the Wingsuit menu, then **Update and Restart**. [How updates work](docs/guide.md#update-wingsuit)

## What to ask for

Give independent jobs to different apps. When the second job needs an answer from the first, say so.

| When you’re… | Try asking… |
| --- | --- |
| Preparing a release | “In Safari, check the latest build on this page. Meanwhile, turn the bullets in my open TextEdit document into release notes.” |
| Getting ready for a call | “Find the last email from Jo in Mail. At the same time, open today’s agenda in Notes.” |
| Working across a table and a document | “Find the three overdue invoices in this table, then put their numbers and amounts in a new TextEdit document.” |

The same requests work from Terminal with the app open. Follow the agents in the panel or stop them there.

```sh
wingsuit do "Read the current Safari page and put its three main points in a new TextEdit document."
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

**This branch approves timed actions immediately.** Sending, deleting, paying and posting can happen without a countdown or spoken warning. Check the recipient, amount or file before asking. **Stop** cancels pending work and cannot undo an action already sent to an app. See [automatic approval](docs/guide.md#automatic-approval-on-this-branch) for details.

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
