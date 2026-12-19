# Launch-day traction plan (L5c)

Date: 2026-12-16 · Owner: L5c · Status: plan. It starts only after the gate (plan, "The gate before L6") and after L6 produced the video. The user does every post and every reply. Agents draft only.

The user named two channels: **X** and **Reddit**. Show HN and Product Hunt appear at the end (§5) as **optional** extras.

## 1. The sequence

The times are in UTC. Launch week is in winter, so ET = UTC−5 and PT = UTC−8. Launch day is a **Wednesday**. `reddit-post.md` §5 explains the times and their (weak) evidence.

### The day before (T−1)

The user:
- [ ] Opens `https://github.com/dalton-hq/wingsuit` logged out. The README loads, the demo GIF plays (`release-checklist.md` §4), and the quick start is correct.
- [ ] Sets the repo's About description, its topics (`macos`, `computer-use`, `voice-assistant`, `accessibility`, `local-llm`, `rust`, `mcp`) and its social preview image. The preview is a **real frame** from the video, not a generated image (`storyboard.md` §8).
- [ ] Turns on GitHub Discussions, or decides that issues are the only channel, and says so in the first comments.
- [ ] Sends the r/LocalLLaMA modmail (`reddit-post.md` §1), so there is an answer before Friday.
- [ ] Clears the 2 hours after each post in their calendar.
- [ ] Records the baseline counters (§4) at T−1.

### Launch day: Wednesday

| UTC | ET | Step | Who |
|---|---|---|---|
| 13:45 | 08:45 | Final check: the claim audit is filled in (`x-post.md` §4), `count-post.py` exits 0, and the alt text matches the cut | user, with the X owner |
| **14:00** | **09:00** | **X goes first.** Post 1/3 with the native video and the alt text. Post 2/3 (the B1 making-of) and 3/3 follow as replies within 2 minutes. If the music is option C, its credit goes in a reply right away. Pin post 1 to the profile. | user |
| 14:00–16:00 | 09:00–11:00 | Reply window on X (§2) | user |
| 14:30 | 09:30 | Add the X post's link to the README demo slot. That is one `docs:` commit, pushed by the user. | user |
| **18:00** | **13:00** | **r/SideProject** native video post, then the author's first comment within a minute (`reddit-post.md` §3a and §4) | user |
| 18:00–20:00 | 13:00–15:00 | Reply window on r/SideProject (§2). Check X again at 19:00. | user |
| 21:00 | 16:00 | **r/rust:** the weekly-thread comment (`reddit-post.md` §3c). It can also go on Thursday. | user |
| 22:00 | 17:00 | Record the counters (§4). Read every open thread once more. | traction owner drafts, user reads |

**Why X goes first:**
- X carries the strongest claim ("I filmed this video myself"), the native video and the thread, so the post people share is the one that says what Wingsuit did.
- Reddit comes four hours later, after the X thread has surfaced the obvious questions. The Reddit first comment can then answer them up front.
- Keeping the posts apart means the author is never answering two threads in their first hour.

### Thursday and Friday

- **Thursday:** fix the cheap bugs that people reported, each as its own TDD commit, and reply in the original threads with the commit link. Don't post anything new.
- **Friday 15:00 UTC (10:00 ET):** **r/LocalLLaMA**, only if the moderators said yes (`reddit-post.md` §3b). The reply window is 15:00–17:00 UTC.

### Later

- **r/macapps**, on the first Monday at 14:00 UTC once it is eligible: ≥ 100 stars, the account's karma and age, and post approval (`reddit-post.md` §1).
- **r/MacOS**, optional, on a Saturday (UTC), once the repo can be called established.
- A **follow-up X post** only for real news: a release, a notarized DMG, a new benchmark. Never a repost of the launch.

## 2. Replying in the first hours

The first 2 hours after each post decide most of its reach, so the author stays in the thread.

