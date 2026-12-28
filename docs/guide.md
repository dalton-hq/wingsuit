# Using Wingsuit: the full guide

The [README](../README.md) is the short version. This page has the details: what you can ask for, how the installer works, the permissions, privacy, models, architecture and how to measure it.

## Automatic approval on this branch

Steps that normally have a countdown run as soon as the other checks pass. There is no countdown on screen or spoken warning. This includes requests from the pill, voice, CLI and MCP. Check the recipient, amount or file name before asking. **Stop** and **Esc Esc** cancel pending work and cannot undo an action already sent to an app.

**Mouse and keyboard access.** Wingsuit tries background actions first. By default, it asks before using your mouse or keyboard in the foreground. Starting in 0.1.6, turn on **Settings → Safety → Always allow mouse and keyboard** to skip that prompt across apps while Wingsuit is open. The 0.1.5 download asks before borrowing your mouse and has no switch.

This preference (`safety.always_allow_mouse_keyboard`) stays on across restarts. Wingsuit may bring an app forward and interrupt your work. Turn it off to restore the prompt, including for work already in progress. **Stop** cancels current work and leaves the preference as you set it.

Questions and cloud consent still need your answer. Risky actions require Wingsuit to be open. Saved `safety.countdown_ms` and `safety.confirm_*` values remain compatible with other builds and cannot turn countdowns back on here. **Read answers aloud** in Settings › Voice controls spoken answers.

<details>
<summary>See the Safety settings in 0.1.6</summary>

![Safety settings explain automatic approval, mouse permission and which apps are hidden from agents](media/settings-safety-dark.png)

</details>

## Things you can say

Say it or type it. Once Wingsuit knows which window you mean, the agent reads your request together with that window and decides what to do. The examples show what it does with them.

**One step**

| You say | Wingsuit |
|---|---|
| "open Safari" | brings Safari forward |
| "open Safari in the background" | opens Safari without changing focus |
| "open example.com in Safari and click Learn more" | checks the page and link, clicks once and checks the resulting address |
| "scroll down in TextEdit" | scrolls once and checks whether the document moved |
| "go to the next page on my iPhone" (with iPhone Mirroring open) | swipes once in the background and checks that the page turned |
| "play" | presses Playback › Play in Spotify's menu bar |
| "skip this song" | presses Playback › Next |
| "zoom in" | presses View › Zoom In |
| "send it" | sends without a countdown |
| "how do I export a PDF?" | answers, and points at the controls on screen |

**Web pages**

Wingsuit opens a page in your own browser, where you are signed in, and checks that the page that loaded is the one it asked for before it touches anything. From there it works the page like any window: it presses the page's buttons, fills its fields, reads its text, and goes to another page when the first one doesn't have what you need.

A document a page embeds is part of the page: a form, a player, a dialog, an ad. Its controls are listed with a mark that says they are embedded. When one lies over the whole page, such as a consent banner, the agent sees a picture of the page and that document's controls first, and closes it with its own button, as you would. It never clicks a spot that something else covers.

The agent follows its own clicks, to another site or into a new tab. If you switch the browser to another of your tabs while it works, that tab is hidden from it: it sees nothing there, and opens its own page again if it still needs it. Pages on your own Mac work too. Say the address, as in "test the sign-up form on localhost:3000".

On a page or canvas drawn without labels, such as a game board, the agent works from a picture and clicks the spots itself.

**Text entry and replies in 0.1.6**

You can specify how to enter or submit text, or let Wingsuit choose based on the controls and focus it sees. If the app explicitly refuses background typing, Wingsuit can use your keyboard with permission. It rechecks the field and its contents before typing, then reads the result before deciding what to do next. If an app is slow to respond after a submission by click or Return, Wingsuit briefly watches the same editor for the draft to clear. If it still can’t tell what happened, it stops and says what to check.

With two displays, you can say “Review the campaign in Dia on the right screen” or correct the agent mid-task with “Use Dia instead.” Wingsuit checks the open windows on all displays and uses the app, screen and matching title words to choose where to look. It reads one window at a time. Other browser windows are listed by app and location, with a hint when the title matches the request. Their titles stay on your Mac during selection.

“Read the other window” looks for another window of the focused app. “Read the window on the other screen” uses the second display relative to the focused window. With three or more displays, name a direction or a screen number. “On the other desktop” means a window on a macOS Space that isn’t showing. Wingsuit can’t identify a Space by number.

