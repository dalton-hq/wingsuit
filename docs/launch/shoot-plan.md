# Shoot plan: the 30-second launch video (phase 2)

Date: 2026-12-16 · Status: ready for phase 2. Nothing here has been shot yet.

This plan replaces the content of `storyboard.md` §3 and §5 (Mail, Numbers, a demo mail account) with **safe, fake tasks**: throwaway files in `~/WingsuitTests`, TextEdit, Finder, Stickies and a local page in Safari. No real messages, mail or accounts appear, and nothing is ever sent. The beat grid, the shot lengths and the order are unchanged (16 bars at 128 BPM, 30.000 s). `edit-list.json` already uses these shots.

Anything marked **[confirm after shoot]** depends on how Wingsuit behaves in the live take. Check it in the rehearsal, and change the caption or the post if it differs.

## 0. The one command

```
scripts/launch/shoot.sh --preflight      # read-only: is everything ready? prints a fix line for anything that isn't
scripts/launch/shoot.sh --rehearse       # every request as a dry run (wingsuit do --dry-run --json); flags asks and failures
scripts/launch/shoot.sh --repo-url github.com/<github-user>/wingsuit
```

The last line is the whole shoot. It prints a privacy checklist and waits for Enter. Then, for each take in `scripts/launch/takes.toml`, it rebuilds the demo files, opens the take's windows with `open -g`, waits for Enter, starts the recorder, sends the requests (`wingsuit do --json`, through the app, so the pill shows them) and the keys (`key-poster`), and stops the recorder. A few moments depend on Wingsuit (the badges are up, the countdown is showing): for those it prints a cue and waits for your Enter, and some cues ask you to type a word in the pill right after (`1`, `stop`, `just do it`). Wingsuit takes an answer or a stop only from you: from `wingsuit do` a "1" would start a new task and a "stop" is refused ("Say that to Wingsuit yourself."). Type `s` at a cue to skip it if the moment never comes; its shot then continues the one before. After each Enter the take's app (Stickies, or TextEdit for teach mode) is put back in front. Afterwards it stamps every event relative to the recording's start, writes `docs/launch/shoot-log.md`, fills `edit-list.json`'s `src` and `in` from the stamps (every cut stays on the beat grid) and runs `cut-video.sh`.

| Flag | What it does |
|---|---|
| `--set full` (default) | §1–2's three takes: the fleet with an ask and a countdown, teach mode, Claude over MCP |
| `--set simple` | A safer set that uses only what Wingsuit does today without asking: open an app, a note in TextEdit, filing and renaming demo files in Finder, a menu command, a question about a demo file. Its cut is `edit-list-simple.json`. |
| `--recorder screencapture` (default) | macOS's own `screencapture -v` of the main display (`--region x,y,w,h` or `--display N` to narrow it). The first time, macOS may ask to allow Screen Recording for your terminal: that's yours to answer. |
| `--recorder screen-studio` | You press Record and Stop in Screen Studio when the script says so; it finds the newest raw recording in Screen Studio's project (read-only) or asks for the exported file. |
| `--recorder none` | The takes are already recorded: refill the edit list from the last run's stamps (`~/Movies/WingsuitLaunch/raw/stamps-<set>.json`) and cut again. Use it after you edit a caption or a shot. |
| `--only full-1` | Record that take again (live runs vary); the other takes keep their last recording. Recordings are named with the time they were made, so nothing is overwritten. |
| `--preset veryfast`, `--no-cut` | A quick draft cut; or stop after the shoot log and the edit list. |

**Captions are only what happened.** The edit list's planned captions are replaced on every run: a caption is the exact request typed, the keys pressed ("Esc Esc"), or words from Wingsuit's own JSON lines (a label, a reason, an answer, "Stopped"). If Wingsuit never printed "Which one?", no caption says so. `wingsuit do --json` prints a request's lines when the request ends, so Wingsuit's captions land at that moment; the shoot log has every line with its time.

**[confirm after shoot]**: confirm each marked line in the posts against `docs/launch/shoot-log.md`.

The rest of this plan is the detail behind the command.

## 1. What the video shows

