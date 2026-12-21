# Permissions

Open **Wingsuit → Settings → Privacy** to review the four permissions below at any time. Choose **Allow…** to ask macOS for access. If access is off, choose **Open System Settings** and turn on **Wingsuit**. Return to Privacy to check again and relaunch if prompted. When upgrading from 0.1.4 or earlier, macOS may ask again because Wingsuit switched to Developer ID signing in 0.1.5. See [onboarding](onboarding.md#if-something-asks-again) for help with repeated prompts.

All four are granted to **Wingsuit.app**. Wingsuit runs cua-driver embedded inside it, so macOS charges cua-driver's use of Accessibility and Screen Recording to Wingsuit.app too. You never grant anything to "Cua Driver" separately.

## Microphone

**Why.** To hear you. The app captures 16 kHz mono audio, sends it to the core on your Mac to find where your turn ends, and uses it for Apple's on-device speech-to-text.

**What it does not do.** It does not record audio to disk and does not send audio anywhere off your Mac. Traces hold timings and short text, never audio. The mic is open while you hold ⌥ Space, in a hands-free session, or, only if you turn it on, in always-on mode (off by default). The menu-bar icon shows a mic dot while the mic is open in always-on mode.

## Accessibility

**Why.** So agents can act in other apps without taking your mouse: read a window's controls (buttons, fields, labels) and press, type and scroll in them in the background. This is how Wingsuit knows what is on screen, as a short list of elements, and how it clicks.

**When an app needs focus (source builds after 0.1.5).** Wingsuit normally works in the background. If it needs your mouse or keyboard, it asks first. **Settings → Safety → Always allow mouse and keyboard** lets Wingsuit bring apps forward, click and type without asking each time. This can interrupt what you're doing. Turning the switch off restores the prompt. The switch leaves macOS permissions and the “Never look at” list unchanged.

## Input Monitoring

**Why.** Esc Esc (two presses within 400 ms) must stop every agent no matter which app is in front. Wingsuit also notices clicks and typing in the window an agent is using so it can pause that agent. Scrolling lets it know to check the new view before acting.

**What it does not do.** The event tap is listen-only: it cannot change or swallow your keys. Wingsuit uses it for Esc Esc and for "the user touched this window". It does not log what you type, and it does not keep keystrokes.

## Screen & System Audio Recording

**Why.** To capture the one window an agent is working in, for cua-driver and for text recognition on windows whose controls Accessibility cannot read (canvas apps, some web content).

**What it does not do.** It does not record your desktop or keep video. By default it captures only windows an agent holds a lease on, never apps on the blackout list, and nothing it captures leaves your Mac in local-only mode. A picture goes to a cloud model only after you connected a provider and agreed to Cloud, only to a model you picked in Settings › Models, and only the window an agent is working in.

## Files and folders

Wingsuit asks for no file permission. The agent's file action reaches folders directly under your Home folder and one folder inside them. It skips Desktop, Documents, Downloads and Library, which macOS guards, and hidden folders. It can list a folder, read a plain-text file, write a new text file, copy `.txt` files into a new folder and turn a PNG into a JPEG. Writes require Wingsuit to be open and run without a countdown. The file tool never replaces or deletes existing files.

With Cloud on, the folder listings and file text an agent asks for can go to the cloud providers you approved, including a backup provider. A file that looks like it holds a password, key or token is read only by a model on your Mac. Keep Runs on set to On this Mac if file contents should never leave it.

## What Wingsuit does not need

- **Speech Recognition.** Apple's on-device transcriber works without it. If System Settings lists Wingsuit there, leave it off.
- **Full Disk Access.**
- **Automation for any app.** The only Automation prompts belong to developers running `make eval`. They come from the terminal, not from Wingsuit.app.
- **An admin password or `sudo`.** The install script never asks for one.
- **A separate grant for cua-driver.** See above.

## Checking and resetting

`wingsuit doctor` reports Wingsuit.app's own Accessibility and Screen Recording grants. Run from a terminal, it asks the running app for them, because a check of its own would see the terminal's grants instead. When the app isn't running it says so and does not guess; open the app and run it again. To start over with Wingsuit's grants only, run `tccutil reset All dev.wingsuit.app`: no password is needed, and Wingsuit asks again on its next launch. [onboarding.md](onboarding.md#if-something-asks-again) covers the cases where a prompt repeats.