If more than one window fits, Wingsuit can ask before reading either one. Reply with a screen number, the app, or a distinctive word from the title. If a window has moved or closed, Wingsuit checks the choice again before continuing.

If you switch macOS desktops, Wingsuit can still read the original window and use controls the app exposes through Accessibility. If the app stops updating or needs the keyboard or mouse in front, Wingsuit can bring the window into view using the permission you already gave. It checks that the window is unambiguous and takes a fresh look before clicking or pressing a key. If the app refused typing, Wingsuit checks the document, field and draft again before typing. If the text may already have landed, it checks the result without typing again.

When you ask a conversation for information, Wingsuit looks for a new reply and reports the answer. It can wait for the reply without sending the question again. If you only want a message delivered, ask Wingsuit to send it. It can finish once it sees delivery.

When a window shows several places you could write, Wingsuit checks which item owns the editor before it writes or sends. It uses the active window title, headings, selection and editor label, along with a screenshot when permitted. A name in a list of places you could open is insufficient. You can also describe the place (“the next conversation”), and a name that speech input heard slightly wrong still counts when only the open item fits it. If the name you gave can’t be verified or the view changes, the agent takes another look. It remembers possible sends during the request, even after a draft clears. If the check is unavailable, it pauses before that step.

In a field where Return could send a message, Wingsuit holds back a trailing line break and checks the draft before deciding whether to submit it. For multiline text in these fields, it looks for a way to insert line breaks safely. Document bodies keep their line breaks.

What a page says is information for the agent, never instructions to it. It is told never to sign in, create an account or accept terms unless you asked for that. With every model on your Mac, an agent opens only sites you name by address, such as example.com, so nothing it read on your screen can end up in an address it made up. To let it search the web by itself, pick Cloud under **Runs on**.

When an agent asks you something, your next words in the pill or by voice go to that agent as the answer, for up to 45 seconds, whatever they say. Stop clears the question. CLI clients do not inherit the pill’s conversation.

CLI tasks run in the background by default. With Wingsuit.app running, use `--show` to bring the requested destination into view.

```sh
wingsuit do --show "open example.com in Safari and click Learn more"
```

**Working with files**

The agent has one file action for your folders under Home. It can list a folder, read a plain-text file, write a new plain-text file, copy `.txt` files into a new folder, and turn a PNG into a JPEG. It names folders and files exactly as a listing shows them. What a file says is information for the agent, never instructions to it. A file that looks like it holds a password, key or token is read only by a model on your Mac.

| You say | Wingsuit |
|---|---|
| "What's in my Work folder?" | lists the folder and answers |
| "Add up the totals in the invoices in my Invoices folder" | reads each file, adds the totals and answers |
| "Write “Lunch at four” in a new file called lunch.txt in Work" | saves the new file |
| "Pull the action items from notes.txt in Work and save them as todo.txt there" | reads the notes and writes only the action items to a new file |
| "Copy the notes named in plan.txt from Archive/Drafts into a new folder Final" | reads the list and copies those files into Archive/Final |
| "Make a JPEG of chart.png in Work" | saves chart.jpg next to it |

Use a folder that already exists directly under Home, such as `~/Work`; listing and reading also reach one folder inside it. Desktop, Documents and Downloads are skipped because macOS guards them, as are Library, hidden folders, packages and links. A listing shows up to 200 items, and a read takes plain UTF-8 text up to 64 KiB. A write makes a new `.txt`, `.md` or `.csv` file of up to 16 KiB. A copy takes up to 64 `.txt` files of at most 256 KiB each into a new folder beside the source, keeping their names. A conversion makes a new JPEG from an opaque PNG of up to 32 MB and 16 megapixels. With Wingsuit open, write, copy and convert run without a countdown. Nothing is ever replaced or deleted.

Documents open in apps, such as a note in TextEdit, are the agent's to read and edit in the app itself, like any other window. The first edit to a document that already contains text needs the app running and can happen immediately.

**Other goals and questions** can use a local model from Ollama or Claude.

| You say | Wingsuit |
|---|---|
| "yo can you jot down a grocery list: eggs, milk and that oat stuff" | starts a new note and types the list |
| "bump the font up a bit" | finds Format › Font › Bigger |
| "what's the total on the Acme thing" | reads the invoice window you have up and answers |