One typed request starts a small fleet. Two agents work at once with ghost cursors while your own caret keeps typing in Stickies. One asks a numbered question, one stops at a countdown before "Send", and Esc Esc stops everything. Then teach mode, then Claude driving Wingsuit over MCP, then the end card.

| # | Bars | Time (s) | Take | What happens | Caption (from `edit-list.json`) |
|---|---|---|---|---|---|
| 1 | 1 | 0.000–1.875 | 1 | Mid-motion: the request is in the pill, ghost **A** glides to Safari, ghost **B** leaves for Finder, your caret types in Stickies | Typed: the request |
| 2 | 2–3 | 1.875–5.625 | 1 | A reads `offsite.html`; B makes `Archive` and moves `old-draft-1.txt`, `old-draft-2.txt` into it | Typed: the request (held) |
| 3 | 4–5 | 5.625–9.375 | 1 | A asks: badges **1** and **2** on Option 1 and Option 2, card "Which one?". `1` arrives on beat 5 (7.5 s). A writes "March 12–14, Lisbon" into `dates.txt` in TextEdit | Wingsuit: "Which one?" · Typed: "1" |
| 4 | 6–7 | 9.375–13.125 | 1 | A goes back to the RSVP form and reaches **Send**: the countdown "Sending in 3 s · Say stop to cancel". `stop` arrives; nothing is sent (the form goes nowhere anyway) | Wingsuit: countdown · Typed: "stop" |
| 5 | 8–9 | 13.125–16.875 | 1 | The agents panel opens on the pill (A: RSVP cancelled; B: done). On 15.0 s, `esc-esc`: every card reads "Stopped" | Keys: "Esc Esc" · Wingsuit: "Stopped" |
| 6 | 10–11 | 16.875–20.625 | 2 | Teach mode in TextEdit on `Launch notes.rtf`: numbered steps on File › Export as PDF…, then `just do it` on 18.75 s | Typed: "how do I make this a PDF?" · "just do it" |
| 7 | 12–13 | 20.625–24.375 | 2 | The ghost does it: File › Export as PDF…, the save sheet, `Launch notes.pdf` lands in `~/WingsuitTests/launch` | none |
| 8 | 14–15 | 24.375–28.125 | 3 | Claude in a terminal calls `do_task("zip the Archive folder in WingsuitTests")`; a ghost zips it in Finder; Claude prints the outcome | Claude, over MCP: the task |
| 9 | 16 | 28.125–30.000 | none | End card, rendered by `cut-video.sh`: mark, "Wingsuit", "The open-source computer-use fleet for your Mac", `<repo-url>` | none |

The end card is made by the edit pipeline, not recorded. The old storyboard's "I filmed this video myself" end card is dropped; see §7.

## 2. The agents and the exact wording

Requests are typed, so the take never depends on the mic or room noise, and the music has no voice to fight. `shoot.sh` sends the first request of each take with `wingsuit do "…"` while Wingsuit is open (it goes through the app, where you see it and can stop it). Answers, `stop` and `just do it` are typed by you in the pill on the script's cue: Wingsuit only takes those from you. The wording is casual, the way you'd ask a teammate.

| Take | Request, exactly | Agent | Its job | Apps |
|---|---|---|---|---|
| 1 | `put the offsite dates in dates.txt, RSVP me, and archive my old drafts` | A | Read the two options in `offsite.html`, ask which one, write it in `dates.txt`, then fill the RSVP and stop at Send | Safari (local file), TextEdit |
| 1 | (same request) | B | Make `Archive` in `~/WingsuitTests/launch` and move both `old-draft-*.txt` into it | Finder |
| 1 | answer `1` | A | | |
| 1 | `stop` during the countdown | A | | |
| 1 | `esc-esc` (keys, see §4) | all | Stop everything | |
| 2 | `how do I make this a PDF?` (TextEdit in front with `Launch notes.rtf`) | A | Teach mode: numbered steps, no action | TextEdit |
| 2 | `just do it` | A | Export `Launch notes.pdf` next to the rtf | TextEdit |
| 3 | Claude Code calls the MCP tool `do_task` with `zip the Archive folder in WingsuitTests` | A | Compress `Archive` in Finder | Terminal, Finder |

