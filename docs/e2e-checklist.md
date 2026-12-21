# Live checks

Things the hermetic tests can't reach: they need the real desktop, VoiceOver or a real click. Run
them by hand with the app running (`make -C shell run-app`), before a release and after touching the
code named in each item. Each item says what to do and what must happen.

## Dock

- [ ] **Open Wingsuit from the Dock.** After setup, confirm the Wingsuit icon appears in the
  Dock and the menu bar icon still works. Click the Dock icon, type a draft, then click again.
  The same panel stays open with the draft intact. Press Esc and click the icon to reopen it.
  With Setup open, clicking the icon should bring Setup forward.
- [ ] **Launch from the Dock.** Choose Options → Keep in Dock, quit Wingsuit, then click the
  icon. The panel opens. After setup, a background launch with `open -g` should leave focus
  in the current app and the panel closed.

## Bar

- [ ] **VoiceOver reaches Stop and Resume** (`BarView`, `.accessibilityElement(children: .contain)`).
  Turn on VoiceOver. Start a task so the bar shows Acting with its round Stop, then pause an agent so
  it shows Resume. VO-Right through the bar: the text and the button are separate elements, and VO-Space
  on Stop or Resume presses it. SwiftUI builds no accessibility tree without an AX client, so a test
  can't check this.

## Overlay

- [ ] **Automatic approval shows no countdown.** Ask Wingsuit to add a word to a disposable
  document that already contains text. Check that the cursor preview appears, the text is
  added once and there is no countdown, spoken warning or confirmation card. Do not use a
  live Send or payment for this check.

## Input

- [ ] **Takeover pauses the right agent while its marks are up** (`InputTap.window(for:)`,
  `TakeoverWindow.resolve`). Start a task in a window, and while the ghost cursor or a circle is on
  screen (so Wingsuit's full-screen overlay is ordered front), click inside that same window. The
  agent working there pauses and the bar says so. Before the fix the click named Wingsuit's overlay
  window, which matches no lease, so nothing paused. Click a different app's window too: the agent
  keeps working.
- [ ] **Scroll during a preview.** Scroll the leased window while the cursor is moving, let trackpad
  momentum finish and check that the agent stays active. It should follow a uniquely identifiable
  control or stop if it disappears. The old screen position must receive no click. Repeat with the
  pill focused, then click the target window during momentum. That click must pause the agent.
- [ ] **A taken ⌥Space is reported** (`HotkeyNotice`). Have another app register ⌥Space (for example
  set it as a Raycast or Alfred hotkey), then launch Wingsuit. The bar says "⌥Space is taken by another
  app. Change it in Settings.", and Setup… shows the same line under its intro.

## Setup

Run these on a fresh grant state (`tccutil reset All dev.wingsuit.app`) with the user present.

- [ ] **Voice controls never prompt** (`MicGate`). Before granting access, press ⌥Space or click the panel mic. Check that “Microphone access is off” appears without a macOS dialog.
- [ ] **Open Privacy Settings** from the panel and the pill. Check that Microphone is first and highlighted. Choose Allow… and deny access. Open System Settings should take you to Microphone without another prompt.
- [ ] **Review permissions** in Settings → Privacy. Turn on access in macOS, return and check that the count updates and the warning clears. Check each Manage button and relaunch when offered.
- [ ] **Review app choices** after reopening Settings. Check that only Privacy shows “Only look at the window an agent is using” and “Never look at”. Check that only Safety shows “Always allow mouse and keyboard” and “Sensitive apps”. Confirm that cloud consent in Privacy matches Models.
- [ ] **The consent card survives Setup closing** (`ConsentRoute`). Signed in to Claude, first launch:
  the question shows in Setup's Cloud models row. Press Done (or close the window) without answering: the
  card comes back above the bar. Answer Use cloud on the card, then open Setup… again: the row says "Using
  cloud models" with no Stay local button.
- [ ] **Relaunch leaves one working copy with a core** (`RelaunchCommand`, `CoreLauncher`). Press
  Relaunch Wingsuit. The old copy quits first, then one new copy opens; within a few seconds the bar
  works, ⌥Space registers (no "taken" note), and `pgrep -fl wingsuit-core` shows exactly one core.
- [ ] **Accessibility granted in Setup offers the relaunch** (`relaunchOffered`). With the other rows
  green, grant Accessibility last: Relaunch Wingsuit shows beside Done.
