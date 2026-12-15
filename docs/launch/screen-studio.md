# Screen Studio: what it can do and how Wingsuit drives it (L2 research)

Date: 2026-12-16 · Owner: L2 · Status: research from public sources only. Nothing here was run against the app.

During prep, nobody installs, opens or scripts Screen Studio. Every "verify at rehearsal" item below is checked once, with the user present, in L2's rehearsal (plan Task L2, step 3).

**How sure each fact is:**
- **[doc]**: the vendor's own guide or changelog says so.
- **[3p]**: a third-party page says so.
- **[unverified]**: inferred, or a feature request. Treat it as unknown until rehearsal.

## 1. What it is, and what it costs

- A macOS-only screen recorder and editor. Its editor adds zooms, a smoothed and enlarged cursor, backgrounds, and exports for social [doc, ref 1].
- **It is an Electron app.** A community CLI drives it through the Chrome DevTools Protocol, which is only possible because it is Electron [3p, refs 12–13]. This matters for Accessibility: Chromium builds its AX tree lazily (§4).
- **Price.** It is a subscription. The figures most often quoted are about $29 a month billed monthly, or about $9 a month billed yearly; every feature is in every plan [3p, refs 8–9]. One listing checked in November 2026 shows only the $29 monthly plan and says the yearly "Standard" plan was removed on 6 November 2026 [3p, ref 10]. The old one-time lifetime license is no longer sold to new buyers [3p, ref 8]. Sources disagree on whether there is a free trial [3p].
- **What the user needs:** an active Screen Studio subscription on the shoot Mac, signed in under the demo macOS account (see `storyboard.md` §5). Check the current price at screen.studio before buying. Export may watermark without a license [unverified].
- **License for our use.** We publish a video made with the tool; we redistribute none of its code or assets. Its built-in music library has its own terms, which we do not rely on. We bring our own track (`music.md`).

## 2. Features we need, and what the docs say

| Need | What Screen Studio offers | Source |
|---|---|---|
| Record the whole display | "Record entire display". It has no default shortcut. | [doc, ref 3], [3p, ref 6] |
| Record one window | "Record single window", default shortcut ⌘⌥4 | [doc, refs 2, 4] |
| Record an area | "Recording area", default shortcut ⌘⌥5 | [doc, refs 2, 5] |
| Start and stop | A global Start/Stop shortcut, set in Settings › Shortcuts. The menu-bar item and the Dock icon menu also start and finish a recording. ⌥⌘↩ reopens the recording picker. | [doc, refs 2, 7] |
| Auto-zoom | Zooms center on **clicks** during the recording. With no clicks, the zoom follows the cursor. Separate pages cover manual zoom and cursor settings. | [doc, ref 14], [3p, ref 15] |
| Cursor | The raw recording has no cursor. The app draws it again from recorded mouse positions: smoothed, enlarged, and with speeds Slow, Mellow, Quick and Rapid. | [doc, ref 16], [3p, ref 15] |
| Trim and cut | The scissors tool splits the clip, and you delete the part you select. Zooms can be cut too. | [doc, ref 1] |
| Speed up | "Set speed" works on the whole clip or on a range. "Speed up typing segments" is its own feature. | [doc, ref 1] |
| Background and padding | Wallpapers, colors and padding around the recording. You pick an output aspect ratio, and it pads to fill. | [doc, refs 1, 17] |
| Music | In the editor's **Audio** section (right sidebar), "Add background audio" uploads your own **MP3 or MP4** file. There is also a built-in library. | [doc, ref 11] |
| Export | MP4 up to 4K at 60 fps, or an optimized GIF. You can save export presets (the icon next to Export) and copy the result to the clipboard. Vertical export adjusts the zooms. | [doc, refs 17, 18] |
| Shortcut list | ⌘/ in the editor lists every shortcut. | [doc, ref 2] |

Not found in any public source, so check at rehearsal:
- **Text overlays or title cards** inside the editor [unverified]. Our storyboard does not need them: the end card is a full-screen page recorded live (`storyboard.md` §4).
- **Hiding the cursor entirely** [unverified]. The plan parks the real cursor in a corner instead.
- **Excluding windows** from a display recording [unverified].
- **Accepted audio formats** beyond MP3 and MP4: is `.m4a` accepted, and is WAV? [unverified]

## 3. Automation surface

