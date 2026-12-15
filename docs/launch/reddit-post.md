# The Reddit posts (L5b)

Date: 2026-12-16 · Owner: L5b · Status: drafts and rules research. Nothing is posted by an agent. The user posts from their own account after the gate (plan, "The gate before L6").

**Placeholders**, filled in only by the user at the gate:
- `<REPO_URL>`: the public GitHub URL;
- `<github-user>`: the GitHub handle shown as the author;
- `<VIDEO>`: the exported 30 s video file (`~/Movies/WingsuitLaunch/wingsuit-launch-30s.mp4`);
- `<N>` values: numbers taken from the Task 42 milestone reports, never from this file.

## 0. Read this before using any draft

1. **Write the final text yourself.**
   - r/LocalLLaMA's rules say "Completely/primarily LLM generated copy, code is not allowed".
   - r/rust says "Submissions appearing to contain AI-generated content may be removed at moderator discretion".
   - These drafts were written by an agent. Use them as a fact sheet and an outline. The Wingsuit author rewrites every post and comment in their own words before posting. The same goes for replies in `traction.md`.
2. **Disclose the AI-assisted build. It is true and it is in the history:**
   - most commits end with a `Co-Authored-By: Claude …` line;
   - the repo's `CLAUDE.md` is agent instructions.

   Every post says so plainly. Hiding it would be found within the hour and would cost more than the disclosure.
3. **Disclose that you built it.** Every subreddit below requires or expects that.
4. **Numbers come from the milestone reports only** (Task 42: M0–M4). Label each one "measured on a real Mac", "bench, synthetic input" or "estimate". The comparison report shows the difference matters: its end-of-speech-to-click figure is an **estimate**, so it is never quoted as measured.
5. **The "Wingsuit made its own video" line is conditional.** Keep it only if `docs/launch/shoot-log.md` and the claim audit (`x-post.md` §4) show L6 produced the video that way. Each draft marks it with **[IF L6]**. If a human step was logged, use the claim audit's weaker wording (for example "I ran the shoot") or drop the line.
6. **Re-read each subreddit's live rules page on posting day** (§1 links). Reddit refused automated reads of its rules pages during this research ("You've been blocked by network security"). So §1 quotes the rules as archived by rule trackers that read `rules.json`, with their check dates. Moderators can change rules at any time.

## 1. Which subreddits, and their rules

### Chosen

