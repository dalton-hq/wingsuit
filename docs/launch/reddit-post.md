# The Reddit posts

Date: 2026-12-16 · Status: final drafts. The user posts from their own account. No agent posts, comments or sends modmail.

**Placeholders** the user fills in:
- `<repo-url>`: the public GitHub URL;
- `<github-user>`: the GitHub account that owns the repo;
- `<video>`: `docs/launch/media/wingsuit-launch-16x9.mp4` (or the 1:1 version, which reads better in Reddit's mobile feed);
- `<N…>`: numbers from the shoot log or a milestone report, with their label, never made up.

Lines marked **[confirm after shoot]** are confirmed against `docs/launch/shoot-log.md`, which `scripts/launch/shoot.sh` writes from the real run.

## 0. Read this first

1. **Put every draft in your own words before you post it.** These were written by an agent, and these subreddits remove posts that read as AI-written:
   - r/LocalLLaMA: "Completely/primarily LLM generated copy, code is not allowed".
   - r/rust: "Submissions appearing to contain AI-generated content may be removed at moderator discretion".

   Use the drafts as an outline and a fact sheet. Change the openings, cut what you wouldn't say, add a detail only you know (why you started, what broke first). The same goes for replies (`traction.md`).
2. **Say you built it, and say Claude Code helped.** Both are true and visible in the repo: most commits carry a `Co-Authored-By: Claude …` trailer, and `CLAUDE.md` is agent instructions. Someone will find it within the hour; saying it first costs nothing.
3. **Numbers only with a label:** "measured on a real Mac", "bench, synthetic input" or "estimate". The comparison report's 0.7–0.9 s end-of-speech-to-click is an **estimate**, so it is never quoted as measured.
4. **[confirm after shoot]** marks a line that depends on the final video. Keep it only if the cut shows it (`x-post.md` §4), then delete the marker.
5. **Re-read each subreddit's live rules page on the day** (links in §1). Reddit blocked automated reads of its rules pages during research, so §1 quotes rule trackers that read `rules.json`, with their check dates.

## 1. Where, and the rules

| Subreddit | Role | When |
|---|---|---|
| **r/SideProject** | the main Reddit post, a native video | launch day |
| **r/rust** | one comment in the weekly "What's Everyone Working on this Week?" thread, not a post | launch week |
| **r/LocalLLaMA** | a technical text post | **only if the moderators say yes** to a modmail first |
| **r/macapps** | a showcase post | **later**, once eligible (≥ 100 GitHub stars, 200+ karma, a 60-day-old account, post approval) |

Not posting to:
- **r/opensource:** its rules of 24 October 2026 ban projects that "use AI, are made by AI, or are intended for AI", and require a year-old project and account ([The Register](https://tollbit.theregister.com/software/2026/10/26/reddits-r/opensource-bans-ai-slop-and-quite-a-few-humans-for-good-measure/5305392), [Rankhog](https://rankhog.com/subreddits/opensource), checked 2026-11-28).
- **r/MacOS:** rule 7 allows promotion only on Saturdays (UTC) and only for "reputable, established GitHub repositories" ([Rankhog](https://rankhog.com/subreddits/macos), checked 2026-12-11). Maybe later, once the repo has a track record.

**r/SideProject** ([live rules](https://www.reddit.com/r/SideProject/about/rules)). Self-promotion is allowed ([LeadsRover](https://leadsrover.io/subreddits/r/SideProject), verified 2026-05-30); [Rankhog](https://rankhog.com/subreddits/sideproject) (checked 2026-11-28) found no sub-specific rules. Posts that read like ads sink, and so do posters who don't answer comments. Best as a native video post with a short body and one real question; links go in your first comment. If the form won't take body text with a video, put the body in the first comment. Top slots (UTC): Mon 13:00, Mon 16:00, Wed 18:00.

**r/rust** ([live rules](https://www.reddit.com/r/rust/about/rules); [Rankhog](https://rankhog.com/subreddits/rust), checked 2026-11-22). "Applications who just happen to be written in Rust are not on-topic … progress on Rust projects, should go in the What's Everyone Working on this Week? thread." Also "No slop … Use text for code or error messages, not screenshots." So: one text comment about the Rust side.

**r/LocalLLaMA** ([live rules](https://www.reddit.com/r/LocalLLaMA/about/rules); [Rankhog](https://rankhog.com/subreddits/localllama), checked 2026-11-19).
- Self-promotion under the "1/10th rule", with affiliation disclosed.
- "Completely/primarily LLM generated copy, code is not allowed." Read literally, that covers Wingsuit's code.
- AutoModerator removes posts from accounts with under 5 karma earned in the sub ([Space Station Labs](https://spacestationlabs.ai/subreddits/localllama)).
- Flair your own project **Resources** (or "I Built A Thing" if offered), never News.
- **So:** send the moderators one modmail first, asking whether a human-directed, tested, AI-assisted project may go under Resources with the assistance disclosed. Post only on a yes. On a no, or no answer, skip it. Top slots (UTC): Fri 15:00, Mon 15:00.

**r/macapps** ([live rules](https://www.reddit.com/r/macapps/about/rules); [Rankhog](https://rankhog.com/subreddits/macapps), checked 2026-11-20).
- Flair is required; Wingsuit's is **Free**.
- Dev self-promotion once per app per 30 days; a second removal in 90 days means a 60-day break.
- Main-feed posts need 200+ karma, a 60-day-old account and four labels: the **Problem** in one sentence, an honest **Comparison** with two non-Apple rivals, what it **costs**, and **Trust** (GitHub with 100+ stars, among others).
- Get post approval in the pinned thread first; modmail exceptions aren't given. Links only to GitHub or your own site.
- Top slots (UTC): Mon 14:00, Sat 15:00.

## 2. Fact sheet: what the posts may say

True per the README, `docs/architecture.md` and the code on 2026-12-16. Anything else needs a source first.

- **What it is:** an open-source (MIT) computer-use fleet for the Mac. You type or talk to it. Each agent reads one window's accessibility tree as a short numbered list, a small local model picks the step, and cua-driver acts in the background. Each agent has its own ghost cursor.
- **Several at once:** up to four agents run in parallel, each in its own window. A panel lists them; Esc Esc stops all of them.
- **Your cursor stays yours:** agents never raise a window, take focus or move your pointer. Touch a window an agent is using and only that agent pauses.
- **Private by default:** a fresh install runs every model on the Mac (`privacy.local_only = true`). In that mode the core only talks to loopback, and a test checks it. Claude is opt-in twice: you sign in, then answer a one-time question.
- **The default local stack** on a 16 GB Mac: Apple's on-device transcriber; Silero VAD and Smart Turn v3 (ONNX) for end of turn; the Kev 0.8B picker on MLX (4B at 32 GB); `qwen3.5:9b` on Ollama for composed text and plans; Holo-3.1-9B on Ollama as the vision fallback.
- **Safety:** risky actions (send, delete, pay, post) wait behind a countdown you can stop. A label matching a risky word is risky whatever the model says. Apps on the "Never look at" list (1Password, Bitwarden, Keychain Access, Passwords by default) are never captured. It can roll back what it did, and asks "Which one?" with numbered badges when a request is ambiguous.
- **Other agents can drive it:** `wingsuit mcp` serves a `do_task` tool over MCP; `wingsuit do "…"` does one request from the terminal.
- **Install:** macOS 26 or later on Apple silicon. `./install.sh` builds from source and signs locally (`--dry-run` shows the steps first); cua-driver 0.76.3 comes from its own installer.
- **Rust side:** 10 crates (`proto`, `ears`, `eyes`, `decide`, `llm`, `hands`, `pilot`, `trace`, `core`, `cli`) behind a thin Swift menu-bar app, over a Unix socket with framed JSON and PCM. One clock (`CLOCK_UPTIME_RAW`) on both sides. Spans go to SQLite for p50/p95. `cargo test --workspace` is hermetic (`FakeDriver`, `FakeDecider`, `FakeLlm`). `cargo deny` fails on GPL or AGPL.
- **Honest limits:** no live voice-to-click number is published yet, by Wingsuit or its open rivals. On synthetic speech, end of turn cut 36.7% of turns off early against a 5% target (being fixed). The video's requests are typed.
- **The rivals** (from `reports/Opendive and Freefall vs Wingsuit.md`, read 2026-12-15/16; recheck their READMEs on the day):
  - **Skydive** (OpenAI, in ChatGPT): closed and in the cloud; watches the screen and drives your on-screen cursor; pauses for review before sending or deleting.
  - **opendive:** open source; one cloud model (gemini-4-live) in a screenshot loop; drives your real cursor in the foreground.
  - **freefall:** open source and the most popular (6,145 stars on its first day); acts in the background by default too, but its default path uses cloud transcription and a cloud planner.
  - Only Wingsuit has parallel agents, numbered asks, rollback, skill replay, enforced local-only mode and a default blackout list.
- **The video:** the music is code in the repo (`scripts/launch/make-music.py`, 128 BPM), and Claude cut it with a script (`scripts/launch/cut-video.sh`). The user recorded the screen.

## 3. Drafts

In the author's voice, first person. **Rewrite each one in your own words before posting.**

### 3a. r/SideProject: native video post with `<video>`

```title
I built an open-source "computer-use fleet" for the Mac: several agents work in the background on their own cursors while you keep yours
```

Shorter, if you prefer:

```title
Wingsuit: several AI agents use my Mac at once, and none of them touch my cursor (open source)
```

```reddit
I'm the dev. Wingsuit is a menu-bar app for macOS. You type (or say) something like "put the offsite dates in dates.txt, RSVP me, and archive my old drafts", and it splits that across a few agents. Each one works in the background with its own ghost cursor, so you can keep typing in whatever you were doing.

Why: every computer-use demo I tried took over my screen. One cursor, one task, and I had to sit and watch. I wanted something closer to handing work to a couple of teammates.

How it works, roughly: it reads one window at a time from the accessibility tree as a short numbered list, a small model running on the Mac picks the next step, and cua-driver clicks in the background. Nothing comes to the front. If a step is risky (send, delete, pay, post) it waits behind a countdown you can stop, and Esc Esc stops everything. By default every model runs locally; Claude is opt-in.

Everything in the video is fake on purpose: throwaway files, a local web page, an RSVP form that goes nowhere. [confirm after shoot]

Honest bits: macOS 26 + Apple silicon only, you build it from source for now, and I wrote most of it with Claude Code (I directed, reviewed and tested; the commits say so). MIT.

What would you hand it first, and what would it need to do before you'd trust it with that?

Links in the comments.
```

### 3b. r/rust: one comment in the weekly thread

```reddit
Wingsuit, a computer-use agent for macOS (MIT). Several agents act in the background on their own ghost cursors; the core is 10 crates, and a thin Swift menu-bar app only listens and draws.

Some things that worked out:
- Shell and core talk over a Unix socket with framed JSON plus raw PCM frames. The message types live in one crate (`proto`), and JSON fixtures round-trip on both the Rust and the Swift side so they can't drift.
- One clock everywhere: CLOCK_UPTIME_RAW nanoseconds in Rust and Swift. Spans go to SQLite, so every stage has a p50/p95.
- Three loops at three budgets (reflex < 100 ms, conversation < 500 ms, action ~1 s a step), each with its own cancellation token, so a slow model call never blocks Esc Esc.
- Acting goes through a `Driver` trait. The real one speaks MCP to cua-driver; `FakeDriver` keeps `cargo test --workspace` hermetic (no real apps, no mic, no network).
- ONNX Runtime is loaded at runtime (`ort` with `load-dynamic`), and `cargo deny` fails the build on GPL/AGPL deps.

Disclosure: my project, and most of the code was written with Claude Code under my direction (the commits carry the trailer). <repo-url>
```

### 3c. r/LocalLLaMA: text post, flair Resources (only after a modmail yes)

```title
Wingsuit: a local-first computer-use fleet for macOS. A 0.8B picker chooses from a numbered list of accessibility elements; Silero + Smart Turn for end of turn; Ollama for text (MIT)
```

```reddit
Disclosure: I built this, and most of the code was written with Claude Code under my direction (the commits say so). The mods said OK to posting it here.

What it does: you type or talk to your Mac, and several agents act in the background through cua-driver, each with its own ghost cursor. None of them take focus or your pointer.

The default stack on a 16 GB Mac, all local and all swappable:
- STT: Apple's on-device transcriber
- VAD: Silero (ONNX); end of turn: Smart Turn v3 (ONNX)
- Picker: Kev 0.8B on MLX behind a /v1/systemone endpoint (4B at 32 GB)
- Text and plans: qwen3.5:9b on Ollama; vision fallback: Holo-3.1-9B on Ollama

The main idea: for normal steps the model never sees pixels. One window's accessibility tree becomes at most 40 numbered elements, and the picker returns a choice with a probability. Fixed rules decide what happens next: act, count down, ask "Which one?" with badges, or wait.

Numbers (<hardware>):
- picker decision: p50 <N_decide_p50> ms, p95 <N_decide_p95> ms (<label>)
- right target on a 200-command eval across 10 apps: <N_eval>% (<label>)

What didn't work: the 0.8B model's yes/no probabilities were nearly flat (about 0.43 to 0.70 whatever was said), so nothing important is gated on them. Risky actions are caught by a rule on the button's label, not by the model. And on synthetic speech, end of turn still cuts too many turns off early; I'm working on it.

Local-only is the default: the core only talks to loopback, and a test checks it. Claude roles are opt-in, behind sign-in and a consent question.

Question: which small local models have you found good at picking one item from a numbered list? I'd like to run more pickers on the same eval.

Repo in the comments.
```

### 3d. r/macapps: showcase, flair Free (later, once eligible)

```title
[OS] Wingsuit: type or talk to your Mac, and several agents work in the background on their own cursors (Free, MIT)
```

```reddit
Disclosure: I'm the developer.

Problem: AI that operates your Mac usually needs your whole screen. It brings apps forward and drives the one cursor you're using, one task at a time.

Comparison:
- OpenAI Skydive (in ChatGPT): watches the screen and acts with your on-screen cursor; closed source, cloud.
- freefall (open source): also acts in the background, but by default sends speech to cloud transcription and plans with a cloud model.
- Wingsuit: several agents at once, each on its own ghost cursor, with every model on your Mac by default. Claude is opt-in.

Cost: free and open source, MIT. <repo-url>

Trust: GitHub, <N_stars> stars.

What it does:
- Type or talk; it splits a request across up to four agents, each in its own window.
- Risky actions (send, delete, pay, post) wait behind a countdown; Esc Esc stops everything.
- Asks "Which one?" with numbered badges instead of guessing.
- Apps on the "Never look at" list (password managers by default) are never captured.

Install: macOS 26+, Apple silicon. Clone it and run ./install.sh (builds from source; --dry-run first if you like).

Built mostly with Claude Code, directed and tested by me.
```

Recheck both comparison lines against the rivals' READMEs on the day.

## 4. Your first comment (r/SideProject; adapt it for the others)

Post it within a minute of the post, in your own words.

```reddit
Author here. Links and details:

- Code (MIT): <repo-url>
- Install: macOS 26+ on Apple silicon. ./install.sh builds from source and signs locally; --dry-run shows the plan first. `wingsuit doctor` checks everything after.
- How it works: <repo-url>/blob/main/docs/architecture.md
- What's local: by default, everything. The core only talks to loopback, and a test enforces it. If you opt in to Claude (sign in, then a one-time yes), text goes out for composed replies and plans, and for the rare "deep think", a screenshot of the one window an agent is in.
- Never captured: apps on the "Never look at" list (password managers by default).
- Other agents can drive it: `wingsuit mcp` serves a do_task tool. The last request in the video is Claude doing that. [confirm after shoot]
- The video: the music is a Python script in the repo and Claude cut it with ffmpeg on the beat. I recorded the screen.
- AI-assisted: most of the code was written with Claude Code, directed, reviewed and tested by me.

"It clicked the wrong thing" reports are the most useful thing you can send: <repo-url>/issues
```

## 5. Order and timing

Launch day is a **Wednesday**. Winter, so ET = UTC−5 and PT = UTC−8. Time of day barely moves Reddit results ([SociaVault](https://sociavault.com/blog/best-time-to-post-on-reddit), 4,165 posts: 22–27% reached their sub's top quarter at any hour), so treat these as tiebreakers. Being there to reply matters more.

| # | When (UTC) | ET / PT | What |
|---|---|---|---|
| 1 | Wed 14:00 | 09:00 / 06:00 | X (`x-post.md`) |
| 2 | Wed 18:00 | 13:00 / 10:00 | r/SideProject video post, then your first comment |
| 3 | Wed–Thu, any time | — | r/rust weekly-thread comment |
| 4 | Fri 15:00 | 10:00 / 07:00 | r/LocalLLaMA, only after a modmail yes |
| 5 | the first Monday 14:00 after eligibility | 09:00 / 06:00 | r/macapps |

- Never post the same text twice, and never use Reddit's cross-post button.
- Keep 3 hours or more between Reddit posts, so you can stay in each thread for its first hour.
- One post per subreddit per launch. A removed post isn't reposted (except r/macapps' 48-hour fix).

## 6. Before each post

- [ ] The repo is public, and `<repo-url>` opens logged out.
- [ ] The live rules page was re-read today.
- [ ] The account meets the subreddit's karma and age bar.
- [ ] The text is in your own words, and says both "I built this" and "with Claude Code".
- [ ] Every number has its label; every [confirm after shoot] line is confirmed or cut.
- [ ] The video is the real cut, with no generated footage.
- [ ] You can stay for the next 2 hours to reply (`traction.md`).