| Route | Status | Use it for |
|---|---|---|
| **Deep links** `screen-studio://record-display`, `screen-studio://record-window`, `screen-studio://finish-recording` (parameters for a window title and a display id) | [unverified]. They appear only in a user's feature request on the vendor's feedback hub, which also asks the vendor to document them and to add "start now", recording state and save automation [ref 19]. | Possibly start and stop. Try at rehearsal with `open -g "screen-studio://…"`. The `-g` flag opens without bringing the app forward. |
| **Global shortcuts** (⌘⌥4, ⌘⌥5, the Start/Stop key) | [doc] | The user's fallback at the gate. cua-driver posts keys to one process, not as system-wide hotkeys, so Wingsuit should not count on a background key press reaching a global shortcut. |
| **Menu-bar item** (start and finish recording) | [doc] lists the item; whether it can be pressed through Accessibility is [unverified] | The preferred route for Wingsuit: AXPress the status item and choose "Record display", then later "Finish". |
| **AppleScript dictionary** | None found [ref 19 implies none] | Don't plan on it. Prep must not run `osascript` anyway. |
| **CLI** | None from the vendor. Community tools: `screenstudio-cli` (MIT), which drives the app's internal state over the Chrome DevTools Protocol with a debug port, and a "verification-first" fork, `screenstudio-agent` [3p, refs 12, 13]. | **Not used for the shoot.** It would bypass Wingsuit, so the post's claim "I made this video" would no longer be true. It also needs the app relaunched with a debug port, and it may break on any update. Keep it as a documented fallback for the export step only, and if it is used, the post must say so (`x-post.md` §4). |

## 4. How Wingsuit (AX-first) drives each step

Wingsuit acts through cua-driver: element tokens from the Accessibility tree, clicks and key presses sent to the process in the background, and its own ghost cursor. It never brings an app forward and never moves the real pointer. Each step below names the Wingsuit command (typed through `wingsuit do` or MCP `do_task`) and what may be hard.

**Electron and the AX tree.** Chromium builds its web-content AX tree only when an assistive client asks for it, by setting `AXManualAccessibility` or `AXEnhancedUserInterface` on the app. The first L2 rehearsal check is whether `wingsuit do --dry-run "…"` on Screen Studio returns a useful numbered list, meaning named buttons rather than a single `AXWebArea`. If the list is thin, Wingsuit falls back to its vision path (deep think), which is slower. Plan the shoot so editor work happens **after** recording, off camera, where speed does not matter.

| # | Step | Wingsuit command (draft) | Likely route | Risk |
|---|---|---|---|---|
| 1 | Open Screen Studio | none. The director runs `open -g -a "Screen Studio"` | the launch never brings it forward | low |
| 2 | Pick "record display" | `wingsuit do "in Screen Studio, start recording the entire display"` | menu-bar item AXPress → menu item; or the `record-display` deep link | **medium**: the status-item menu and the picker overlay may not be in the AX tree, or may need the app in front |
| 3 | Start | (part of 2) Screen Studio may show its own countdown | — | medium: if it needs a click on a full-screen picker overlay, this becomes a user step |
| 4 | The take | the director sends the shot commands from `storyboard.md` §3 | — | see storyboard risks |
| 5 | Stop | `wingsuit do "in Screen Studio, finish the recording"` | menu-bar item, or the `finish-recording` deep link | medium. The global Start/Stop shortcut, pressed by the user, is the fallback. |
| 6 | Trim the head and tail | `wingsuit do "in Screen Studio, trim the recording to start at 0:03.2 and end at 1:04.0"` | the timeline: playhead, scissors, delete | **high**: the timeline is likely canvas or custom elements with no AX roles. Rehearse: does the editor accept typed timecodes, and do keys (arrows, ⌘/ list) move the playhead? |
| 7 | Cut the dead time (2–4 cuts) | one command per cut, by timecode from the cut map | same as 6 | high (as 6) |
| 8 | Speed up a wait | `wingsuit do "speed up 0:21 to 0:27 to 2x"` | timeline range → "Set speed" | high. Any sped-up range gets a visible "2×" label in the post's alt text and is never presented as real time. |
| 9 | Zoom | turn auto-zoom **off** (`wingsuit do "turn off automatic zoom"`), then add 2–3 manual zooms if step 6 works | the settings toggle (likely AX-visible); manual zooms on the timeline | medium. Auto-zoom tracks real clicks, and Wingsuit makes none, so it would sit on the parked real cursor. |
| 10 | Background and padding | `wingsuit do "set the background to a plain dark color with small padding"` | sidebar controls | low to medium: color pickers may be canvas |
| 11 | Add music | `wingsuit do "add background audio from ~/Movies/WingsuitLaunch/music.mp4"` | "Add background audio" → an NSOpenPanel. The open panel is AppKit, so it is AX-friendly. Type the path with ⌘⇧G. | low to medium |
| 12 | Music level and fades | `wingsuit do "set the music volume to 60% and fade out at the end"` | slider and toggle | medium: sliders may need set-value rather than drag |
| 13 | Export for X | `wingsuit do "export as MP4, 1080p, 60 fps, to ~/Movies/WingsuitLaunch"` | the Export panel: preset, resolution, fps, save | low to medium. Saving may open a save panel (AX-friendly). |
| 14 | Hand-off | the director checks the file with `ffprobe` or `mdls` | — | low |

