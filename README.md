<p align="center">
  <img src="docs/media/wingsuit-icon.png" width="80" height="80" alt="">
</p>

<h1 align="center">Wingsuit</h1>

<p align="center">
  <strong>Run AI agents in different Mac apps at the same time.</strong>
</p>

<p align="center">
  <a href="https://github.com/dalton-hq/wingsuit/releases/latest/download/Wingsuit.dmg"><strong>Download for Mac ↓</strong></a> ·
  <a href="https://raw.githubusercontent.com/dalton-hq/wingsuit/main/docs/demo/Wingsuit-examples.zip">Get the demo files (ZIP)</a> ·
  <a href="#windows-preview">Windows preview</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="docs/guide.md">Guide</a>
</p>

<p align="center">
  Free and open source · Apple silicon · macOS 26+ · Notarized by Apple
</p>

The venue changed. **One agent updates the event page in Chromium. Another drafts an email to 64 guests in TextEdit.** Click into the draft to rewrite the opening line. The writer looks at the draft again before it goes on, and both agents keep working. Pause on an agent’s card holds that one.

**Local by default.** You can talk or type and run one task at a time without an API key. To split one request between agents as shown below, [connect a cloud model](#models-and-privacy).

<a href="docs/demo/#design-night"><img src="docs/media/wingsuit-demo.gif" width="100%" alt="Two Wingsuit pointers. One changes the venue to The Foundry, 80 Water Street, at 7 PM. The other drafts the same details in TextEdit."></a>

[Try the venue change](docs/demo/#design-night) · [See the support inbox example](#launch-morning)

*Selected moments from a development build using Gemini and Claude. We used fictional data, added titles and cut waiting time. No email was sent. The recording shows the two agents at work. You can try taking over the draft yourself.*

## Quick start

**[Download Wingsuit for Mac ↓](https://github.com/dalton-hq/wingsuit/releases/latest/download/Wingsuit.dmg)** · [Release notes and checksum](https://github.com/dalton-hq/wingsuit/releases/latest)

The download is signed with Developer ID. You don’t need Homebrew or Terminal.

1. Open **Wingsuit.dmg**. Drag **Wingsuit** onto **Applications**, then open it there.
2. In **Setup**, choose a local model and click **Download**. Keep the suggested model for everyday use, or try [Qwen 2B (experimental)](docs/research/2026-12-20-compact-model.md) for a smaller download of about 1.9 GB. It can miss steps or write in the wrong place. Wingsuit reuses installed models. You can switch models or providers in **Settings → Models**.
3. Grant the [four permissions](docs/permissions.md) and relaunch when prompted. You can [pick a microphone](docs/guide.md#choose-a-microphone) just for Wingsuit.

**Wingsuit [acts immediately](docs/guide.md#automatic-approval-on-this-branch), including sends, purchases and deletes.** Press **Esc twice** to stop pending work. This can’t undo a completed action.

Click Wingsuit in the Dock and type **“Open example.com in Safari and tell me the page title”** or hold <kbd>⌥ Space</kbd> while you say it. Look for **Example Domain**. Use the menu bar icon to reopen Settings or Setup.

**Upgrading from 0.1.4 or earlier?** Choose **Check for Updates…** in the Wingsuit menu. If you’re on 0.1.0, install the disk image manually. Starting with 0.1.5, Wingsuit uses a new [signing identity](docs/onboarding.md#why-rebuilds-stop-asking). If macOS asks for access again, open **Setup…** to review permissions.

<details>
<summary><strong>Build from source</strong></summary>

Source builds use [Homebrew](https://brew.sh) and Apple’s Command Line Tools (`xcode-select --install`). To build a specific release, check out its [tag](https://github.com/dalton-hq/wingsuit/releases) after `cd wingsuit`.

```sh
git clone https://github.com/dalton-hq/wingsuit.git
cd wingsuit
./install.sh --local
```

The installer builds and signs Wingsuit on your Mac. Preview the steps with `./install.sh --local --dry-run`. Keep the clone for model management.

</details>

If setup stalls, reopen **Setup…** in the menu bar. See [model setup](docs/guide.md#quick-start) and [permission troubleshooting](docs/onboarding.md#if-something-asks-again).

**Updates.** Choose **Check for Updates…** in the Wingsuit menu, then **Update and Restart**. If you’re on 0.1.0, quit Wingsuit and install the download above once. [How updates work](docs/guide.md#update-wingsuit)

## Windows preview

Download [Wingsuit-Setup-x64.exe](https://github.com/dalton-hq/wingsuit/releases/latest/download/Wingsuit-Setup-x64.exe). The installer is unsigned, so Windows may show a publisher warning.

1. On Windows 10 or 11 x64, run the installer. It installs for your account and adds Wingsuit to Start. The .NET runtime is included.
2. Open Wingsuit and choose **Get Ollama for Windows**. Install and open Ollama, then return to Wingsuit and choose **Download Qwen3 4B** or refresh to use an existing model.
3. Open Calculator in Standard mode. Refresh the window list, select Calculator, type “Click the seven button once” and choose **Run task**. Check the proposed button before approving.

The preview sends your task and accessible control labels from one selected window to Ollama on this PC. Use a local model and avoid sensitive windows. It can read labels, invoke buttons and replace entire editable values where the app supports Windows UI Automation. Each change requires confirmation. **Stop** cancels pending work. It cannot undo an action. Voice, parallel agents and automatic updates remain Mac-only. Uninstall via Windows Settings → Apps. Ollama and its models are managed separately.

## What to ask for

### Launch morning

Four tickets came in overnight. Two people are blocked. One agent flags the broken sign-in links and PDF exports in Chromium. The other turns the engineer’s notes into a short workaround in TextEdit.

<a href="docs/demo/#launch-morning"><img src="docs/media/wingsuit-triage.gif" width="100%" alt="The support inbox shows two urgent tickets. The draft tells Mac users they can export a PNG while PDF export is broken."></a>

[Try the support inbox](docs/demo/#launch-morning) · *Selected moments from the same cloud setup, with fictional tickets and waits removed. Nothing was published.*

### More examples

With a cloud model, give independent jobs to different apps. With the default local model, ask for one job at a time. When a step depends on an earlier result, say so.

| When you’re… | Try asking… |
| --- | --- |
| Preparing a release | “In Safari, check the latest build on this page. Meanwhile, turn the bullets in my open TextEdit document into release notes.” |
| Getting ready for a call | “Find the last email from Jo in Mail. At the same time, open today’s agenda in Notes.” |
| Working across a table and a document | “Find the three overdue invoices in this table, then put their numbers and amounts in a new TextEdit document.” |

The same requests work from Terminal with the app open. Follow the agents in the panel or stop them there.

```sh
wingsuit do "Read the current Safari page and put its three main points in a new TextEdit document."
```

### From Claude Code

Let Claude Code hand the steps in your other Mac apps to Wingsuit. Add it once in Terminal:

```sh
claude mcp add --scope user wingsuit -- /Applications/Wingsuit.app/Contents/MacOS/wingsuit-core mcp
```

Keep Wingsuit open, start a new Claude Code session and ask for it by name:

> Use wingsuit to turn the bullets in my open TextEdit document into release notes.

By default, Claude Code asks before it first uses the tool. After you allow it, Wingsuit [acts immediately](docs/guide.md#automatic-approval-on-this-branch), including sends and deletes. You can follow the agents in the panel, and **Esc twice** still stops them. Splitting one request between several agents needs a [cloud model](#models-and-privacy).

To remove it, run `claude mcp remove --scope user wingsuit`. Other MCP clients can start the same server with that full path followed by `mcp`.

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
| Keep working while agents run | Click, type and scroll as usual. An agent looks at a window you used again before it acts there |
| Pause one agent | Click **Pause** on its row, then **Resume** |
| Stop one agent | Click **Stop** on its row |
| Stop all agents | Press <kbd>Esc</kbd> twice quickly |

**Wingsuit approves timed actions immediately.** Sending, deleting, paying and posting can happen without a countdown or spoken warning. Check the recipient, amount or file before asking. **Stop** cancels pending work and cannot undo an action already sent to an app. See [automatic approval](docs/guide.md#automatic-approval-on-this-branch) for details.

Wingsuit tries background actions first. Starting in **0.1.6**, turn on [**Settings → Safety → Always allow mouse and keyboard**](docs/guide.md#automatic-approval-on-this-branch) to let Wingsuit bring apps forward, click and type when needed without asking each time. The switch is off by default. If you’re on 0.1.5, choose **Check for Updates…** in the Wingsuit menu.

## Models and privacy

**On this Mac** is the default under **Settings → Models → Runs on**. Apple transcribes speech on device. The downloaded app uses a single Qwen vision model for planning, writing and reading the screen on a fresh install. It preserves existing model choices. Hold-to-talk, tap-to-talk and typing work without extra services. **Always** listening needs a [separate picker](docs/guide.md#build-from-source).

- **Web access.** In local mode, give Wingsuit the site address when asking it to open a page. Your browser still connects to that site using your existing session.
- **Window access.** By default, each agent captures only the window it's working in. **Settings → Privacy → Never look at** excludes 1Password, Bitwarden, Keychain Access and Passwords. You can add other apps.
- **Local traces.** Wingsuit stores timings and short text on your Mac. Traces exclude audio and screenshots.
- **Cloud models.** Connect a [supported provider](docs/guide.md#models) such as Claude, OpenAI, Gemini or OpenRouter and approve **Cloud**. Your provider can receive your request, window text, relevant file contents and, when needed, a picture of the window. If a model fails, Wingsuit may send the same data to another approved provider. Provider charges may apply. Switching back to **On this Mac** withdraws consent.

<details>
<summary>See model settings</summary>
<br>
<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/media/settings-models-light.jpg">
  <img src="docs/media/settings-models-dark.jpg" width="700" alt="Settings for Fast, Think, Sees the screen, Backup and connected providers">
</picture>
</details>

## Benchmarks

[Explore 531 benchmark cases](benchmarks/) across speech, intent, interface actions and multi-step Mac tasks. [Download the JSONL index](benchmarks/cases.jsonl?raw=1) or [run the evaluation suites](evals/README.md).

## How it works

The [Swift app](shell/Sources) handles speech, shortcuts and overlays. It talks over a local Unix socket to the [Rust core](crates/core), which coordinates the agents. Each agent reads controls through macOS Accessibility, uses a window image when it needs visual context, then acts through [cua-driver](https://cua.ai/driver/). It reads the window again to check what changed.

Start with the [architecture guide](docs/architecture.md), the [agent loop](crates/pilot/src/drive.rs) or the [contributing guide](CONTRIBUTING.md). Please [report security issues privately](SECURITY.md).

[MIT license](LICENSE) · [Third-party software](THIRD_PARTY.md)