| Subreddit | Fit | Role | When |
|---|---|---|---|
| **r/SideProject** | "Sharing and getting constructive feedback on side projects" | the main Reddit launch post, with the video | launch day |
| **r/LocalLLaMA** | The default stack is all local: Kev, Silero, Smart Turn, Ollama | a technical post with the stack and the numbers | **only if the moderators say yes** (rule 3 below) |
| **r/rust** | The core is 10 Rust crates | a comment in the weekly "What's Everyone Working on this Week?" thread, **not** a post | launch week |
| **r/macapps** | A Mac app people install | a PCP + Trust showcase post | **later**, once it qualifies (GitHub ≥ 100 stars, and the account's karma and age) |

### Excluded

| Subreddit | Why not |
|---|---|
| **r/opensource** | Its new rules (24 October 2026) ban projects that "use AI, are made by AI, or are intended for AI". They also require projects to be a year old and accounts a year old, and rule 3 reads "All AI-generated content is low-effort and ban worthy". Wingsuit fails all three: it is AI-assisted, a few days old, and an AI tool. Sources: [The Register](https://tollbit.theregister.com/software/2026/10/26/reddits-r/opensource-bans-ai-slop-and-quite-a-few-humans-for-good-measure/5305392), [Yahoo Tech](https://tech.yahoo.com/ai/articles/reddit-r-opensource-bans-ai-100000656.html), [Rankhog's copy of the rules](https://rankhog.com/subreddits/opensource) (checked 2026-11-28). Live page: https://www.reddit.com/r/opensource/about/rules |
| **r/MacOS** | Rule 7: "Promotional posts are ONLY allowed on Saturdays (UTC) … limited to apps available on the official Mac App Store or reputable, established GitHub repositories", checked by "GitHub-Guard" ([Rankhog](https://rankhog.com/subreddits/macos), checked 2026-12-11). A repo that is days old is not "established". Revisit on a Saturday (UTC) once the repo has a track record. Optional; it is not in the launch plan. Live page: https://www.reddit.com/r/MacOS/about/rules |

### r/SideProject rules

- **Live rules page:** https://www.reddit.com/r/SideProject/about/rules
- **Self-promotion:**
  - [Rankhog](https://rankhog.com/subreddits/sideproject) (checked 2026-11-28): "No subreddit-specific rules were displayed on the public rules page", and the sub's purpose is "sharing and getting constructive feedback on side projects".
  - [LeadsRover](https://leadsrover.io/subreddits/r/SideProject) (rules verified 2026-05-30) classes self-promotion as **allowed**.
  - Both say a post that reads like an ad sinks, and that a drive-by poster who doesn't answer comments looks like spam.
- **Flair:** none required in the archived rules. Pick the closest flair if the submit form offers one.
- **Video posts:** no rule against them.
- **Best format:** a **native video post** with `<VIDEO>` and a short body: the story, then one specific question. Links go in the first comment (§4). If the submit form refuses body text with a video, post the video with the title only and put the body in the first comment.
- **Best hours** (Rankhog, 170 top posts over 90 days, in UTC): Monday 13:00, Monday 16:00, Wednesday 18:00.

### r/LocalLLaMA rules

- **Live rules page:** https://www.reddit.com/r/LocalLLaMA/about/rules
- **What the rules say** ([Rankhog](https://rankhog.com/subreddits/localllama), checked 2026-11-19 from `rules.json`, 5 rules):
  - **Limit Self-Promotion:** "The 1/10th rule is a good guideline: self-promotion should not be more than 10% of your content." Affiliation must be disclosed: no "I found this…" about your own project.
  - **Low Effort Posts:** "Completely/primarily LLM generated copy, code is not allowed." The only exception is translation help, and it must be stated. LLM bots posing as humans are banned.
  - **Off-topic:** posts must be about locally hostable AI or LLMs.
  - **Search before asking:** questions a search would answer are removed.
- **Karma:** AutoModerator removes posts from accounts with under 5 karma earned **in r/LocalLLaMA** ("gain the minimum of 5 karma and then re-post"). Source: [Space Station Labs](https://spacestationlabs.ai/subreddits/localllama), quoting the bot.
- **Flair:** effectively required (over 99% of posts carry one). Your own project goes under **Resources**, never News ("Do not flair your own project as News. Use Resources."), or under **I Built A Thing** if the form offers it. Same source, from rules archived in January 2025.
- **Video posts:** allowed, about 6% of posts. Text posts are about 63%.
- **Best format:** a **text post** with the stack, the hardware and the numbers. The video goes in as a link or an embedded clip.
- **Best hours** (Rankhog, 830 top posts over 90 days, in UTC): Friday 15:00, Monday 15:00.
- **The blocker.** Wingsuit's code is, by its own commit trailers, primarily written by Claude under the author's direction. Read literally, "primarily LLM generated … code is not allowed" excludes it.
  - **Recommendation:** the user sends the moderators one modmail before posting. Ask whether a human-directed, fully tested, AI-assisted project may be posted under Resources, with the AI assistance disclosed. Post only on a yes. On a no or no answer, skip r/LocalLLaMA; don't argue.
  - This is the user's call. No agent sends the modmail.

### r/rust rules

- **Live rules page:** https://www.reddit.com/r/rust/about/rules
- **What the rules say** ([Rankhog](https://rankhog.com/subreddits/rust), checked 2026-11-22 from `rules.json`, 7 rules):
  - **No Code Dump:** "Applications who just happen to be written in Rust are not on-topic. Libraries & Developer Tools for Rust developers are allowed _if_ they follow the No Code Dumps rules. Casual reports of the joys and pains of working with Rust, or progress on Rust projects, should go in the What's Everyone Working on this Week? thread."
  - **No low-effort content:** "No slop, whether automatically generated or not … Use text for code or error messages, not screenshots. Submissions appearing to contain AI-generated content may be removed at moderator discretion."
  - **On-topic:** a post must be about Rust.
- **Self-promotion:** not mentioned in the rules. Rankhog rates the promotion risk as "Medium".
- **Flair:** none named.
- **Video posts:** not the place for one.
- **What this means for Wingsuit:** it is an application, so a top-level post would be removed. Use **one comment in that week's "What's Everyone Working on this Week?" thread**, in text, about the architecture.
- **Best hours:** no pattern ("not enough top posts", Rankhog). The weekly thread is open all week.

### r/macapps rules

- **Live rules page:** https://www.reddit.com/r/macapps/about/rules
- **What the rules say** ([Rankhog](https://rankhog.com/subreddits/macapps), checked 2026-11-20 from `rules.json`, 7 rules):
  - **Flair is required:** "Flair Hierarchy: Lifetime > Subscription > Free. Pick by what the core app requires." Wingsuit takes **Free**.
  - **Limited Self-Promotion:** "Dev flair: once per app per 30 days." "2nd self-promo removal in 90 days = 60-day promo break." LeadsRover quotes the rule as "not permitted more than once per developer in 30 days" ([LeadsRover](https://leadsrover.io/subreddits/r/macapps), verified 2026-06-04).
  - **Main feed: PCP + Trust.** The account needs "200+ Reddit karma, 60+ day old account, pricing flair, and these labels":
    - **P**roblem: one sentence;
    - **C**omparison: an honest comparison against two best-in-class rivals that are not Apple's;
    - **P**ricing: with amounts and a link;
    - **Trust**: one of "MAS | Dev Flair | GitHub (100+ stars or LinkedIn) | Website (notarized, LinkedIn, privacy policy)".

    "Saturated categories: MAS or Dev Flair only, unless App Pile top 3. Others: The App Pile."
  - **Post approval:** "⚠️ Get Post Approval Here" comes before any post. "No pre-approval or exceptions by modmail." A post removed only for missing approval or rule 6 can be fixed and reposted within 48 hours without losing the 30-day slot.
  - **Links:** official sources only: GitHub, your site or the Mac App Store, with no redirects or affiliate links. Disclose ownership ([welaunch.sh](https://www.welaunch.sh/reddit/macapps)).
- **Video posts:** showcases with screenshots or video are the norm.
- **Best format:** a showcase post with the PCP labels in the body, and the video or two screenshots.
- **Best hours** (Rankhog, 118 top posts over 90 days, in UTC): Monday 14:00, Saturday 15:00.
- **Why later:** on launch day the repo has under 100 stars, and the author's account may not meet the 200-karma and 60-day bar. Post the first Monday after all three are true and post approval is granted. If AI assistants count as a "saturated category", it goes to The App Pile instead. Check the pinned post on the day.

## 2. The fact sheet (what every draft may say)

Each line is true per the README, `docs/architecture.md` and the spec. Anything not here needs a source before it goes in a post.

- **What it is:** an open-source (MIT) macOS pilot you talk to or type to. It turns one window's accessibility tree into a short numbered list. A small local picker model chooses the action. Agents act in the background through cua-driver, each with its own ghost cursor.
- **Your cursor stays yours:** agents never raise a window, take focus or move your pointer. Touch a window an agent is using and only that agent pauses.
- **Private by default:** a fresh install runs every model on the Mac (`privacy.local_only = true`). In that mode the core contacts only loopback addresses, and a test checks it. Claude is opt-in twice: you sign in, then you agree to a one-time question.
- **The default local stack on a 16 GB Mac:**

  | Role | Model |
  |---|---|
  | Speech-to-text | Apple's on-device transcriber |
  | Voice activity | Silero VAD (ONNX) |
  | End of turn | Smart Turn v3 (ONNX) |
  | Picker | Kev 0.8B on MLX (`/v1/systemone`); 4B at 32 GB |
  | Composed text and plans | `qwen3.5:9b` on Ollama |
  | Vision fallback | Holo-3.1-9B on Ollama |
  | Quick questions (optional) | Laya, via `docker compose` |

- **Safety:**
  - Risky actions (send, delete, pay, post) wait behind a countdown you can stop.
  - A label matching a risky word is treated as risky whatever the model says.
  - Esc Esc stops everything.
  - Apps on the blackout list (1Password, Bitwarden, Keychain Access, Passwords by default) are never captured.
- **Requirements:**
  - macOS 26 or later on Apple silicon;
  - `./install.sh` builds from source and signs locally (it prints all nine steps; `--dry-run` changes nothing);
  - cua-driver 0.76.3 is installed by its own installer;
  - the optional `--with-kev` downloads about 2 GB.
- **Architecture:**
  - a Swift menu-bar shell plus a Rust core of 10 crates (`proto`, `ears`, `eyes`, `decide`, `llm`, `hands`, `pilot`, `trace`, `core`, `cli`), over a Unix socket with framed JSON and PCM;
  - three loops at three speeds (reflex under 100 ms, conversation under 500 ms, action about 1 s a step), plus a rare deep-think step;
  - one clock (`CLOCK_UPTIME_RAW`) on both sides;
  - spans go to SQLite, which gives p50/p95 numbers;
  - `make test` is hermetic: `FakeDriver`, `FakeDecider`, `FakeLlm`;
  - `make deny` fails on GPL or AGPL dependencies.
- **Numbers:** fill these from the Task 42 reports only.
  - `<N_decide_p50>`: the picker's decision latency, p50/p95;
  - `<N_eot_p50>`: end of turn;
  - `<N_click_p50>`: typed click, which includes the deliberate 180 ms cursor glide;
  - `<N_stop_p50>`: stop-all;
  - `<N_eval>`: the M2 right-target rate on the 200-command eval.

  Before Task 42, the measured numbers on record are standalone Kev calls over HTTP (about 126 ms for a yes/no, about 196 ms for a choice of 20) and bench figures with fake parts. Quote them only with that label, or wait.
- **The video [IF L6]:** Claude sent the requests over MCP, and Wingsuit drove Screen Studio to record, cut and export the video. Keep only the verbs the claim audit keeps.
- **The AI-assisted build:** Wingsuit was written mostly by Claude (Claude Code), directed, reviewed and tested by the author. The commits say so.

## 3. Drafts

They are written in the author's voice, the first-person human, not Wingsuit's. Rewrite them before posting (§0.1).

### 3a. r/SideProject: native video post

**Title** (two versions; use the second if the [IF L6] claim doesn't survive the audit):

```
I built Wingsuit, an open-source Mac pilot whose agents work on their own cursors while you keep yours. It also filmed this video.
```
```
I built Wingsuit, an open-source Mac pilot whose agents work in the background on their own cursors while you keep yours
```

**Body:**

```
I'm the author. Wingsuit is a macOS menu-bar app you talk or type to. It reads the window you point it at as a short numbered list (from the accessibility tree), a small model on your Mac picks the action, and an agent does it in the background with its own ghost cursor. Your mouse and keyboard stay yours, and nothing comes to the front.

Why I built it: every "AI uses your computer" demo I tried took over my screen. I wanted to keep typing while it worked, run two tasks at once, and see each click before it lands. Anything risky (send, delete, pay, post) waits behind a countdown you can stop, and Esc Esc stops everything.

[IF L6] The video is Wingsuit's own work: Claude sent it requests over MCP, and it drove Screen Studio to record, cut and export it.

Honest notes: it needs macOS 26 on Apple silicon, it installs from source for now, and most of the code was written with Claude Code, with me directing, reviewing and testing it. It's MIT, and by default nothing leaves your Mac.

The thing I'd most like feedback on: what's the first task you'd hand it, and what would make you trust it with that?

Links are in the first comment.
```

### 3b. r/LocalLLaMA: text post, flair Resources (only after a yes from the moderators)

**Title:**

```
Wingsuit: a local-first macOS pilot. A 0.8B picker chooses from a numbered list of accessibility elements, with Silero + Smart Turn for end of turn and Ollama for text (MIT)
```

**Body:**

```
Disclosure: I built this, and most of the code was written with Claude Code under my direction (the commits say so). The mods OK'd posting it here.

What it does: you talk or type to your Mac; agents act in the background through cua-driver, each with its own ghost cursor, without taking focus or your pointer.

The local stack on a 16 GB Mac (all of it swappable):
- STT: Apple's on-device transcriber
- VAD: Silero (ONNX), end of turn: Smart Turn v3 (ONNX)
- Picker: Kev 0.8B on MLX behind a /v1/systemone endpoint (4B on 32 GB)
- Text and plans: qwen3.5:9b on Ollama; vision fallback: Holo-3.1-9B on Ollama
- Optional: Laya for quick yes/no questions, only if it scores better on the eval

The main idea: the model never sees pixels for normal steps. One window's accessibility tree becomes a list of at most 40 numbered elements, and the picker returns a choice with a probability. Commit rules decide: act, count down, ask "Which one?" with badges, or wait.

Numbers (from the milestone reports, <hardware>):
- picker decision: p50 <N_decide_p50> ms, p95 <N_decide_p95> ms (measured on a real Mac)
- end of turn: p50 <N_eot_p50> ms (<label>)
- right target on a 200-command eval across 10 apps: <N_eval>% (measured)

Things that didn't work: a 0.8B model's yes/no probabilities were nearly flat (about 0.43 to 0.70 whatever was said), so nothing important is gated on them; risky actions are caught by a rule on the button's label, not by the model.

Local-only is the default: the core only talks to loopback, and a test checks it. Claude roles are opt-in, behind sign-in and a consent question.

Question for you: which small local models have you found good at picking one item from a numbered list? I'd like to test more pickers on the same eval.

Repo and docs in the first comment.
```

### 3c. r/rust: one comment in the weekly "What's Everyone Working on this Week?" thread

```
Wingsuit, a macOS voice and text pilot (MIT). The core is 10 crates; a thin Swift menu-bar app does only hearing and showing.

A few choices that worked out:
- The shell and the core talk over a Unix socket with framed JSON and raw PCM frames. The message types live in one crate (`proto`), and JSON fixtures are round-tripped on both the Rust and the Swift side so they can't drift.
- One clock everywhere: CLOCK_UPTIME_RAW nanoseconds, in Rust and Swift. Spans go to SQLite and come out as p50/p95 per stage.
- Three loops at three budgets (reflex < 100 ms, conversation < 500 ms, action ~1 s), each its own task with a cancellation token, so a slow model call never blocks Esc Esc.
- Acting goes through a `Driver` trait. The real one talks MCP to cua-driver; `FakeDriver` makes `cargo test --workspace` hermetic: no real apps, no mic, no network.
- ONNX Runtime is loaded at runtime (`ort` with `load-dynamic`), and `cargo deny` fails the build on GPL or AGPL dependencies.

Disclosure: I built it, and most of the code was written with Claude Code under my direction; the commits carry that trailer. <REPO_URL>
```

### 3d. r/macapps: PCP + Trust showcase (later, once eligible), flair Free

**Title:**

```
[OS] Wingsuit: talk or type to your Mac, and agents act in the background on their own cursors (Free, MIT)
```

**Body:**

```
Disclosure: I'm the developer.

Problem: AI that operates your Mac usually needs your screen: it brings apps forward and drives the one cursor you're using.

Comparison:
- OpenAI Skydive in ChatGPT: watches the desktop and acts with the on-screen cursor; closed source, cloud.
- freefall (open source): acts in the background by default too, but its default app path sends speech to cloud transcription and a cloud planner.
- Wingsuit: acts in the background with a ghost cursor per agent, and runs every model on your Mac by default. Claude is opt-in.

Pricing: free, MIT licensed, no paid tier. <REPO_URL>

Trust: GitHub, <N_stars> stars. <If released: notarized Developer ID DMG on GitHub Releases.>

What it does:
- Hold ⌥ Space to talk, tap it for hands-free, or type into the panel.
- Several agents at once, each in its own window, each with its own ghost cursor.
- Risky actions (send, delete, pay, post) wait behind a countdown; Esc Esc stops everything.
- Apps on the "Never look at" list (1Password, Bitwarden, Keychain Access, Passwords by default) are never captured.

Install: macOS 26+, Apple silicon. git clone <REPO_URL> && cd wingsuit && ./install.sh (builds from source; prints each of its nine steps; --dry-run first if you like). Four permissions, once.

Built mostly with Claude Code, directed and tested by me.
```

The comparison lines must match the rivals' current READMEs on posting day. They come from `reports/Opendive and Freefall vs Wingsuit.md`, which read them on 2026-12-15 or 2026-12-16. Recheck them, and drop any line that no longer holds.

## 4. The author's first comment (r/SideProject; adapt it for the others)

Post it within a minute of the post. Rewrite it in your own words.

```
Author here. Links and details:

- Code (MIT): <REPO_URL>
- Install: macOS 26+ on Apple silicon. `./install.sh` builds from source and signs locally; `./install.sh --dry-run` shows the plan first. `wingsuit doctor` checks everything after.
- How it works: <REPO_URL>/blob/main/docs/architecture.md. Hear (Apple STT + Silero + Smart Turn) → look (one window's accessibility tree as a numbered list) → decide (a 0.8B local picker) → show the ghost cursor → act in the background via cua-driver → check the result.
- What's local: by default, everything. The core only talks to loopback, and a test enforces it. If you opt in to Claude (sign in, then a one-time yes), text goes out for composed replies and plans, and for "deep think" only, a screenshot of the one window an agent is working in. Privacy details: <REPO_URL>#privacy
- Never captured: apps on the "Never look at" list (password managers by default).
- Numbers: <REPO_URL>/... (the milestone reports; each number says whether it was measured on a real Mac or on a bench)
- AI-assisted: most of the code was written with Claude Code, directed, reviewed and tested by me. The commit trailers show it.

Bug reports and "it clicked the wrong thing" reports are the most useful thing you can send: <REPO_URL>/issues
```

For r/LocalLLaMA, add the hardware and model versions behind the numbers. For r/macapps, the PCP body already holds most of this, so the comment only needs the links and the disclosure.

## 5. Posting order and timing

**Time zones:**
- **UTC** is the reference.
- Launch week falls in winter, so **ET = UTC−5** (EST) and **PT = UTC−8** (PST).
- The trackers below report in UTC. Buffer and Sprout Social report in the audience's local time; we take that as ET, the largest English-speaking audience block.

**What the timing data is worth:**
- A December 2026 [SociaVault](https://sociavault.com/blog/best-time-to-post-on-reddit) analysis of 4,165 posts found that time of day barely moves Reddit results. The share of posts reaching the top quarter of their subreddit was 22–27% at any hour, against 25% on average.
- The per-subreddit "best hours" are counts of a few top posts (4–16 each).
- Treat all of it as a tiebreaker, not a lever. Being present to answer comments matters more (`traction.md`).

**The order** (launch day is a **Wednesday**; see `traction.md` for X):

| # | When (UTC) | ET / PT | What | Why then |
|---|---|---|---|---|
| 1 | Wed 14:00 | 09:00 / 06:00 | **X** post (`x-post.md`) | Buffer's 8.7M-post study ranks Wednesday 9–10 a.m. among its top slots ([Buffer](https://buffer.com/resources/best-time-to-post-on-twitter/)). X goes first because it carries the self-filmed claim and the native video. |
| 2 | Wed 18:00 | 13:00 / 10:00 | **r/SideProject** video post + first comment | Rankhog's top slot for the sub (Wednesday 18:00 UTC); also inside Sprout Social's Tue–Thu noon–6 p.m. X window ([Sprout](https://sproutsocial.com/insights/best-times-to-post-on-twitter/)), so both threads are live at the same time. |
| 3 | Wed–Thu, any time | — | **r/rust** weekly-thread comment | The thread is open all week, and there is no timing pattern. |
| 4 | Fri 15:00 | 10:00 / 07:00 | **r/LocalLLaMA** text post, **only after a modmail yes** | Rankhog's top slot (Friday 15:00 UTC, 16 of 830 top posts). It also leaves two days to fold early feedback and any quick fixes into the post. |
| 5 | The first Monday at 14:00 UTC after eligibility | 09:00 / 06:00 | **r/macapps** PCP + Trust post | Rankhog's top slot (Monday 14:00 UTC). Eligible means ≥ 100 GitHub stars, 200+ karma, an account 60+ days old, and post approval granted. |
| — | A later Saturday (UTC) | — | r/MacOS, optional | Rule 7 allows promotion only on Saturdays UTC, and only for "established" repos |

**Spacing rules:**
- Never post the same text twice. Each subreddit gets its own draft (§3).
- Keep at least 3 hours between Reddit posts, so each thread gets the author's full attention in its first hour.
- Never cross-post with Reddit's cross-post button. It reads as spam on these subs.
- One post per subreddit per launch. A removed post is not reposted, except as r/macapps' rule allows (fixed within 48 hours).

## 6. Checklist before each post (the user)

- [ ] The gate is passed (plan, "The gate before L6"). The repo is public, and `<REPO_URL>` opens for a logged-out browser.
- [ ] The live rules page was re-read today, with no change from §1 that blocks the post.
- [ ] The account meets that subreddit's karma and age bar.
- [ ] The text is rewritten in your own words, and it discloses both "I built this" and the AI-assisted build.
- [ ] Every number is from a Task 42 report and carries its label.
- [ ] The [IF L6] line matches the claim audit, or is removed.
- [ ] The video is the real export, with no generated footage (`storyboard.md` §8).
- [ ] You can stay for the next 2 hours to reply (`traction.md` §2).
