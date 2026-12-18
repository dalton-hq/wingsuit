# Glass redesign of the shell

Date: 2026-12-16. Status: approved by the user ("go with A and the glide mark, we want the redesign applied").

Mockups: `docs/design/2026-12-16-glass/directions.html` (section "A · Glass") and `docs/design/2026-12-16-glass/mark.html` (the glide mark). Open them in a browser. They are the visual reference for this doc. Where this doc and the mockups disagree, this doc wins.

This doc replaces the colors, materials, sizes and logo from `docs/design/wingsuit-overlay-designs.pdf`. It keeps the PDF's states, layouts and copy: which elements each bar state shows, the panel's contents, the settings sections, the overlay marks. Behavior doesn't change.

## Why

The user tried the app and said the shell is:
- too big, and too in your face;
- missing any animation when it opens;
- off in its colors, with a white that is too white;
- dated and cheap-looking, with a logo that is too plain;
- missing a clear way to get to Settings ("we need to add a docked thingy we can click on").

The goal is a compact, modern surface that sits quietly over any app and feels native and well made.

## Goals

- Glass surfaces. These are translucent, blurred and tinted, and take the color of what is behind them.
- A smaller panel and bar.
- A spring open/close animation.
- One accent: the sky gradient.
- A glide-path mark everywhere the app shows a logo.
- A small docked pill that always gives one-click access to the panel, the mic and Settings.

## Non-goals

- No changes to the core protocol.
- No new features in the bar, panel, overlay or settings beyond the dock.
- No change to the copy.

## Anti-goals (a failure even if it looks right)

- **Stolen focus.** Clicking the dock or opening the panel must never activate another app or raise a window. The panel stays non-activating, exactly as `PanelWindow` does today. Only Settings may activate Wingsuit itself, because the user asked for it.
- **Unreadable text over a bright or busy wallpaper or window.** The glass keeps a minimum tint, so primary text holds at least 4.5:1 contrast over pure white and over pure black.
- **Motion when the system's Reduce Motion is on.** With `NSWorkspace.shared.accessibilityDisplayShouldReduceMotion` set, everything fades without scale, blur or spring.
- **A dock that covers what the user is working on.** It is small (34 pt tall), sits above the macOS Dock, and can be turned off in Settings.

## Approaches considered

- **A · Glass:** translucent and follows the system appearance. The user picked this.
- **B · Graphite:** solid dark. Easiest to read, but less native.
- **C · Soft light:** today's look, toned down.

## The design (decided)

### Material

- Surfaces use `NSVisualEffectView` with material `.hudWindow` and blending `.behindWindow`, plus a tint layer on top. This applies to the panel, the bar, the dock, toasts, Settings, and the overlay's cards and badges.
- **Dark appearance tint:** `rgba(28, 30, 38, 0.52)`.
- **Light appearance tint:** `rgba(246, 246, 248, 0.62)`.
- Raise the tint alpha if the 4.5:1 contrast rule fails over white or black.
- **Border:** 1 px, `rgba(255,255,255,0.14)` in dark and `rgba(0,0,0,0.08)` in light.
- **Inner top highlight:** 1 px, `rgba(255,255,255,0.12)` in dark and `rgba(255,255,255,0.7)` in light.
- **Shadow:** `0 18 50 rgba(0,0,0,0.35)` in dark and `0 16 40 rgba(30,35,45,0.18)` in light.
- Follow the system appearance, and switch live when it changes.

### Color tokens (these replace sage and sand)

| Role | Dark | Light |
|---|---|---|
| Primary text | `rgba(255,255,255,0.92)` | `#1f2328` |
| Secondary text, placeholders, hints | `rgba(255,255,255,0.55)` | `#6b7079` |
| Field fill | `rgba(255,255,255,0.07)` | `rgba(255,255,255,0.6)` |
| Field border | `rgba(255,255,255,0.08)` | `rgba(0,0,0,0.06)` |
| Hover fill | `rgba(255,255,255,0.10)` | `rgba(0,0,0,0.05)` |
| `kbd` chip | `rgba(255,255,255,0.10)` fill, `rgba(255,255,255,0.75)` text | `rgba(0,0,0,0.06)` fill, `#4b5058` text |

- **Accent (acting, agents, selected, the mic, badges):** a gradient `#7dd3fc → #a78bfa`, top-left to bottom-right. Where a gradient can't be drawn (thin strokes, text), use `#93c5fd`.
- **Text on an accent fill:** `#10131c`.
- **Confirm (the countdown and confirm Stop):** amber `#fbbf24`. The ring arc is amber, and the Stop button has an amber 15% wash with amber text. Toast dots for warnings are amber with a soft glow.
- **Errors:** `#f87171`.

### Mark

- **The mark is a glide path.** The source is `mark.html`, symbol `#mark`, viewBox 32×32:
  - a rising stroke `M4.5 25.5 C 12 25.5, 17.5 21, 21.5 13.5`, width 4.2, round cap;
  - a dot at (25, 7.5), radius 3.6.
