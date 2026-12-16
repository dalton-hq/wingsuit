# The X post

Date: 2026-12-16 · Status: final, ready to paste once the video is cut. The user posts it; no agent does.

**Placeholders** the user fills in:
- `<repo-url>`: the public GitHub URL (X counts any link as 23 characters);
- `<github-user>`: the GitHub account that owns the repo;
- `<N>`: a number from the shoot log, only where marked.

Lines marked **[confirm after shoot]** stay only if the final cut shows them (§4). Confirm each one against `docs/launch/shoot-log.md` (written by `scripts/launch/shoot.sh`: what Wingsuit really printed, and when), then delete the marker before posting.

Every post below is 280 or fewer by X's count (links are 23, an arrow or emoji is 2). `make test-launch` checks it (`scripts/launch/tests/test_posts.py`). The voice is the author's, first person, plain.

## 1. The main post (with the 30 s video)

```post
Wingsuit is an open-source computer-use fleet for the Mac.

Type or say what you need. Several agents do it at once, in the background, each on its own ghost cursor. Your cursor never moves.

Local models by default. MIT.

<repo-url>
```

If the main post goes alone (no thread), this one adds the one line people ask first:

```post
Wingsuit is an open-source computer-use fleet for the Mac.

Type or say what you need. Several agents work at once in the background, each on its own ghost cursor, while you keep your mouse and keyboard. Risky steps wait for you.

Local by default, MIT: <repo-url>
```

## 2. The thread (replies under the main post)

**2/5, how it works:**
```post
How it works: each agent reads one window as a short numbered list, straight from the accessibility tree. A small model on your Mac picks the next step, and cua-driver does it in the background.

No app jumps to the front. Nothing takes your focus.
```

**3/5, safety:**
```post
Anything risky (send, delete, pay, post) waits behind a countdown you can stop, and that rule lives in code, not in the model.

Esc Esc stops every agent. Password managers are never captured. Cloud models are off until you turn them on.
```

**4/5, how it compares:**
```post
How it compares:

Skydive (OpenAI) is closed, cloud-based and drives your real cursor.
opendive is open, but cloud-only and takes your cursor too.
freefall acts in the background too, but its default path sends speech and plans to the cloud.

Wingsuit: a fleet, local first.
```

**5/5, the making of and where it stands:**
```post
The video: typed requests so it works muted, music made in code, and Claude cut it on the beat with a script.

I wrote most of Wingsuit with Claude Code, and tested it myself. macOS 26, Apple silicon.

Issues and "it clicked the wrong thing" reports welcome.
```

**Optional, for agent builders** (post it as 6/6, or as a reply when someone asks):
```post
Other agents can drive it too. `wingsuit mcp` serves a do_task tool, so Claude Code (or anything that speaks MCP) can hand your Mac a task and get back what each step did.

That's the last request in the video.
```

**Optional, the real-time line** [confirm after shoot]. Post it only if `cut-video.sh` printed "sped up: nothing", and `<N>` is the raw take's time from the request to the first click, from the shoot log:
```post
No speed-ups in the video: every glide, the countdown and the stop are real time. From the request to the first click took <N> s on an M-series Mac.
```

## 3. Alt text for the video

Paste this into the video's alt text (X allows 1,000 characters). Change anything the final cut doesn't show [confirm after shoot].

```alt
A 30-second screen recording of a Mac with upbeat electronic music and captions. A typed request reads "put the offsite dates in dates.txt, RSVP me, and archive my old drafts". Two labelled ghost cursors, A and B, work at once while the person keeps typing in a sticky note. A reads a local offsite page and asks "Which one?" with numbered badges on two date options; the answer is 1, and the dates go into a text file. B files two old drafts into an Archive folder in Finder. On the RSVP form, a countdown reads "Sending in 3 s · Say stop to cancel", and typing stop cancels it, so nothing is sent. An agents panel opens, and Esc Esc stops every agent. In TextEdit, a how-to question gets numbered steps, then "just do it" exports a PDF. Claude, in a terminal, asks Wingsuit over MCP to zip the Archive folder. An end card reads "Wingsuit. The open-source computer-use fleet for your Mac" with the repo link.
```

If `cut-video.sh` reported any sped-up shot, add: " Some waiting is sped up." to the end.

## 4. Claim audit (before posting)

Each phrase stays only if it is true of the final video and the repo on posting day.

| Claim | True only if |
|---|---|
| "Several agents do it at once", "a fleet" | At least two ghost cursors are on screen together in the cut. [confirm after shoot] |
| "Your cursor never moves", "you keep your mouse and keyboard" | The real pointer is visible and parked in every shot, and the Stickies caret keeps typing in shots 1–3. [confirm after shoot] |
| "Local models by default", "Cloud models are off until you turn them on" | True of a fresh install: `privacy.local_only = true`, and Claude needs sign-in plus a consent question (README). Holds whatever stack the take used. |
| "Risky steps wait for you", "countdown you can stop" | Shot 4 shows the countdown and the stop. Code: `crates/pilot/src/risk.rs` matches the label whatever the model says. [confirm after shoot] for the on-screen part |
| "Password managers are never captured" | The default blackout list (1Password, Bitwarden, Keychain Access, Passwords) is in the README on posting day. |
| "Esc Esc stops every agent" | Shot 5 shows every card reading "Stopped". [confirm after shoot] |
| "Claude cut it on the beat with a script", "the music is code in the repo" | True now: `scripts/launch/cut-video.sh` and `scripts/launch/make-music.py`. |
| "requests are typed" | The take used typed input (the pill or `wingsuit do`), not voice. [confirm after shoot] |
| "That's the last request in the video" (MCP) | Shot 8 is in the cut and came through `wingsuit mcp` `do_task`. [confirm after shoot] |
| The comparison (4/5) | Each rival's README still says so on posting day. Source: `reports/Opendive and Freefall vs Wingsuit.md` (read 2026-12-15/16). Drop a line that no longer holds. |
| Any number | From the shoot log or a milestone report, with what it measured. No estimate is posted as a measurement: the report's 0.7–0.9 s end-of-speech-to-click figure is an estimate, so it is not used. |
| No "real time" claim | Unless `cut-video.sh` printed "sped up: nothing". |

Dropped from the old drafts: "I filmed this video myself" and anything about Wingsuit driving Screen Studio. The user records the screen (`shoot-plan.md` §6). Add it back only if the shoot log shows Wingsuit started and stopped the recording.