Whether the take-1 request splits into exactly two agents (A and B), and whether A asks "Which one?" rather than guessing, is **[confirm after shoot]**. If the fleet splits it three ways (dates, RSVP, archive), keep it: three ghost cursors make a better hook. Update the captions and the alt text to match. If A never asks, drop the ask from shot 3 and use the "Two agents" moment instead; never fake an ask.

The countdown's wording comes from `crates/pilot/src/copy.rs` (`confirm_title`): "Sending in 3 s" with no object, or "Sending {object} in 3 s". Put the exact pill text into the shot-4 caption after the take **[confirm after shoot]**.

**Things that stay out of frame:** the eval fixture sites from `evals/tasks/*/make-site.sh` (one shows made-up plan figures that a viewer could read as Wingsuit's own), any real browser tab, mail, messages, contacts or notifications.

## 3. Setup, once per shoot

All of this is safe: it touches only `~/WingsuitTests` and windows you open yourself.

1. **Demo files.** `scripts/launch/demo-setup.sh` rebuilds `~/WingsuitTests/launch` from scratch before every take (`--dry-run` to preview). It refuses any path outside `~/WingsuitTests/`. It makes `offsite.html` (two options and an RSVP form for "Sam Ortiz", `sam.ortiz@example.com`, whose Send button does nothing), an empty `dates.txt`, `plan.txt`, `old-draft-1.txt`, `old-draft-2.txt` and `Launch notes.rtf`.
2. **A clean screen.** Best: a separate macOS account called `Demo`, so nothing personal can be on screen. If you shoot in your own account instead, do a privacy sweep: quit or hide every app that isn't in the shot, hide desktop icons, auto-hide the Dock, clear Safari's favourites bar and tab bar to the one local tab, and check the menu bar.
3. **Do Not Disturb on**, notification previews off.
4. **Display** scaled to about 1440×900 points ("Larger text" on a laptop), so the pill and the badges read at phone width.
5. **Windows**, opened in the background so nothing is stolen from you mid-take:
   - `open -g -a Safari ~/WingsuitTests/launch/offsite.html` (left half)
   - `open -g -a TextEdit ~/WingsuitTests/launch/dates.txt` (top right)
   - `open -g ~/WingsuitTests/launch` (Finder, bottom right)
   - Stickies, one empty note, small and frontmost (bottom right, not covering the others)
   - For take 2, `open -a TextEdit ~/WingsuitTests/launch/'Launch notes.rtf'` in front (teach mode works on the app you're in)
   - For take 3, a terminal with a clean prompt (`PS1='%~ %# '`), a big font and Claude Code with `wingsuit mcp` configured. Clear any line with a token, an email or a hostname.
6. **Wingsuit settings:** countdown 3 s, the pill where you like it (it's movable, so put it bottom centre for the shoot), and local-only if the picker hits cleanly on the shoot Mac. The panel footer names the model stack, so it must be true.
7. **Rehearse every request with `wingsuit do --dry-run "…"`** (it decides and shows but never acts). Fix a miss with clearer demo files or a skill replay, never by faking the result.

## 4. "You keep your keyboard" (the Stickies caret)

`key-poster` (built by `make -C shell`) types into the front app, but only if it's the one you name:

```
key-poster type "my own notes, still typing while it works…" --expect-frontmost com.apple.Stickies
key-poster esc-esc
```

Start the `type` a beat before the take's head trim, so the caret is already moving in frame 0. Send `esc-esc` on 15.0 s of the cut (shot 5).

`key-poster` needs Accessibility for the terminal that runs it. If that isn't already granted, **don't trigger the prompt mid-shoot**: type in Stickies by hand and press Esc Esc yourself. The shot is the same.

## 5. Takes per shot

Each take starts from a fresh `demo-setup.sh`. Record more than you need: live runs vary.

| Take | Shots | Raw length | Takes to record | Keep the best one where… |
|---|---|---|---|---|
| 1 | 1–5 | 60–90 s | 4–6 | both ghosts are visible together in the first second, the badges sit squarely on Option 1 and 2, the countdown is uncut, and every card flips to "Stopped" within a frame or two of Esc Esc |
| 2 | 6–7 | 20–40 s | 3 | the numbered steps are readable and the save sheet fills without a retry |
| 3 | 8 | 20–40 s | 3 | Claude's call and the outcome both fit on screen at once |
| B-roll | — | 5 s each | 1–2 | `storyboard.md` §6, with B1 (Screen Studio making-of) dropped |

`shoot.sh` writes the shoot log (`docs/launch/shoot-log.md`): for each take, the file, every event's time, every line Wingsuit printed, the cut's in points and captions. Add anything that went differently from this plan by hand.

## 6. How the screen is recorded

`shoot.sh` records with macOS's `screencapture -v` by default (nothing to install; it may ask once for Screen Recording). For a nicer raw file, use `--recorder screen-studio`: **Screen Studio**, full display, 60 fps, cursor visible.

What was checked from disk only (Screen Studio was not opened, 2026-12-16):
- `/Applications/Screen Studio.app` is version 3.7.5 (`com.timpler.screenstudio`), and it isn't running.
- Its preferences hold an account token key, so it has been signed into at some point. Whether the licence is active, and whether exports are watermarked, **could not be checked** without opening it. Check before the shoot.
- `createAutomaticZooms` is **on**. Turn it off: Wingsuit never moves the real pointer, so auto-zoom has nothing to follow and would zoom on your clicks instead.
- Its recordings folder is empty.

Use it only as a recorder. Export the raw take at 1440×900 or larger, **with no background, padding, zoom or cursor effects** (the pipeline adds the frame, the shadow and the captions). Save takes as `~/Movies/WingsuitLaunch/raw/take-N.mp4`.

**Fallbacks**, both unverified tonight:
- **ffmpeg** (`ffmpeg -f avfoundation -capture_cursor 1 -framerate 60 -i "<screen index>:none" take-N.mp4`). It needs Screen Recording for the terminal. `docs/reference` noted on 2026-12-15 that the terminal passed `CGPreflightScreenCaptureAccess()`, but avfoundation capture was **not run tonight**, on purpose, so it may still prompt. `screencapture -v take-N.mov` needs the same grant.
- **cua-driver** 0.76.3: `cua-driver recording start <dir> --video` writes `<dir>/recording.mp4`, and `cua-driver recording stop` ends it. Its daemon wasn't running, and `permissions status` would have started it, so neither was run. `docs/reference/cua-driver-mcp.md` says video may need macOS's one-time direct-capture consent. Treat it as untested.

Whatever records, the user grants any permission prompt; nothing in this plan triggers one on its own.

## 7. From raw takes to the final video

1. Put the takes in `~/Movies/WingsuitLaunch/raw/`.
2. `shoot.sh` sets each shot's `src` and `in` in `docs/launch/edit-list.json` from the stamps. To adjust a shot by hand, edit the file and run `cut-video.sh` directly (step 4); `shoot.sh --recorder none` would refill it from the stamps. A trimmed shot plays in real time. A shot only gets `"fit": "speed"` or `"ramp"` (with an `out`) over dead waiting, never across a glide, the countdown, the stop or the teach steps. `max_speed` is 2.0. A `hold` freezes the last frame.
3. Change any caption whose text differs from what the pill really said.
4. Cut it:
   ```
   scripts/launch/cut-video.sh docs/launch/edit-list.json --var repo_url=<repo-url>
   ```
   This writes `docs/launch/media/wingsuit-launch-16x9.mp4`, `wingsuit-launch-1x1.mp4` and `wingsuit-launch.srt`. It prints which shots were sped up: if any were, the alt text says "some waiting is sped up" and no post says "real time".
5. Watch both versions with the sound on and off.

**What we can honestly say about how it was made.** True today: the music is code in this repo (`scripts/launch/make-music.py`), and the cut, captions and cards are a script (`scripts/launch/cut-video.sh`) that Claude wrote and ran. The old line "I filmed this video myself" (Wingsuit pressing Record and Export in Screen Studio) is dropped: the recording is the user's, so don't claim otherwise. If phase 2 does have Wingsuit start and stop the recording through Screen Studio's menu, and the shoot log shows it, the posts may add it **[confirm after shoot]**.