- **Menu bar:** a template image of the mark at 16 pt. It replaces `chevron.up`, and macOS tints it.
- **Panel header and dock:** the mark filled with the accent gradient. The stroke is `#7dd3fc`, and the dot is `#a5b4fc` or the gradient.
- **App icon:** the mark in the accent, 40/72 of the tile, on a rounded-square tile with a `#2b2f3a → #14161b` gradient and an inner top highlight. Generate `AppIcon.icns` at every size from one vector source, in code or with a script under `shell/scripts/`, never by hand.
- **Other places:** the chevron glyph (`Chevron()`) that appears in the bar, panel and settings header is replaced by the mark.

### Sizes

- **Panel:**
  - 360 pt wide (from 560), with a 16 pt corner radius and 12 pt padding;
  - a 38 pt input field with an 11 pt radius;
  - a 28 pt mic button with an 8 pt radius, filled with the accent gradient;
  - a header 26 pt tall: the mark, "Wingsuit" (13 pt semibold), and a status line ("· ready", 11 pt, secondary);
  - two 24 pt circular icon buttons on the right: Activity (list) and Settings (gear);
  - a hint row (11 pt): `⌥ Space` talk, `Esc Esc` stop all.

  The panel's other contents (agents, choices, history) keep their order and use the new tokens and these sizes.
- **Bar:** the same states and layout as now, but 32 pt tall (from 36), 12 pt type, a 16 pt radius, and glass.
- **Toast:** a 30 pt capsule with a dot, the message, and an optional action link. The Kev-not-running toast's action, "Fix it", opens Settings at the Models section. It never starts a process by itself.
- **Type:** the system font throughout. Remove the PDF metrics this replaces from `Theme`.

### Motion

- **Panel open:**
  - from scale 0.97, y + 6 pt and opacity 0, with no blur;
  - to 1, 0 and 1;
  - a spring with response 0.42 s and damping 0.9: it settles calmly, with no bounce (the mockup's springier `cubic-bezier(.2,.9,.25,1.12)` read as a toy);
  - anchored at the bottom center, where the panel grows out of the dock.
- **Panel close:** the reverse in 0.22 s, ease-in.
- **Bar state changes:** cross-fade over 0.18 s. Its width animates with a spring (response 0.35).
- **Dock button hover:** the hover fill fades in over 0.12 s. A press scales to 0.94.
- **Reduce Motion:** opacity fades only, each 0.15 s.

### Dock (new)

> **Superseded (2026-12-16) by the one pill.** The idle circle and the dock are now one movable pill: idle, it shows the dock's three buttons; in every other state it morphs into that state, with a Stop while Wingsuit works and the mic while it listens. The user drags it anywhere and it snaps to edges and corners; "Starting corner" in Settings replaces "Show the dock". The panel, toasts and cards open from the pill and follow it. The tints and secondary text are raised (dark 0.84, light 0.88; secondary 0.68 white and #575b63) by this doc's own contrast rule, and in light the mark and thin accent strokes use deeper colors (#0279bd, #6366f1). See `shell/Sources/UI/Pill.swift`, `PillGeometry.swift` and `PillState.swift`. The text below is kept for history.

- **Shape:** a glass pill 34 pt tall with a 17 pt radius, on a non-activating, borderless `NSPanel` at the `.statusBar` level. It is centered horizontally on the screen that holds the mouse at launch, or the main screen, and sits 10 pt above the visible frame's bottom (`NSScreen.visibleFrame`), so it stays clear of the macOS Dock.
- **Contents, left to right:**
  - the mark button, which toggles the panel;
  - a 1×14 pt separator;
  - the mic button, which starts or stops talking just as the hotkey does;
  - the gear button, which opens Settings.

  The buttons are 30×26 pt with a 13 pt radius.
- **Placement:** the panel opens above the dock, centered on it. The bar keeps its current position.
- **The setting:** "Show the dock" (on by default) in Settings → General. It is stored in the shell's `UserDefaults` like the other shell-only settings, or in `config.toml` if the shell already writes its settings there. Follow whatever the code does today.
- **Other placements:** the dock is hidden while the setup window is open and during the confirm countdown, so it never sits next to a confirm. It moves to the new screen when the main screen's frame changes.
- **Accessibility:** each button has a label: "Open Wingsuit", "Talk" and "Settings".

### Settings

- The Settings window uses the glass material with the same tokens.
- A selected section row uses a 15% accent wash with primary text, in place of the sage wash.
- Checks, segmented controls and sliders use the accent in place of sage.
- It stays a normal window, so it may activate Wingsuit.

## Left to the builder

- How `Theme` is restructured, for example appearance-aware tokens through `NSAppearance` or `@Environment(\.colorScheme)`.
- Whether the glass is a shared SwiftUI view modifier.
- How the `.icns` file is generated.

## Tests

- Unit tests for the pure parts:
  - the dock's frame for a given screen's visible frame;
  - the panel's frame relative to the dock;
  - the Reduce Motion choice of animation;
  - the token picks for each appearance;
  - the dock's visibility rules (setup open, confirm, the setting off).
- Snapshots: `make -C shell snapshots` renders every bar state, the panel, the dock, the toast and every settings page in both appearances.
- `make -C shell test` and `make lint` must pass.
