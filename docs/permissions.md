# Permissions

Wingsuit.app asks macOS for four permissions. It asks once, from its Setup window, and rebuilds signed with the same "Wingsuit Dev" identity keep them. This page says what each one is for and what Wingsuit does not do with it. For how to grant them, in what order, and what to do if a prompt ever repeats, see [onboarding.md](onboarding.md), which this page does not repeat.

All four are granted to **Wingsuit.app**. Wingsuit runs cua-driver embedded inside it, so macOS charges cua-driver's use of Accessibility and Screen Recording to Wingsuit.app too. You never grant anything to "Cua Driver" separately.

## Microphone

**Why.** To hear you. The app captures 16 kHz mono audio, sends it to the core on your Mac to find where your turn ends, and uses it for Apple's on-device speech-to-text.

**What it does not do.** It does not record audio to disk and does not send audio anywhere off your Mac. Traces hold timings and short text, never audio. The mic is open while you hold ⌥ Space, in a hands-free session, or, only if you turn it on, in always-on mode (off by default). The menu-bar icon shows a mic dot while the mic is open in always-on mode.

## Accessibility

**Why.** So agents can act in other apps without taking your mouse: read a window's controls (buttons, fields, labels) and press, type and scroll in them in the background. This is how Wingsuit knows what is on screen, as a short list of elements, and how it clicks.

**What it does not do.** It reads one window at a time, the window an agent is working in, and only what an agent needs for the current step. It does not move your cursor, raise a window or take focus. Apps on the "Never look at" list are never read.

## Input Monitoring

**Why.** Esc Esc (two presses within 400 ms) must stop every agent no matter which app is in front. Wingsuit also notices clicks and typing in the window an agent is using so it can pause that agent. Scrolling lets it know to check the new view before acting.

**What it does not do.** The event tap is listen-only: it cannot change or swallow your keys. Wingsuit uses it for Esc Esc and for "the user touched this window". It does not log what you type, and it does not keep keystrokes.

## Screen & System Audio Recording

**Why.** To capture the one window an agent is working in, for cua-driver and for text recognition on windows whose controls Accessibility cannot read (canvas apps, some web content).

**What it does not do.** It does not record your desktop or keep video. By default it captures only windows an agent holds a lease on, never apps on the blackout list, and nothing it captures leaves your Mac in local-only mode. Screenshots go to Claude only for the deep-think role, only after you signed in and agreed, and only the window an agent is working in.

## Named documents and files

If you enable a cloud planner, requests involving multiple named notes can send the request and relevant text of those notes to your configured provider. Choosing copies from a local folder can send the open brief and the eligible filenames. The selection model gets no copy of the underlying file contents. Choosing a picture from a note uses the note and checks the image properties locally. New files and folders go through an on-screen review. Keep local-only mode on if these inputs should stay on your Mac.

## What Wingsuit does not need

- **Speech Recognition.** Apple's on-device transcriber works without it. If System Settings lists Wingsuit there, leave it off.
- **Full Disk Access.**
- **Automation for any app.** The only Automation prompts belong to developers running `make eval`. They come from the terminal, not from Wingsuit.app.
- **An admin password or `sudo`.** The install script never asks for one.
- **A separate grant for cua-driver.** See above.

## Checking and resetting

`wingsuit doctor` reports Wingsuit.app's own Accessibility and Screen Recording grants. Run from a terminal, it asks the running app for them, because a check of its own would see the terminal's grants instead. When the app isn't running it says so and does not guess; open the app and run it again. To start over with Wingsuit's grants only, run `tccutil reset All dev.wingsuit.app`: no password is needed, and Wingsuit asks again on its next launch. [onboarding.md](onboarding.md#if-something-asks-again) covers the cases where a prompt repeats.
