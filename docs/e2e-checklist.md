# Live checks

Things the hermetic tests can't reach: they need the real desktop, VoiceOver or a real click. Run
them by hand with the app running (`make -C shell run-app`), before a release and after touching the
code named in each item. Each item says what to do and what must happen.

## Bar

- [ ] **VoiceOver reaches Stop and Resume** (`BarView`, `.accessibilityElement(children: .contain)`).
  Turn on VoiceOver. Start a task so the bar shows Acting with its round Stop, then pause an agent so
  it shows Resume. VO-Right through the bar: the text and the button are separate elements, and VO-Space
  on Stop or Resume presses it. SwiftUI builds no accessibility tree without an AX client, so a test
  can't check this.

## Overlay

- [ ] **Interactive cards take clicks on the card only** (`OverlayLayout.panelFrame`, `CardShadow`).
  The confirm and stuck panels are now exactly the card's size, and the click-through layer draws the
  shadow under them. With a confirm toast up, click just outside the card (in its shadow, 2–10 pt
  away): the app underneath gets the click. Click Stop: it stops the agent. Check the shadow sits
  under the card with no gap or double edge, and the card's rounded corners show no square edges.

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

- [ ] **⌥Space before the Microphone grant never prompts** (`MicGate`). Before pressing any Grant
  button, press ⌥Space and click the panel's mic. No macOS dialog appears; the bar says "Microphone is
  off / Open Setup… in the Wingsuit menu". The Microphone dialog appears only from Setup's Grant.
- [ ] **The consent card survives Setup closing** (`ConsentRoute`). Signed in to Claude, first launch:
  the question shows in Setup's Claude row. Press Done (or close the window) without answering: the card
  comes back above the bar. Answer Use Claude on the card, then open Setup… again: the row says "Using
  Claude for hard steps" with no Stay local button.
- [ ] **Relaunch leaves one working copy with a core** (`RelaunchCommand`, `CoreLauncher`). Press
  Relaunch Wingsuit. The old copy quits first, then one new copy opens; within a few seconds the bar
  works, ⌥Space registers (no "taken" note), and `pgrep -fl wingsuit-core` shows exactly one core.
- [ ] **Accessibility granted in Setup offers the relaunch** (`relaunchOffered`). With the other rows
  green, grant Accessibility last: Relaunch Wingsuit shows beside Done.