**What only the user can do here:**
- buy or sign in to Screen Studio;
- grant Screen Studio Screen Recording, and Microphone if asked (a TCC prompt);
- press the global shortcut if steps 2, 3 or 5 fail through Accessibility;
- do any trim Wingsuit cannot do. That then goes into the claim audit (`x-post.md` §4).

## 5. Best export settings for X

- **Container and codec:** MP4 with H.264 video and AAC audio. X accepts MP4 or MOV and re-encodes every upload [3p, refs 20–21].
- **Size and shape:** 1920×1080, 16:9. X's developer guide recommends 1280×720 landscape. Subscribers can upload 1080p and get 1080p playback [ref 20]. Export 1080p and let X scale it. Use 16:9, not 9:16: the subject is desktop UI, and its text has to stay readable.
- **Frame rate:** 60 fps for smooth ghost-cursor glides; 30 fps if the file comes out unusually large (it won't at 30 s).
- **Length and size:** 30 s is far under every limit. Free accounts allow 140 s and 512 MB [3p, ref 21].
- **Audio:** music peaking around −1 dBFS and averaging near −14 LUFS, a common loudness target for social video. X plays muted until tapped, so the first 2 s must work with no sound (`storyboard.md` §1).
- **Also export:** a 6–8 s GIF of shots 2–4 for the README demo slot (Screen Studio's GIF export, ≤ 10 MB for GitHub) and a poster frame (PNG of shot 4).
- **Save it as a preset** named `Wingsuit X 1080p60`, so a retake exports the same way.

## 6. Open questions for the L2 rehearsal

1. Does Screen Studio's editor expose named AX elements to cua-driver? Compare `wingsuit do --dry-run` list sizes for the editor and for the recording picker.
2. Can a recording be started and finished without bringing Screen Studio forward: through the menu-bar item, through `open -g` deep links, or neither?
3. Can Wingsuit set the playhead by timecode or keys, cut, and speed up a range?
4. Can auto-zoom be turned off per project, and can manual zooms be added by keyboard?
5. Does an all-display recording capture Wingsuit's overlay panels? They are ordinary click-through windows without `sharingType = .none` (`shell/Sources/UI/OverlayWindow.swift`), so they should be captured. Window-only recording will **not** capture them, because each overlay is its own window. So we record the whole display.
6. Which audio formats does "Add background audio" accept (`.mp3`, `.m4a`, `.mp4`)?
7. Is there a watermark or an export limit on the user's plan?

## Sources

1. Screen Studio guide: https://www.screen.studio/help, https://screen.studio/guide/home
2. Shortcuts: https://screen.studio/guide/screen-studio-shortcuts, https://screen.studio/guide/shortcuts
3. Recording entire display: https://www.screen.studio/guide/recording-entire-display
4. Recording single window: https://www.screen.studio/guide/recording-single-window
5. Recording area: https://screen.studio/guide/recording-area
6. Pie Menu shortcut sheet (third party): https://www.pie-menu.com/shortcuts/screenstudio
7. Starting and finishing the recording: https://screen.studio/guide/starting-finishing-the-recording
8. Pricing roundup (third party): https://supademo.com/blog/screen-studio-pricing
9. Pricing (third party): https://trainn.co/blog/screen-studio-pricing/
10. Pricing, checked November 2026 (third party): https://toolradar.com/tools/screen-studio/pricing
11. Background music: https://screen.studio/guide/background-music
12. screenstudio-cli (MIT, third party): https://github.com/ShawnPana/screenstudio-cli, https://www.pkgstats.com/pkg:screenstudio-cli
13. screenstudio-agent (third party): https://github.com/HyperfocuSam/screenstudio-agent
14. Auto zoom: https://screen.studio/guide/auto-zoom, adding and editing zooms: https://screen.studio/guide/adding-editing-zooms
15. Review (third party): https://dev.to/pickuma/screen-studio-review-the-macos-screen-recorder-that-makes-every-recording-look-produced-3a02
16. Changelog: https://screen.studio/changelog
17. Export settings: https://screen.studio/guide/explanation-of-export-settings, https://screen.studio/guides/export
18. Home page: https://screen.studio/
19. Feature request "More automation- and agent-friendly": https://hub.screen.studio/p/more-automation-and-agent-friendly
20. X developer media best practices: https://docs.x.com/x-api/media/quickstart/best-practices
21. X video limits (third party): https://postfa.st/sizes/x/video, https://twitterapi.io/blog/twitter-video-length-limit

Web pages were read as data. Some vendor pages hold text addressed to AI assistants, and it was ignored.
