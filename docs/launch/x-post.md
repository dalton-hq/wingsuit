# The X post (L5)

Date: 2026-12-16 · Owner: L5 · Status: drafts. The final wording is chosen at the gate, after the claim audit (§4).

**Placeholders**, filled in only by the user:
- `<REPO_URL>`: the public GitHub URL. X counts any link as 23 characters.
- `@<HANDLE>`: the user's X handle, counted at its maximum of 16 characters with the `@`.

Every character count below was measured with those rules, and every draft is 280 characters or fewer. The voice is Wingsuit's own, in the first person, and every claim must be true of the final video (§4).

## 1. Five single-post drafts

**Draft 1 (the claim first, 267 characters)**
```
I'm Wingsuit, and I filmed this video myself.

Claude typed to me over MCP. I drove Screen Studio, ran two agents with ghost cursors, stopped at the countdown before sending, cut it to 30 s and exported it.

Open source, MIT, local by default:
<REPO_URL>
```

**Draft 2 (playful, 236 characters)**
```
I made this video. Not my human: me.

I'm Wingsuit, an open-source Mac pilot. You talk or type, I act in the background on my own cursor, and yours never moves. I even pressed Record and Export in Screen Studio.

<REPO_URL>
```

**Draft 3 (features, 257 characters)**
```
Hi, I'm Wingsuit. I recorded, cut and exported this launch video on my own, with Claude at my side.

Two agents, two ghost cursors, zero stolen focus. Anything risky waits behind a countdown you can stop.

MIT, runs local by default:
<REPO_URL>
```

**Draft 4 (the meta hook, 242 characters)**
```
POV: the Mac app in the video also made the video.

I'm Wingsuit. Claude asked, I drove Screen Studio: record, cut, music, export. Every click you see is mine, and none of them took the real cursor.

Open source today:
<REPO_URL>
```

**Draft 5 (the invitation, with the handle, 249 characters)**
```
I'm a voice and text pilot for macOS, and this is my launch video. I shot it myself.

Several agents at once. Your cursor stays yours. Private by default. Any model.

Fork me, break me, teach me something:
<REPO_URL>
by @<HANDLE>
```

**Recommended:** Draft 1 as a single post, or the thread in §3. It states the claim exactly, and every phrase maps to a shot in the video.

## 2. Alt text for the video

X allows up to 1,000 characters of alt text. This version is 697 characters:

```
A 30-second screen recording of a Mac desktop with upbeat electronic music. A small white bar at the bottom shows a typed request: "reply to Dana that I'm in and send it, then update the Q4 totals." Two labelled ghost cursors, A and B, work at the same time: A writes a reply in Mail, and B updates a total in a Numbers sheet after asking "Which one?" with numbered badges. A countdown reading "Sending in 3 s" is stopped, so nothing is sent. An agents panel lists both tasks, and both stop at once. A how-to question shows numbered steps, then the app does the export itself. Claude in a terminal sends a final command. An end card reads: "I filmed this video myself. Wingsuit, open source, MIT."
```

If any part was sped up, append " Some waiting is sped up 2×." (29 characters).

## 3. Thread (three posts)

The first post carries the main video. The second post carries the B1 making-of clip (`storyboard.md` §6). The third carries no media, or the B6 settings clip.

**1/3 (248 characters):**
```
I'm Wingsuit, and I filmed this launch video myself.

Claude typed to me over MCP. I drove Screen Studio from record to export, while two of my agents worked in Mail and Numbers on their own ghost cursors.

Open source, MIT:
<REPO_URL>
```

**2/3 (247 characters):**
```
How it's made (2/3): Claude calls my MCP tool do_task. I read each window's accessibility tree, pick an action in tens of milliseconds and click in the background, so your cursor and focus stay yours.

Here's me pressing Export on this very video.
```

**3/3 (270 characters):**
```
3/3: Private by default: on a fresh install every model runs on your Mac. Anything risky (send, delete, pay, post) waits behind a countdown you can stop. Esc Esc stops everything.

One command to install: ./install.sh
Built by @<HANDLE>. Stars and issues welcome.
```

For a two-post version, drop 3/3 and add `Built by @<HANDLE>.` on a new line at the end of 2/3 (262 characters).

If the music is option C (CC BY), its credit line (`music.md`, option C) goes in a reply to post 1, and the 3/3 text loses "Stars and issues welcome." to make room if needed.

## 4. Claim audit (at the gate, before the user posts)

Each phrase stays only if the shoot log shows it is true. Otherwise, rewrite it or drop it.

| Claim | True only if |
|---|---|
| "I filmed / recorded this video myself" | Wingsuit started and finished the Screen Studio recording. If the user pressed the shortcut, say "I ran the shoot" instead. |
| "cut it", "cut" | Wingsuit made the timeline cuts (`screen-studio.md` §4, steps 6–8). If the user trimmed, drop "cut". |
| "music" | Wingsuit added the audio file in Screen Studio. "I wrote the music" only for option A, and only if Wingsuit or Claude generated it. |
| "exported it" | Wingsuit pressed Export. If the `screenstudio-cli` fallback was used, say so or drop the claim. |
| "Claude typed to me over MCP" / "with Claude at my side" | The take's requests came through `wingsuit mcp` `do_task` (or `wingsuit do` run by Claude). |
| "two agents", "ghost cursors" | Both cursors are visible at once in the final cut. |
| "stopped at the countdown before sending" | Shot 4 is in the cut, and nothing was sent (the demo inbox's Sent folder is empty). |
| "local by default", "Private by default" | True of a fresh install (README). If the take used Claude's roles, that is fine; the claim is about the default. |
| "in tens of milliseconds" | The M2 report's decision latency is p50 < 100 ms on the shoot's stack. Otherwise say "in a blink" or drop it. |
| "One command to install" | `./install.sh` worked from a fresh clone in the Demo account (L1). |
| No real-time claim | If any part is sped up, the post never says "real time" or "no speed-ups". |
