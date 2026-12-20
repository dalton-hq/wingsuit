# Storyboard: the 30-second launch video (L3)

> **Superseded in part (2026-12-16):** the shot content (Mail, Numbers, a demo mail account) moved to safe, fake tasks in `shoot-plan.md`, and the self-filming claim and the recorded end card are dropped. The beat grid, the shot lengths and the cut rules here still hold. `edit-list.json` is the cut.

Date: 2026-12-16 · Owner: L3 · Status: draft for the gate rehearsal

## 1. The idea in one line

**Wingsuit films its own launch video.** Claude, in a terminal, types requests to Wingsuit over MCP. Wingsuit runs two agents at once with ghost cursors while the real cursor never moves. Risky steps wait behind a countdown. The video ends on the claim and the repo link.

The hook has to work with the sound off, because X autoplays muted. So the first frame is already in motion, and the bar's live text tells the viewer what is happening.

**The hook (bar 1) is H1 from `hooks.md`:** product first, mid-motion. In frame 0, the typed request is already in the bar, the tagged ghost cursor A is gliding toward Reply, and the user's own caret is still typing in Stickies. On lowkey.so, 4 of the top 10 launch posts by X impressions show a tagged demo within 10 s, and the library's median first demo is at 22 s ([lowkey.so guide](https://lowkey.so/guides/most-viewed-launches)). Ours starts at 0.0 s. The 128 BPM grid is unchanged: H1 fills bar 1 exactly as shot 1 did. `hooks.md` has the five candidates and the reasons for the pick.

## 2. Beat grid

- **Tempo: 128 BPM, 4/4.** One beat is 0.469 s and one bar is 1.875 s, so 16 bars make exactly 30.000 s.
- **Phrases** are 4 bars (7.5 s). Cuts land on bar lines, and big changes land on phrase lines: 0.0, 7.5, 15.0 and 22.5 s.
- If the chosen track has a different tempo, `music.md` §4 gives the conversion. Move every cut to the nearest bar line of the new grid and keep the shot order.

| Bar | Starts at | Bar | Starts at |
|---|---|---|---|
| 1 | 0.000 | 9 | 15.000 |
| 2 | 1.875 | 10 | 16.875 |
| 3 | 3.750 | 11 | 18.750 |
| 4 | 5.625 | 12 | 20.625 |
| 5 | 7.500 | 13 | 22.500 |
| 6 | 9.375 | 14 | 24.375 |
| 7 | 11.250 | 15 | 26.250 |
| 8 | 13.125 | 16 | 28.125 (end card, ends at 30.000) |

## 3. Shots

The input is "typed" because the director (Claude) sends it with `wingsuit do` or the MCP `do_task` tool. The bar shows it word by word, just as it shows speech. Nothing is spoken aloud, so the take never depends on the mic, and the music has no voice to compete with.

| # | Time (s) | Bars | Input to Wingsuit | On screen | Feature shown |
|---|---|---|---|---|---|
| 1 | 0.000–1.875 | 1 | `reply to Dana that I'm in and send it, then update the Q4 totals` (already in the bar) | **The hook (H1, `hooks.md`).** The frame opens mid-motion: the bar is in **Acting**, the request is in its text, and ghost cursor **A**, with its tag, is already gliding toward Mail's Reply button. The Stickies note in front is already being typed into (`key-poster type` starts before the head trim), so the user's caret moves in frame 0. The real pointer is small and parked in the bottom-right corner. On the downbeat at 0.94 s, ghost **B** leaves for Numbers. The bar text and the tag must be readable at phone width, muted (`hooks.md` §3). | Typed request; two ghost cursors launching; your keyboard stays yours |
| 2 | 1.875–5.625 | 2–3 | (same request) | Ghost A clicks Reply. Composed text streams into the reply: "Sounds great, I'm in. See you Thursday." The bar shows "Two agents" with one dot per agent. | Background acting; composed text streaming |
| 3 | 5.625–9.375 | 4–5 | (same request) | Ghost B is in Numbers on `Q4.numbers`. The **ask** mark puts badges 1 and 2 on the Revenue and Costs totals, with the card "Which one?". At 7.5 s (a phrase line), the input `1` arrives. The Revenue total updates and gets a **highlight** with the caption "Updated Q4 Revenue". Meanwhile, the Stickies note in front keeps filling with text typed by `key-poster` ("my own notes, still typing…"; it started in shot 1), to show that you keep working. | Ask with badges; highlight; you keep your keyboard |
| 4 | 9.375–13.125 | 6–7 | (same request) | Back to A in Mail. The **soft confirm**: Send is circled, and the toast reads "Sending in 3 s · Say stop to cancel · Stop". The bar turns sand with a countdown ring. At 11.25 s the input `stop` arrives, and the toast reads "Cancelled. Nothing was sent." | Risky step waits for you; stop works |
| 5 | 13.125–16.875 | 8–9 | (click the bar; the director clicks it) | The **agents panel** opens: "You said", card A (Mail, its steps checked, "Send: cancelled") and card B (Numbers, done), with **Stop all** at the top and the model-stack footer. At 15.0 s (a phrase line), `key-poster esc-esc` runs, and both cards read "Stopped" within a frame or two. | Agents panel; Esc Esc stops everything |
| 6 | 16.875–20.625 | 10–11 | `how do I export this as a PDF?` (TextEdit is in front, showing `Launch notes.rtf`) | **Teach mode.** Numbered steps "1 File › 2 Export as PDF…", a circle on File and an arrow-and-note "Start here". At 18.75 s the input is `just do it`. | Teach mode, then "just do it" |
| 7 | 20.625–24.375 | 12–13 | (just do it) | Ghost A glides through File › Export as PDF… and the save sheet fills in `Launch notes.pdf`. A **highlight** reads "Saved to Desktop". | Acting in a menu with no stolen focus |
| 8 | 24.375–28.125 | 14–15 | (director) | **Claude at its side.** The terminal window (a demo user, a clean prompt) is in frame with Claude's transcript: `wingsuit.do_task("in Screen Studio, finish the recording")`, then `{"outcomes":[…"done"]}`. Ghost cursor **A** moves to Screen Studio's menu-bar item. The take really ends here. | MCP: another agent drives Wingsuit |
| 9 | 28.125–30.000 | 16 | — | **The end card**, a full-screen page: the Wingsuit chevron, then "I filmed this video myself.", then "Wingsuit · open source · MIT · local by default", then `<REPO_URL>`. The music's last hit lands at 28.125 s and fades out by 30.0 s. | Claim and call to action |

### Why this order
- **Shots 1–5** are one request, "reply to Dana … then update the Q4 totals", which is the design PDF's hero moment. The real take for it is one continuous run, so it shows true latency.
- **Shots 6–7** are a second request, and **shot 8** is the last thing that happens before recording stops.
- **The end card is recorded live.** As the last action of the take, the director opens `docs/launch/cards/end.html` full screen (`open` is fine here: the director, not a Wingsuit agent, brings it forward). Screen Studio may have no title tool (`screen-studio.md` §2), so the card is part of the recording. That keeps "I made this" true, because no other editor touches the video.

## 4. The raw take and the cut map

A live take runs longer than 30 s. Model calls, glides and the 3 s countdown take real time. Expect a raw take of **60–90 s**. Wingsuit then cuts it in Screen Studio (`screen-studio.md` §4, steps 6–8):

| Rule | Detail |
|---|---|
| Keep real time inside each shot | Never speed up a ghost-cursor glide, a countdown, the Esc Esc stop or the teach steps. The viewer has to see real speed, because speed is the product's first claim. |
| Cut **between** shots | Remove the waits between requests: model warm-up, the director's typing, panel open and close. Each cut lands on a bar line. |
| Speed-ups, only if needed | One at most, only over dead waiting (for example the composed reply streaming slowly), at most 2×. If one is used, the alt text says "parts sped up 2×", and the post must not say "real time". |
| Head and tail | Trim so the first frame is mid-glide (shot 1) and the last frame is the end card. |
| The 3 s countdown | 3 s is 1.6 bars. Shot 4 is 2 bars, so the whole countdown fits uncut from toast to "Cancelled". If the take shows more than 3.75 s, trim before the toast, never inside it. |

The L6 shoot log records the raw timecodes for each shot. L2's commands use those numbers.

## 5. Demo setup (fake data only)

**A separate macOS user account, `Demo`.** This is the strongest guard: none of the user's real mail, files, menu-bar apps, contacts or notifications can be on screen.

| Item | Setup | Notes |
|---|---|---|
| macOS user | `Demo` (standard user). Full name "Demo", and a neutral account picture. | Created by the user. Wingsuit and cua-driver are installed from the public repo with `./install.sh`, which is also the install test. The Wingsuit permissions are granted in this account (four prompts, once). Screen Studio gets its own grant. |
| Wallpaper and desktop | A plain dark gradient, no desktop icons (`defaults write com.apple.finder CreateDesktop false` in the Demo account), and the Dock auto-hidden | Screen Studio adds its own background around the recording |
| Display | Scaled to "Larger text" (about 1440×900 points on a laptop), so the UI is readable at 1080p without zooms | Auto-zoom stays off (`screen-studio.md` §4, step 9) |
| Window layout | Mail on the left half, Numbers on the top right, and Stickies small at the bottom right and frontmost for shots 1–5. Before shot 6, the director brings TextEdit to the front (teach mode works on the app you are in); that moment is cut. Nothing overlaps the targets of shots 2–4. | Overlay marks have to stay visible. Lay the windows out once with the director and save the frames in the shoot log. |
| Focus | Do Not Disturb on, and notification previews off | No banners mid-take |
| Menu bar | Only Wingsuit, Screen Studio, the clock and the battery | Set in the Demo account. Wingsuit's chevron shows the agent count. |
| Mail | One mail account made for the demo only, for example `wingsuit.demo.<n>@<free mail provider>`, display name "Wingsuit Demo". Its inbox has three seeded messages: **"Dana Reyes"** with the subject "Team dinner Thursday?", and two filler messages. Send these from a second demo mailbox, never from a real one. | Nothing is ever sent: shot 4 always stops at the countdown. Real names, real addresses and the user's Mail test address never appear. |
| Numbers | `~/Documents/Q4.numbers`, a table with Region, Revenue and Costs, four fictional regions, made-up figures and a totals row | Built at the gate from the fixture `docs/launch/demo-data/q4.csv` (L3 deliverable). |
| TextEdit | `~/Documents/Launch notes.rtf`, three lines of lorem-style launch notes | From `docs/launch/demo-data/launch-notes.rtf`. |
| Stickies | One note in front, empty, which `key-poster type` fills | It shows that "you keep working". |
| Terminal | A clean zsh prompt (`PS1='%~ %# '`), a large font, and a dark theme. Claude Code runs in it with Wingsuit's MCP server configured (`wingsuit mcp`). | The Demo account means the paths show `/Users/Demo`. Before shot 8, clear any line that shows a token, an email or a hostname. |
| Cards | `docs/launch/cards/end.html`: a static page with no network requests, made with the system font and the chevron as inline SVG | An L3 deliverable. The `<REPO_URL>` is filled in at the gate. |
| Wingsuit settings | The countdown at 3 s, cursor speed at the default 180 ms, the bar at bottom center, and **local-only** if the picker is good enough on the demo Mac. If Claude's roles are on, consent was given in the Demo account. | The footer names the model stack. It must be true. |

**Fake names in use:** Dana Reyes, Sam Ortiz, and the regions North, South, East and West. They must not match anyone in the user's contacts. Check that at the gate.

## 6. B-roll shot list

These are short extra clips, recorded in separate takes with the same Demo setup. They are for the README slot, the thread's second and third posts, and cut-ins if a main shot fails.

| # | Clip | Length | Why |
|---|---|---|---|
| B1 | The making-of: Screen Studio's editor while Wingsuit adds the music and presses Export (ghost cursor on the Export button). Recorded with macOS's own screen recorder (`screencapture -v`, which raises its own Screen Recording grant for the terminal, so the user is present). | 6–8 s | Proof for the claim "I edited and exported this". Goes in the second post of the thread. |
| B2 | A close-up of the bar going through Idle → Listening → Thinking → Acting → Confirm → Idle | 4 s | README GIF, and a cut-in |
| B3 | Three agents at once: TextEdit, Notes and Numbers, each with a named ghost cursor (A · typing, B · waiting for you, C · done) | 5 s | The "many agents" shot, if the main take only shows two |
| B4 | A stop with its plain reason in the pill ("I kept doing the same thing, so I stopped.") | 3 s | Honesty about failure. Thread material. |
| B5 | `wingsuit doctor` all green in the terminal | 3 s | "It installs in one command." Thread material. |
| B6 | The Settings › Safety page with the Confirm-before checkboxes and the "Never look at" list | 3 s | Privacy post in the thread |
| B7 | The latency dashboard (`docs/latency/index.html`) scrolling | 3 s | "Every stage has a number." |

## 7. Risks this storyboard depends on

- **The picker has to hit cleanly in a live take.** Run every request in shots 1–8 with `wingsuit do --dry-run` at the rehearsal. Fix any miss with a skill replay or clearer demo data, never by faking the result.
- **Screen Studio's auto-zoom tracks real clicks, and Wingsuit makes none.** So auto-zoom is off, and the display is scaled up instead.
- **Shot 8 needs Screen Studio's stop route to work through Wingsuit.** If it doesn't, shot 8 shows Claude's call to `do_task` for a different action, and the user stops the recording with the shortcut. The claim audit records that.

## 8. Only if needed: Higgsfield (B-roll or a cover frame)

The video is a real screen recording, and its claims are about what really happened (`x-post.md` §4). Generated footage never stands in for a product shot. Higgsfield is a fallback for **non-product** material only, and nothing is generated during prep.

**When to use it (the trigger).** Use it only if all of these are true:
- a shot that is **not** the product can't be filmed for real. The cases are:
  - a cover frame (the X video thumbnail or the README poster) that the real frames can't supply, because no frame of the take reads well as a still at phone size;
  - an abstract B-roll insert for the thread or Reddit, such as a wingsuit flyer in the sky behind the end-card text;
- the shot would not show Wingsuit's UI, a Mac desktop, a cursor or an app. A generated "product shot" would be a fake demo. That is never allowed.
- the user agrees before anything is generated.

Every B1–B7 clip in §6 is filmed for real. None of them falls under this section.

**Which skill or command.** Use the `higgsfield-generate` skill, run by the subagent that owns the video (plan, "Owners after the gate"):
- **cover frame or still:** its image default, **GPT Image 2.6**;
- **B-roll clip:** its video default, **Seedance 2.5** (text-to-video, or image-to-video from a real frame used as the style reference).

Keep the prompt and the model name in `docs/launch/shoot-log.md`.

**Check before using the output in a public post:**
- **Ownership and commercial use.** Higgsfield's help center says, citing §4.4 of its [Terms of Use](https://higgsfield.ai/terms-of-use-agreement), that it "does not claim ownership of your inputs or outputs, and does not restrict the commercial use of outputs", for all users ([who owns my generations](https://higgsfield.ai/creator-hub/help-center/account-and-privacy/who-owns-my-generations-and-can-i-use-them-commercially), read 2026-12-16). Save the Terms page as a PDF next to the music license (`docs/launch/music-license/`) on the day you generate.
- **Watermarks.** Some plans embed a watermark at generation, and "paid plans include watermark-free downloads" (same page). A watermarked frame is not used.
- **Training.** Under the same §4.4, Higgsfield may train on what you upload and generate, unless you have an Enterprise agreement. So the input is a public frame or a plain-text prompt, never a frame with personal data.
- **Not exclusive.** Others may get "the same or similar outputs" (same page). That is fine for B-roll, but don't use a generated image as a logo or a brand mark.
- **Disclosure.** Wherever a generated insert appears, the post or the alt text says so ("cover image generated with AI"). The claim audit never counts it as something Wingsuit filmed. r/LocalLLaMA, r/rust and r/opensource remove content that looks AI-generated (`reddit-post.md` §1), so Reddit posts use only the real video.