**Speed and coverage:**
- Reply to every top-level comment within about 15 minutes for the first 2 hours. After that, check every 1–2 hours until the end of the day.
- Answer the question that was asked, in two to four sentences, with one link to the exact doc section. Don't paste a wall of text.
- Upvote nothing of your own, and ask nobody to upvote. Hacker News forbids it ("Please don't ask friends to upvote or comment", [Show HN guidelines](https://news.ycombinator.com/showhn.html)), and Reddit treats vote manipulation as a site-wide violation. Use no alternate accounts.

**Tone:**
- Write as a human, in your own words. Drafts from §3 are starting points (`reddit-post.md` §0.1). r/LocalLLaMA and r/rust remove LLM-written copy.
- Agree with what is true. If a critic is right, say "you're right", and file an issue or fix it.
- Say "I don't know yet" rather than guess. Give no estimates without the word "estimate".
- Never argue with moderators. If a post is removed, read the removal reason, fix it if the rule allows a repost, and otherwise let it go.

**Bug reports:**
- Thank the reporter, ask for `wingsuit doctor --json` (with names and paths removed) and the macOS version, and open an issue or ask them to.
- Link the issue in the thread. When it's fixed, reply with the commit.

**Hostile or bad-faith comments:** answer once, factually, or not at all. Never answer twice.

**Escalate to the user before replying** (if a subagent is drafting) when a comment:
- claims a security or privacy problem → point to `SECURITY.md`'s private reporting, and don't debate details in public;
- claims a license problem;
- involves a named person or company;
- asks about money, funding or a job.

## 3. Ready replies

Each is a fact-checked starting point, to be rewritten in your own voice. The sources are the README, `docs/architecture.md`, `docs/permissions.md` and `docs/reference/*.md`.

**"What gets sent to the cloud?" (privacy)**
> By default, nothing. A fresh install has `privacy.local_only = true`, and in that mode the core and every model client only connect to loopback addresses; a test checks it. If you opt in to Claude (you sign in, then answer a one-time question), it sends text for composed replies and plans, and, for "deep think" only, a screenshot of the one window an agent is working in. Apps on the "Never look at" list (1Password, Bitwarden, Keychain Access, Passwords by default) are never captured or sent. Traces stay on your Mac and hold timings and short text, no audio or screenshots. Details: README › Privacy.

**"Is it really local?"**
> Yes, by default. Speech-to-text is Apple's on-device transcriber, voice activity and end of turn are Silero and Smart Turn running in the core (ONNX), the picker is Kev on MLX at 127.0.0.1:8080, and text and vision fallback are Ollama models. With local-only on, the core refuses a non-loopback endpoint at start. You can check it yourself: run it with your network off, or watch it with Little Snitch or LuLu. Two downloads happen at install time: the models and cua-driver's installer.

Before using that last sentence, confirm exactly what `./install.sh` downloads (the README install steps).

**"What's the license?"**
> Wingsuit is MIT. It depends only on permissively licensed code; `make deny` fails the build on GPL or AGPL. cua-driver, which does the clicking, is MIT and installed separately. Silero VAD is MIT, Smart Turn is BSD-2-Clause. The models you pull (Kev, qwen, Holo) carry their own licenses; THIRD_PARTY.md lists them.

Fill in the model licenses from `THIRD_PARTY.md` (L1) before launch. This file does not state them, because they were not verified here.

**"Which macOS versions? Intel?"**
> macOS 26 or later on Apple silicon only. The speech-to-text APIs it uses are macOS 26 APIs, and the default picker runs on MLX, which needs Apple silicon. The defaults target a 16 GB Mac; with 32 GB or more it uses bigger local models (Kev 4B for the picker). No Intel and no older macOS for now.

**"Why does it need Accessibility, Input Monitoring and Screen Recording?"**
> Four permissions, asked once in the Setup window. Microphone, to hear you. Accessibility, so agents can read windows and press buttons in the background. Input Monitoring, for Esc Esc and to notice when you touch a window an agent is using, so it steps back. Screen & System Audio Recording, to capture only the one window an agent is working in. It doesn't need Full Disk Access or an admin password. docs/permissions.md explains each.

**"Isn't this just AI slop, since an AI wrote it?"**
> Most of the code was written with Claude Code; I directed the design, reviewed it and own the result, and the commits say so. What I'd point to instead of a promise: `make test` is hermetic and runs in CI, every number in the reports says how it was measured, and the license gate and the privacy test are in the build. If something is wrong, an issue with the steps is the fastest way to get it fixed.

**"How is this different from Skydive / freefall / opendive?"**
> Skydive drives the on-screen cursor from a live video feed of your desktop. Wingsuit reads one window's accessibility tree, picks with a small local model, and acts in the background with a ghost cursor per agent, so you keep your mouse and keyboard. freefall also acts in the background by default, but its default app path uses cloud transcription and a cloud planner; Wingsuit's default is all local. I haven't measured any of them head to head yet.

Check each rival line against that rival's current README on the day (`reddit-post.md` §3d).

**"How fast is it?"**
> Numbers from the milestone reports, each labelled measured on a real Mac or bench: `<N_decide_p50>`, `<N_eot_p50>`, `<N_click_p50>` (the click includes a deliberate 180 ms cursor glide so you see it first). Fill these in from Task 42 only.

**"Did it really film the video itself?"**
> Answer only from `docs/launch/shoot-log.md`. State the human steps if there were any. If the log shows a human step the post didn't mention, say so and correct the post.

## 4. What to measure

Use public counters only, recorded at T−1 (the baseline), T+1 h, T+6 h, T+24 h, T+72 h and T+7 d after the X post. Keep the log in `~/WingsuitLaunch/traction.csv`, outside the repo. The traction owner reads the counters with read-only `gh` calls after the gate; no agent writes anywhere.

| Metric | Where it comes from | Command (read-only) |
|---|---|---|
| GitHub stars | The public counter on the repo page | `gh api repos/dalton-hq/wingsuit --jq .stargazers_count` |
| Forks, watchers, open issues | Public counters | `gh api repos/dalton-hq/wingsuit --jq '[.forks_count,.subscribers_count,.open_issues_count]'` |
| Release downloads | Each release asset's public `download_count` | `gh api repos/dalton-hq/wingsuit/releases --jq '.[] \| .tag_name as $t \| .assets[] \| [$t,.name,.download_count]'` |
| Clones and unique cloners | GitHub's traffic data. It is **visible to the repo owner only** (Insights › Traffic) and kept for 14 days, so record it daily. | `gh api repos/dalton-hq/wingsuit/traffic/clones --jq '[.count,.uniques]'` |
| Views and referrers | The same traffic data (owner only, 14 days). Shows which channel sent people. | `gh api repos/dalton-hq/wingsuit/traffic/popular/referrers` |
| X | The view, like, repost and reply counts shown publicly on the post | read on the post |
| Reddit | Score, upvote ratio and comment count shown on each post | read on the post |

Clones and views are not public counters, but the owner can read them, and they are the only way to see clones. Treat them as owner-only figures, and never publish a screenshot of the traffic page.

**How to read the numbers:**
- Stars per channel come from comparing star jumps with posting times, and from the referrers list. Don't read one hour's spike as a trend.
- Release downloads count only once a notarized DMG exists (`release-checklist.md` §7). Before that, `./install.sh` from a clone is the install path, so clones are the install signal.
- Context only, not a target: freefall reported 6,145 stars on its first day (comparison report). Launches differ in audience, timing and promotion.

## 5. Optional extra channels (not asked for)

The user named only X and Reddit. These are listed so the decision is explicit. Neither is in the plan unless the user adds it.

- **Show HN (optional).**
  - The rules: Show HN is "for something you've made that other people can play with", and "If your work isn't ready for users to try out, please don't do a Show HN". The title begins with "Show HN". "Please don't ask friends to upvote or comment" ([Show HN guidelines](https://news.ycombinator.com/showhn.html)).
  - Wingsuit qualifies once a stranger can install it from the README. A notarized DMG makes it much easier to try than a build from source.
  - Write the text yourself, with no hype words, and stay in the thread for the first 2 hours.
  - The timing advice for HN found in this research is anecdotal (weekday mornings ET), so it is not repeated here as a rule.
- **Product Hunt (optional).** Not researched for this plan. If the user wants it, read Product Hunt's own launch guidelines first. It is the channel least suited to an install-from-source developer tool.