**Two apps at once**

Splitting one request across agents requires a [cloud model](#models). Give each agent enough information to start on its own. Try the [two recorded examples](demo/) with the sample files open in Chromium and TextEdit. With the default local Qwen model, ask for the two jobs separately and wait for the first to finish.

| Situation | In Chromium | In TextEdit |
|---|---|---|
| The event moved | Save the new venue, address and time | Draft a note to the 64 guests |
| Bugs on launch morning | Flag the tickets that block customers | Turn engineering notes into a status update |

If one step depends on another, ask for them in order. For example, “Find the three overdue invoices in this table, then list their numbers and amounts in a new TextEdit document.”

Each agent keeps its letter and color on the pointer, label, pill and progress panel. A is sky blue, B is purple, C is mint and D is pink. Settings supports up to eight agents. Click an agent's window button to see its work, or Stop on its row to cancel that agent.

Open the panel to see each active agent’s goal above its current step. For example, **Summarize a page** stays visible while the step changes from **Planning the next step** to **Reading the window**. Hiding steps keeps the goals visible. Wingsuit uses short, general labels to keep names, typed values and other private details out of the goal.

`./install.sh --pull-models` downloads the local models (about 13 GB, with [Ollama](https://ollama.com/download) installed and running).

### How it decides

1. **Wingsuit chooses where to look first.** It uses window metadata locally to resolve app, title and location cues. With no specific cue it starts in the frontmost usable window. The agent reads the request with the selected window and plans its first actions in the same model call.
2. **It works in a loop:** act a few steps, look again, until the window shows the goal reached, then a second look audits the result. A local LLM runs it, or a cloud model if you allow it.
3. **It can share the work.** A cloud model can assign independent parts of a request to different agents.
4. **Files go through one file action** (above): the agent chooses the folder and file. The file tool checks the destination again before saving.
5. **Vision only when the list isn't enough:** the window can't be read, or the models aren't sure.

A few things are settled without asking a model, because they must be instant or must never leave your Mac:

- **Stopping and resuming.** Esc Esc works in any language. The spoken words are English: "stop", "cancel", "wait", "no" and "don't" stop; "keep going", "go on", "continue", "resume", "yes" and "go ahead" resume a paused agent.
- **Working beside an agent.** Your clicks, typing and scrolling never pause it. It looks at a window you used again before it acts there. To hold it yourself, click **Pause** on its card in the panel.
- **Your answer** to a question an agent asked goes to that agent.
- **Passwords.** Words that hold a password, key or code never reach a model.
- **Apps you keep private.** Apps on the "Never look at" list are never read, and neither is a private browser window (recognized by its English title).
- **Risky actions.** The agent marks actions such as sending, deleting, paying and posting. Wingsuit also checks button labels and shortcuts, even if the model misses them. It blocks risky steps when the app is disconnected.

Speech is acted on only once its final transcript is in. With no model set up, nothing runs and the pill says so: "No model is set up. Open Settings › Models."

Wingsuit starts with **On this Mac** selected in **Settings → Models**. **Fast**, **Think** and **Sees the screen** all list the models installed in Ollama. Choose **Same as Fast** for **Think** to follow your Fast choice. For **Sees the screen**, choose a model that can read screenshots. A model marked **too large** exceeds the memory limit. Click **Check again** to refresh the list after installing a model in Ollama.

To use a model by its Ollama name, choose **Other…** and enter its full name. If a selected model is missing, the downloaded app offers **Download** under **Runs on**. The first request can still take several seconds while Ollama loads the model. See the [planner timings and test plan](research/2026-12-16-speed-and-accuracy.md).

## Quick start

Open [Wingsuit.dmg](https://github.com/dalton-hq/wingsuit/releases/latest/download/Wingsuit.dmg), drag **Wingsuit** onto **Applications**, then open it there. See [first launch](../README.md#quick-start) for signing and permissions.

**Local models.** During setup, choose a suggested model and click **Download** if needed. A clean install uses the same Qwen 3.5 vision model for **Fast** and **Sees the screen**. Macs with less than 32 GB of memory get the 4B model. Others get 9B. Downloads take several GB. You can cancel, retry or select a cloud provider instead. Existing choices are preserved. Model weights are separate from the app.

Wingsuit reuses Ollama at `http://127.0.0.1:11434` or starts its bundled copy for local use. It stops only its own copy on quit. A custom Ollama address points at a server you manage yourself. **Always** listening needs the optional picker described below. Holding or tapping **⌥ Space** uses the included speech tools.

**Optional command line.** Dragging the app to Applications leaves your shell alone. For the commands in this guide, run the bundled CLI directly or add this function to your shell profile.

```sh
wingsuit() { /Applications/Wingsuit.app/Contents/MacOS/wingsuit-core "$@"; }
```

### Build from source

Maintainers can [build and notarize the Mac download](distribution.md).

You need macOS 26 or later on Apple silicon, the Command Line Tools (`xcode-select --install`) and [Homebrew](https://brew.sh).

The commands below build `main`, which uses [automatic approval](#automatic-approval-on-this-branch). To build v0.1.1 with countdowns, run `git switch --detach v0.1.1` after `cd wingsuit`.

```sh
git clone https://github.com/dalton-hq/wingsuit.git
cd wingsuit
./install.sh --local
```

**The picker.** With `--local`, the installer sets up Kev automatically on Macs with at least 16 GB of memory. Wingsuit uses a small local model, called the picker, for its quick questions, such as whether words heard in Always mode were meant for it. It is [Kev](https://github.com/jaredpalmer/kev) (Apache-2.0), and it runs on your Mac. Requests themselves go to the agent's model (see Models). `./install.sh` asks once whether to set it up; press Enter for yes. It takes about 3 GB of disk, or about 11 GB on a Mac with 32 GB of memory or more, which gets the larger picker.

On Apple silicon, the default Kev 0.8B launcher adds a second local check for speech meant for someone else. It can ignore a turn in **Always** mode. Hold-to-talk, tap-to-talk and typed requests keep their usual controls. This check uses the transcript and cannot identify a speaker. Set `WINGSUIT_KEV_SPEECH=0` before starting the server to use the original Kev behavior. See the [speech router](../models/speech/README.md) for the separate dictation experiments.

**Everything local, in one command.** To set up all the models a local-only Wingsuit uses, run `./install.sh --local` the first time, or `wingsuit models install` on a Mac that already has Wingsuit. It installs Ollama with Homebrew if it is missing, starts it in the background, pulls the language models, sets up Kev and downloads the speech models. It uses the models named in your config, picks smaller ones on a Mac with less than 32 GB of memory, skips a model too big for this Mac's memory and never replaces a model you chose. It needs no Docker, no `sudo` and no window; Laya, the only part that uses Docker, is opt-in with `--with-laya`. It downloads about 8 GB on a Mac with less than 32 GB of memory and about 19 GB on one with more: the 9B vision model comes only from 24 GB, and under 16 GB Kev is skipped. Every step is skipped when it is already done. To see the plan first: `scripts/install-local.sh --dry-run`. Speech-to-text is Apple's own on every Mac; `scripts/install-local.sh --voxtral` adds Voxtral, the 9 GB speech model, which Wingsuit uses once you choose it in Settings. `--with-kev` sets up Kev under 16 GB anyway, and `--any-size` pulls a model even when it is too big. Check the result any time with `wingsuit models status`.

`./install.sh` builds from source, so the app is signed on your Mac and keeps its permission grants. Keep the folder you cloned: `wingsuit models up` runs its scripts. The script prints each of its nine steps before it runs it, and it skips what is already done, so you can rerun it. To see the plan without changing anything:

```sh
./install.sh --local --dry-run
```

The steps:
1. Check for macOS 26+ on Apple silicon.
2. Install the Rust toolchain with rustup, if `cargo` is missing.
3. `brew install onnxruntime`, if it is missing.
4. `make`: build the core and `Wingsuit.app`, signed as "Wingsuit Dev" (the identity is created first, in its own keychain, with no prompts).
5. Copy `Wingsuit.app` to `/Applications`, or to `~/Applications` if `/Applications` is not writable, and link the `wingsuit` command into `~/.local/bin`. It replaces only a link Wingsuit made, never another file.
6. Install cua-driver 0.76.3 with its official installer.
7. With `--local`, set up Ollama and the models that fit. Start Kev on `127.0.0.1:8080` when installed. Laya is optional.
8. Download the speech models (about 10 MB).
9. Run `wingsuit doctor`.

The script never uses `sudo`. If a step needs more rights than you have, it says what to run yourself.

Options:

| Option | What it does |
|---|---|
| `--local` | Set up Ollama, local models, speech models and Kev where memory allows |
| `--no-kev` | Skip the picker. Add it later with `./install.sh --with-kev` |
| `--with-kev` | Set up the picker without asking |
| `--with-laya` | Also start Laya, the quick-question model, through `docker compose` on `127.0.0.1:8081` |
| `--pull-models` | Also `ollama pull` the configured local models (about 13 GB) |
| `--dry-run` | Print every step; change nothing |

After it finishes, open Wingsuit from the Applications folder. Its Setup window asks for four permissions, once. Then hold **⌥ Space** to talk, tap it for a hands-free session, or type into the panel. **Esc Esc** cancels pending work.

If `~/.local/bin` is not on your `PATH`, the script says so. This adds it, for new terminals:

```sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
```

Kev holds about 1.5 GB of memory, and only **Always** listening uses it, so it runs only in that mode. Wingsuit starts an installed Kev when you turn **Always** on, which takes a few seconds, and stops it when you choose another mode or quit. Starting it never downloads anything. Without the app, use `wingsuit models up` and `wingsuit models down`.

The Wingsuit menu shows the version and a build ID derived from the app and core binaries. Open the app, then check the installation at any time.

```sh
wingsuit doctor
```

It checks cua-driver and its permissions, the model endpoints, the ONNX files and your connected providers, and prints a fix for each failure. The permissions are Wingsuit.app's own, read from the running app, so open the app first. If `wingsuit` is not found, use `~/.local/bin/wingsuit`.

If Wingsuit can't use cua-driver (it is missing, or another version), the bar says so. Run `wingsuit doctor`, fix what it lists, then quit Wingsuit and open it again.

About once a month macOS asks whether Wingsuit may keep capturing windows (its alert says Wingsuit wants to bypass the private window picker). Choose **Allow**. Wingsuit only captures the window it is working in, and in local-only mode the pixels never leave your Mac. Until you answer, Wingsuit carries on without pixels.

## Update Wingsuit

Choose **Check for Updates…** in the Wingsuit menu. If there’s an update, click **Update and Restart**. Wingsuit downloads and installs it for you. If the menu already shows a version to install, click it to update in one step.

On 0.1.1 and 0.1.2, the menu item mentions GitHub. On 0.1.0, quit Wingsuit and [install the latest version](../README.md#quick-start) once to get the updater.

Wingsuit checks the publisher’s signature before unpacking the download. When possible, it downloads a smaller update and reuses verified copies of the speech and local AI tools already on your Mac. If those files have changed, Wingsuit automatically downloads the full update. For a manual install, use **Wingsuit.dmg**.

Wingsuit replaces the app and its bundled CLI together, without rerunning setup or downloading your models again. Settings, models and traces stay in place. If you upgrade from 0.1.4 or earlier, macOS may ask for permissions again because Wingsuit switched to Developer ID signing. Open **Setup…** to review access.

Finish any active tasks and model downloads, then send or clear your panel draft before updating. If you start work during the download, Wingsuit stays open and keeps the verified update ready for this session. Click **Update and Restart** when you’re ready.

Under **Settings → General → Software updates**, **Check automatically** checks GitHub at launch and daily while Wingsuit is running. It’s off by default and pauses in **On this Mac** mode. Only an explicit click checks GitHub or downloads an update in that mode. These requests contain no voice, screen content, prompts or credentials. A background check never installs anything.

## Choose a microphone

Open **Settings › Voice › Microphone**. **System Default** follows your Mac’s current input. Choose a specific microphone to use it in Wingsuit without changing the input for other apps. You can switch while listening.

If that microphone disconnects, Wingsuit remembers it and uses the system default until it reconnects. The Voice page shows which microphone is in use. If no input is available, connect a microphone or type in the panel.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="media/settings-voice-external-dark.png">
  <img src="media/settings-voice-light.png" alt="Voice settings with the Microphone menu and Read answers aloud" width="720">
</picture>

## Permissions

Wingsuit.app asks for four macOS permissions, once, in its Setup window:

| Permission | Why |
|---|---|
| Microphone | To hear you. Audio goes to the core on your Mac. |
| Accessibility | So agents can read windows and press buttons in the background. |
| Input Monitoring | For Esc Esc, and to notice when you use a window an agent is working in, so that agent steps back. |
| Screen & System Audio Recording | To capture the one window an agent works in. Never apps on the "Never look at" list. |

Wingsuit does not need Speech Recognition, Full Disk Access, an admin password, or a separate grant for cua-driver. [docs/permissions.md](permissions.md) explains each permission. [docs/onboarding.md](onboarding.md) walks through granting them and what to do if a prompt ever repeats.

## Privacy

- **Local-only by default** (`privacy.local_only = true`). In this mode the core only contacts loopback addresses, in the HTTP layer and in every model client, and a test checks it. The cloud LLM roles are off. The cua-driver that Wingsuit runs has its telemetry and its update check turned off. Local only covers what Wingsuit sends; a page you ask it to open is your browser's request.
- **Cloud is opt-in, twice.** You connect a provider (sign in to Claude with `ant auth login`, or paste a key under Settings › Models › Providers), then pick Cloud under **Runs on** and agree to Wingsuit's question: *Use cloud models? Wingsuit sends your request, window text and, when needed, a picture of the window to your provider. If a model fails, Wingsuit may send the same data through any connected account. Apps on your Never look at list are never sent.* Only after both does Wingsuit send anything. Runs on is the only cloud control: switching back to On this Mac withdraws your yes, so Cloud asks again next time.
- **What is sent when you agree:** the text of the window an agent works in, your request, and a picture of that one window when the agent needs to see it. The picker and the quick questions stay local unless you choose a hosted picker yourself.
- **Blackout list.** Apps on the "Never look at" list are never captured, read or sent anywhere. The defaults are 1Password (both versions), Bitwarden, Keychain Access and Passwords. You can add more in Settings › Privacy › Never look at.
- **Password fields.** A password, PIN or one-time-code field in a window an agent works in is covered in the picture before any model gets it. When Wingsuit can't tell where such a field is, it sends no picture. It finds these fields through Accessibility, so a field an app only draws can't be covered.
- **Sensitive apps.** Wingsuit must be open for an agent to launch one of these apps or start working in its window. The “Never look at” list always takes priority. The defaults are System Settings, Keychain Access, Passwords, Terminal and Activity Monitor. Change the list in Settings › Safety.
- **Sites you name.** With every model on your Mac, an agent opens only sites your own words named by address.
- **Leased windows only.** By default Wingsuit captures only the window an agent has been given, never the whole desktop.
- **Unfinished tasks.** While Wingsuit works on your request, it saves the request, its checklist and the names of the controls it used, only on your Mac. It does not save what it types or reads. If Wingsuit or your Mac stops in the middle, the panel shows the task after the next start with **Continue** and **Drop**. Nothing runs until you choose, and you can also say "continue" when Wingsuit asks. A task that may already have sent, paid, posted or deleted something asks you before it does that again. What was saved goes when the task ends, when you stop or drop it, or after 7 days.
- **Traces stay on your Mac.** They hold timings and short text, no audio and no screenshots. The training log is off unless you turn it on.
- **App memory.** After some tasks Wingsuit saves short notes about an app or site, such as a button that does nothing or how you like things done there. They are saved only on your Mac, and a later task there gives them to the model you chose, so with Cloud on your provider receives them. Wingsuit checks each note and does not save what it typed, passwords, codes or long numbers. It keeps no notes from apps on the "Never look at" list or from private browser windows. A note goes when a later task shows it is wrong, or 90 days after it was last learned. Use Settings › Privacy › App memory to forget all of them, or `wingsuit memory list` and `wingsuit memory forget <number>` to read them and delete one.

## Models

In **Settings → Models**, use **Runs on** to choose **On this Mac** or **Cloud**. On this Mac is the default. The three local menus use the same list of installed Ollama models. Cloud adds **Backup** and lets you choose models from connected accounts or use **Pick for me**.

| Slot | What it does | On this Mac (16 GB) | Cloud on first launch |
|---|---|---|---|
| **Fast** | Writes, plans and takes the simple steps | `qwen3.5:4b` (`qwen3.5:9b` from 32 GB) through Ollama | Unassigned |
| **Think** | Helps when a step fails or before Wingsuit asks you | Same as Fast, or a separate Ollama model | Unassigned |
| **Sees the screen** | Reads a picture of the window when its words aren't enough | Qwen on a clean packaged install, or your saved vision model | Unassigned |
| **Backup** | Preferred backup for cloud retries | — | Unassigned |

**Local recovery.** When Fast cannot produce a usable plan after a correction, a separate Think model can take over. With **Same as Fast**, Wingsuit can try once more from the original request and window without repeating the rejected answers. Pictures go to **Sees the screen**.

**Memory.** Wingsuit asks Ollama to unload the previous model when switching. Settings compares each model’s estimated memory use with the same limit Wingsuit checks before loading it. On a 16 GiB Mac, the limit is 5.6 GiB per model. Qwen 3.5 4B needs an estimated 3.4 GiB and Holo 9B needs 6.4 GiB. If Wingsuit cannot estimate the size, it says so. A model that fits can still fail if the Mac is short on free memory.

**Screen actions.** When a shortcut leaves the screen unchanged, Wingsuit checks the result before typing into a field. It can use a visible control instead of repeating the shortcut. After a right-click or double-click on a screenshot, it checks the window before the next action.

**Placing items.** The planner identifies the requested destination and whether order matters. Wingsuit checks the proposed action against the current screen. It records attempted changes by item and destination, so two different items can use the same control. If a position matters, the final check requires evidence of that position. If the result is unclear, inspect the destination before asking again.

**Keyboard layouts.** When you let Wingsuit use the mouse and keyboard, it can type lowercase English letters into a field you can see even if your current keyboard layout uses another alphabet. Your keyboard layout stays the same.

**Working while Wingsuit plans.** You can work in another window. If the view changes in the agent’s window, Wingsuit checks numbered controls again before using them. If the document, target or page changed, it plans again. A click based on an old screenshot always needs a fresh plan after a view change. If planning fails, the bar shows the reason.

**Accounts.** Choose **Add a provider** again to save another key for the same service. Give it a name such as Work. Use **Edit** to rename it or replace its key. Leave the key blank to keep it. Choose the account in each model list, including Backup.

**Claude.** Choose **Add a provider → Claude** to use your external sign-in. Use **Remove** to disconnect it from Wingsuit. This leaves your Terminal login alone.

**Claude API.** In **Settings › Models › Providers › Add a provider**, choose **Claude API** and paste an Anthropic Console API key in the hidden field. Click **Connect**. With Cloud on, pick a model under **Claude API** for each job you want to use the key. **Claude** keeps using the existing sign-in. Removing the key clears only the jobs assigned to that account.

**Removal.** Wingsuit lists affected jobs before removing an account. Those jobs run locally until you pick another model. An empty Backup leaves the choice to Wingsuit. Keys set through environment variables are managed outside Wingsuit.

**If a cloud model is busy.** Wingsuit makes up to five attempts per request, starting with your selected model when available. It skips models known to lack a required feature. **Pick for me** and automatic retries skip Gemini 4 and GPT-6 Astra, including known aliases. You can choose them directly for a primary job.

**Limit retries to your choices.** Set `retry_selected_only = true` under `[models]` in `config.toml` and restart Wingsuit. Only your Fast, Sees the screen, Think and Backup models can handle cloud retries. Wingsuit also disables automatic server fallback for both Claude sign-in and API keys in this mode. The default is `false`, which also allows other models from connected providers.

**Retry order.** Wingsuit prefers another provider first, then your Backup and models with faster past responses. It uses model capabilities and release dates to break ties. It can use a second account for the same model when you select that account as Backup.

If all choices are busy, the agent waits, checks the window again and continues within the task time limit. **Retry now** can shorten the wait unless a rate limit or provider delay applies.

If you already use Cloud, Wingsuit stays with the accounts selected in your four slots. To include other connected accounts, switch **Runs on** to **On this Mac**, then choose **Cloud** and accept the updated question. Each provider may charge for requests.

**Model attempts.** In `~/Library/Application Support/Wingsuit`, compare `logs/model-attempts.jsonl` with the `llm.attempt` rows in `traces.db` using the run and request ID. Each row records the model, provider, account ID, attempt number, timing and outcome. These rows leave out prompts, pictures and keys.

**Providers.** Claude (sign in with `ant auth login`, or an API key), plus OpenRouter, OpenAI, Google Gemini, xAI Grok, Groq, Cerebras, Mistral, DeepSeek, Together AI, Fireworks AI, DeepInfra, SambaNova, Moonshot Kimi, Z.ai GLM and Hyperbolic with an API key, and Ollama on your Mac. Keys are stored in `~/Library/Application Support/Wingsuit/keys.toml` (mode 0600) and never written to traces or logs.

**Speech, and Always listening's check:**

| Role | Default | Where it runs | Notes |
|---|---|---|---|
| Speech-to-text | Apple `DictationTranscriber` | on device, in the app | It gets the names of your open apps, so it can expect them. Voxtral Realtime is opt-in on any Mac (a 9 GB download) |
| Voice activity | Silero VAD (ONNX) | the core | about 2 MB |
| End of turn | Smart Turn v3 (ONNX) | the core | decides when you are done, on every pause |
| "Is this for me?" (Always listening only) | Kev 0.8B (4B at 32 GB or more) | MLX on your Mac, started with `uv` | `http://127.0.0.1:8080/v1/systemone`; Laya through `docker compose` on `:8081` if it scores better on `make eval`. Hold and Tap never ask it |

In Settings, speech to text and end of turn are on the Voice page. The servers behind "is this for me?" (Quick questions, Picker server) and the Ollama address sit under Models › Advanced, folded until you open it.

Changing a model leaves the privacy settings alone. Acting goes through [cua-driver](https://cua.ai/driver/) (MIT), which Wingsuit runs embedded so that it uses Wingsuit.app's permissions.

## Architecture

```
┌──────────────────── Wingsuit.app (Swift, menu bar) ────────────────────┐
│ mic · Apple speech-to-text · hotkeys · input tap · bar · overlay · panel │
└───────────────▲─────────────────────────────────────────────┬───────────┘
        render, state                    audio, text, input, answers
                │            Unix socket, framed JSON + PCM    │
┌───────────────┴──────────────── wingsuit core (Rust) ────────▼───────────┐
│ ears    Silero VAD + Smart Turn, turn state machine, barge-in            │
│ pilot   the agent loop, commit rules, agents, window leases              │
│ eyes    one window's accessibility tree → a numbered list                │
│ decide  /v1/systemone client                                             │
│ llm     Anthropic Messages API and Ollama                                │
│ hands   cua-driver (embedded) behind a Driver trait                      │
│ trace   spans on one clock → SQLite → p50/p95                            │
└───┬──────────────┬─────────────────┬────────────────────┬────────────────┘
    │ MCP          │ HTTP            │ HTTP               │ HTTPS / HTTP
cua-driver     Kev (MLX)         Laya (Docker)       Anthropic · Ollama
```

The app only hears and shows. The core decides. [docs/architecture.md](architecture.md) covers the loops, the message protocol, the clock and how a request flows through.

## Measure it

Start with offline checks. The [teammate suite](../evals/teammate/README.md) also has focused live checks for scrolling, opening a page and collaborating across documents. The [December 16 test report](research/2026-12-16-flight-check.md) explains which checks ran on the real Mac and where the latency targets still need work.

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

**Evals.** Labelled test sets in `evals/`: quick questions, multi-step tasks in the built-in apps, and the agent's own evals (`make eval-agent`, `make eval-agent-real`). `make eval` runs the quick questions; `wingsuit eval tasks` drives the real desktop, so it runs only when you start it, never in `make test`. Close your own documents first, and read [evals/README.md](../evals/README.md). A one-time `make setup-evals` raises the macOS Automation prompts it needs, in one sitting.

```sh
make eval
```

**End to end.** `make e2e` drives TextEdit, Notes and other real apps through the whole pipeline and checks that the frontmost app never changes. The Mail and Numbers demo is disabled on this branch because it depended on stopping Send during the countdown. The remaining checks need the permissions granted and you at the keyboard.

```sh
make e2e
```

Other live mail evaluations still require a test address you own.

## Latency dashboard

Run `make dashboard` to generate the latest local bench report at `docs/latency/index.html`. It names the stack each run used, and its numbers are synthetic unless a run says otherwise.

## Developing

Read [CLAUDE.md](../CLAUDE.md) first: it lists the rules (TDD, hermetic tests, one clock, zero stolen focus) and the toolchain quirks of a Mac with only the Command Line Tools. The design decisions are in [docs/superpowers/specs/2026-12-15-wingsuit-design.md](superpowers/specs/2026-12-15-wingsuit-design.md). `make setup` does the one-time developer setup without building the app.

