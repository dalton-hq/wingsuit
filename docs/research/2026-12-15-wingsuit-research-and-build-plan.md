# Wingsuit: research and build plan

Dec 15, 2026 · The Wingsuit authors

> This is the source plan Wingsuit is built from, copied in as written by its author. Inline source links from the original were not carried over; the source list is at the end. Two diagrams ("widgets") in the original are described in words where they appeared. The build decisions layered on top of this plan live in `docs/superpowers/specs/2026-12-15-wingsuit-design.md`. The visual design lives in `docs/design/wingsuit-overlay-designs.pdf`.

## TL;DR

North star: extremely fast, works extremely well, talks like a person. Every choice below serves those three first.

Skydive feels natural because it streams your screen and voice, acts while you are still talking, draws its answers on your screen, and lets go the moment you touch the mouse. It falls short because it is one agent on your one cursor, one model, Mac only, with hour caps starting at $100 a month.

- **Copy:** acting mid-sentence, the on-screen overlay, instant takeover, soft confirms.
- **Beat:** a pilot that runs several agents in parallel, each on its own background cursor, so you keep your mouse. Any model, private by default, no caps, open source.
- **Proof it is buildable:** OpenAI's own Codex already runs parallel background cursors on the Mac, and cua-driver does the same in open source under MIT.
- **Biggest risk:** matching Skydive's speed without OpenAI's custom streaming stack. Our answer: three loops at three speeds, far fewer model calls, and narrow Accessibility queries instead of full-tree dumps.

How it works: streaming speech-to-text in, the screen turned into a short numbered list, Laya and Kev picking each action in tens of milliseconds, cua-driver acting in the background, and an LLM only when the picker is unsure. The look follows Skydive's patterns: one pill, named cursors, on-screen annotations, soft confirms.

## North star: fast, reliable, human

Three things beat everything else in this doc: Wingsuit must be extremely fast, work extremely well, and talk like a person. No product hits all three today. Skydive is fast, but observers still call reliability the open question (Latent Space). The best open voice models feel natural but still reply about half a second to a full second slower than a human.

### The bar

Targets are our proposal. Track them like SLOs: p50 and p95 per loop, on every release.

| Metric | Human or best today | Wingsuit target |
|---|---|---|
| Reply gap after you stop talking | Humans: about 200 ms (CORDIS). Best open full-duplex: 448 ms (NemotronLabs VoiceChat) to 1.00 s (AmphionLive). Moshi replies in 0.44 s but cuts in early on 85% of turns | p50 under 500 ms, early cut-ins under 5% |
| Acknowledge a request | No public number | Spoken or on-screen "on it" in under 300 ms |
| First action | Skydive acts before you finish talking | Same: the safe first step starts mid-sentence |
| Task time | Skydive: about 2 min per OSWorld 2.1 task, down from 11 | 2 min or less, at equal or better accuracy |
| Steps vs a human | Best agents take 2.7x to 4.3x the human minimum (OSWorld-Human) | 1.5x or less |
| Success rate | OSWorld 2.0: best closed 77.9 (Claude Fable 5.1), best open weights 61.7 (MiniMax M3.1 Flash) (LLM Learner) | Match the best model the user can call. Label open-weights mode honestly |
| Stuck in loops | 23% of one agent's failures were loops, and it recovered only 54% of the time (OSWorld-Human) | Detect a loop within 3 repeats and roll back |

### Three loops, three speeds

Humans hit 200 ms by predicting how the other person will finish and preparing the reply while still listening (CORDIS). Wingsuit copies that: a fast loop never waits for a slow one.

| Loop | Budget | Runs | Job | Building blocks |
|---|---|---|---|---|
| Reflex | Under 100 ms | On device | Voice activity, end of turn, barge-in, cursor motion, overlay, screen change events | Silero VAD plus Smart Turn v3: 8M params, BSD-2, 10 to 100 ms, 23 languages (Smart Turn) |
| Conversation | Under 500 ms | Cloud or local | The pilot: listens while talking, backchannels, preambles, hands work off | Streaming speech-to-text plus Laya for turn and intent. Full-duplex models are a later upgrade |
| Action | About 1 s a step | Cloud or local | Grounds and runs grouped actions, checks results | Kev picks targets on /v1/systemone and cua-driver acts. An LLM only when unsure |
| Deep think | Seconds, rarely | Cloud | Hard plans and recovery | The strongest model the user can call |

### How to be extremely fast

1. **Start before the sentence ends.** Stream partial transcripts into intent. Run the safe first step (open the app, find the window) while the user is still talking, like Skydive.
2. **Never go silent.** Say or show a short preamble right away, then narrate progress. GPT-Realtime-2 already supports preambles and several tool calls at once (OpenAI).
3. **Cut model calls, not clicks.** Model calls eat the clock: planning took 53% to 75% of task time, and reflection or judging another 23% to 34%. Screenshots, grounding and actions were a few percent each (OSWorld-Human).
4. **Batch actions per look.** Grouping actions that share one observation cut LibreOffice Calc tasks from 13.2 steps to 4.5 (OSWorld-Human).
5. **Keep prompts short.** Resending the full history made late steps up to 3x slower. Compress history, cache prefixes, decode speculatively (OSWorld-Human).
6. **Ask the UI narrow questions.** Building one full Accessibility tree took 3 to 26 s and added thousands of tokens (OSWorld-Human). Query the one element you need and listen for change events instead.
7. **Replay what works.** Save successful action sequences as skills and replay them at machine speed. Call the model only when the screen differs from the recording (our proposal).
8. **Run in parallel.** The fastest step is the one running in another window at the same time (see Subtasking below).

### How to work extremely well

1. **Check every action cheaply.** Confirm the expected change with a screen or Accessibility diff, not another model call.
2. **Catch loops early.** In long failing runs, 66% of steps were wasted in grounding loops (OSWorld-Human). Detect repeats and roll back to the last good state.
3. **Ask, don't guess.** In live tests, Skydive opened Google when told to win GeoGuessr, and picked the wrong person in a video (Latent Space). A one-line spoken question costs 2 seconds. A wrong guess costs minutes.
4. **Best model per role.** Closed models lead OSWorld 2.0 by about 16 points over the best open weights (LLM Learner). Default to the strongest model the user can call, and keep open weights for private mode.
5. **Measure from day one.** Run OSWorld 2.1 for success, OSWorld-Human-style step efficiency for speed, and Full-Duplex-Bench for voice, on every release.

### How to sound like a person

1. **Full duplex.** Listen while speaking. Keep talking through "mm-hm", stop for real interruptions. AmphionLive 9B keeps talking through 92.9% of backchannels and responds to 88% of interruptions (AmphionLive).
2. **Semantic end of turn, not a silence timer.** In LiveKit's test, a text-based detector cut in at three mid-turn pauses, while the audio model waited for the real end (LiveKit).
3. **Fast and polite, both.** Moshi is the fastest open model at 0.44 s, but it cut in early on 85% of turns (AmphionLive). Tune both numbers, never latency alone.
4. **Know when it is not being talked to.** AmphionLive still answered 88% of side conversations (AmphionLive). Skydive says it usually knows (VentureBeat). This is a must-win.
5. **Audio straight in.** Skydive feeds your voice to the model as audio tokens, with no separate transcription step (Latent Space). Wingsuit starts with streaming speech-to-text instead, so any model plugs in, and keeps speech-native models as a later upgrade.
6. **Split the talker from the doer.** The voice model hands work to a backend agent with a short spoken acknowledgment, relays progress, and lets the user steer mid-task (AmphionLive). That is our pilot.

## How Wingsuit works

*(Diagram in the original:)* Speech and screen both become text. Laya and Kev pick the next action in tens of milliseconds, cua-driver does it in the background, and the overlay shows every step. The LLM steps in only when the picker is unsure or words must be written.

### Voice to action

Speech-to-text is the right front door. It keeps every model swappable, it gives decision models the text they need, and you can read exactly what Wingsuit heard. The trick is to treat the transcript as a live stream, not a finished sentence.

#### The pipeline

1. **Listen on device.** Silero VAD and Smart Turn decide when speech starts, when you pause to think, and when you are done.
2. **Transcribe while you talk.** A streaming model sends partial words as you speak. Voxtral Realtime is open (Apache 2.0), its delay is tunable in 80 ms steps, and at 480 ms its English error rate is 8.47% vs 8.39% for offline Whisper (Voxtral). Parakeet TDT 0.6B is the small option, near 6% (Apidog). Hosted fallback: GPT-Realtime-Whisper at $0.017 a minute (OpenAI).
3. **Re-ask on every new word.** Send the running transcript and the screen's element list to the decision model with a small bundle of questions, and cancel the stale request. jev-voice-browser works this way: about ten questions per request, nine answered in about 400 ms (jev-voice-browser).
4. **Act early when it is safe.** If the target is clear and the action is reversible, do it before the sentence ends (commit rules below).
5. **Commit at end of turn.** When Smart Turn says you are done, run the rest. Hand anything multi-step or wordy to the LLM.
6. **Stop on barge-in.** New speech cancels the in-flight action at the next safe point, and the loop starts again.

#### Questions asked on every word

All answered in one forward pass, in parallel.

| Question | Type | Options |
|---|---|---|
| Is this for Wingsuit? | Yes or no | yes, no |
| What kind of speech? | Choice | command, dictation, edit of dictation, question, chatter |
| Still talking? | Yes or no | yes, no |
| Which window? | Choice | the open windows |
| Which element? | Choice | the numbered candidates on screen |
| Which action? | Choice | click, type, scroll, open, select, drag, shortcut |
| How risky? | Score | 1 (read only) to 5 (send, delete, pay) |

#### When to act

Thresholds are our starting guess. Tune them on real sessions.

| Action class | Examples | Fire when |
|---|---|---|
| Safe, reversible | open an app, focus a window, scroll, jump to a search field | Mid-sentence, confidence 0.8 or higher |
| Dictation | your words typed into a field | Word by word as they arrive, with voice edits like "make that a colon" |
| State change | Save, apply a filter, change a setting | End of turn, confidence 0.7 or higher |
| Risky | send, delete, pay, post | End of turn plus a soft confirm |
| Unsure | anything under 0.45 | Numbered badges and "which one?" |

The 0.45 floor comes from jev-voice-browser, which shows numbered badges below it (jev-voice-browser).

#### The hard part: command vs dictation

"Write to Dana that I'm late, and then send it" mixes both. The decision model labels each span: dictation spans are typed exactly as spoken, command spans drive actions. "Add a colon" in the middle of dictation is an edit, not text. This needs its own test set from day one.

#### Quiet mode

Speech-to-text also makes offices easy: a push-to-talk key, and typing in the same pill. Same pipeline, same questions, just text in.

### Screen to text and the decision model

Kev and Laya cannot see and cannot write. So Wingsuit turns the screen into a short numbered list, lets the decision model pick from it, and gets text from your own words or from an LLM.

#### 1. Turn the screen into a short list

- Read the focused window's Accessibility elements: role, label, value, position. Never dump the whole tree, which took 3 to 26 s per tree in the OSWorld-Human study.
- Keep only the best candidates: words that match the transcript, visible on screen, in the focused window. 20 or fewer for Laya, up to about 100 for Kev.
- Number them. The same numbers become the on-screen badges when Wingsuit has to ask.
- No Accessibility (canvas apps, games, some web content)? Run a vision pass that turns a screenshot into numbered boxes, then ask the same questions. Or call a decision model that takes images: Elephant-1 (9B, MIT) and Karpo Decision 31B (Apache-2.0) both do (Pinggy).

#### 2. Right model for each question

| Job | Model | Why |
|---|---|---|
| Quick yes or no questions (for me? still talking? risky?) | Laya, on CPU | 421M params, 33 to 40 ms per question on a T4, ten batched questions in 72 ms (Laya) |
| Picking among many elements | Kev 0.8B to 4B, local | Same /v1/systemone API as Jev. Kev 0.8B: 77 ms on an M3 Pro (Pinggy) |
| Hard picks, images, crowded screens | Karpo Decision 31B or hosted Jev, cloud | Karpo ranks first on Decision Index at 94 ms median and takes images (Pinggy) |
| Plans, composed text, recovery | A strong LLM | Called only when the pickers are unsure or words must be written |

Why not Laya for everything: its English checkpoint reads only 512 tokens, it does poorly past about 20 options, and the base checkpoints are near chance until fine-tuned (Laya). So Laya gets the small questions, Kev gets the picks, and we fine-tune both on Wingsuit's own opt-in logs.

#### 3. Get text from the right place

- **Your own words.** Dictation spans are typed exactly as spoken, the way jev-voice-browser reuses your words instead of rewriting them (jev-voice-browser).
- **Composed text.** "Reply that I'm in" goes to a small fast LLM, streamed into the field so you watch it appear.
- **Fixed text.** Menu names, shortcuts and file names come from the element list itself.

#### 4. Code to the protocol, not the model

Jev and Kev share POST /v1/systemone (Kev), and the Verdict server exposes Laya on the same endpoint (Verdict). Wingsuit speaks only that API, so swapping Laya, Kev, Karpo or hosted Jev is a config change.

### UX and design, modeled on Skydive

Skydive's design works because the computer stays yours and the agent shows its work right where it acts. Copy those patterns, not its pixels: Wingsuit gets its own look.

| Surface | Skydive | Wingsuit |
|---|---|---|
| Summon | A button next to your profile, a Dock icon, or Ctrl+Space (docs) | A global hotkey and a menu bar icon. Hold to talk, tap to toggle |
| Home base | A compact floating overlay with a Stop button, not a full window (aiagentskit) | A small pill at the bottom center: live waveform, live transcript, Stop. It expands into a text box |
| Voice state | Mic to start, waveform to end the voice connection (docs) | Pill states: idle, listening, thinking, acting, waiting for you. One color and one motion per state |
| Agent cursor | Its own visible cursor with adjustable speed (OpenAI). Codex's cursor wiggles while thinking and takes its color from your wallpaper (MacStories) | A ghost cursor per agent, with a name tag and its current step. Same speed setting |
| Talking back on screen | Text, simple drawings and annotations, like circling the button to click. Colors can change (OpenAI) | Same kit: circle, arrow, highlight, sticky note, numbered steps. Drawn on a click-through layer that fades after a few seconds |
| Asking you | Not described publicly | Numbered badges on the candidates plus a one-line question. Answer by voice ("two") or by click |
| Confirms | Pauses a few seconds and asks for review before sending or deleting (OpenAI) | A toast next to the target with a countdown ring: "Sending in 3 s. Say stop." |
| Takeover | Move your mouse and it yields. Stop button, or Esc twice (docs) | Same, plus window leases: touch a window and only that agent pauses |
| Typing while it works | A "Keep focus in Skydive" setting (docs) | The pill always takes typing. Your keys never reach an app an agent is driving |

#### Design rules

1. **One place to look.** The pill. Everything else appears on the thing it is about.
2. **Motion means work.** Cursors move, rings count down, the waveform breathes. When Wingsuit is idle, nothing moves.
3. **Never block the screen.** Overlays are click-through and short-lived.
4. **Show what it heard.** The live transcript is the best trust signal and the fastest way to catch a bad transcription.
5. **Calm by default.** A neutral pill, one accent color for "Wingsuit is acting", a warm color only for confirms.

*(Mock-up in the original:)* One moment: Agent A is about to send a reply, Agent B asks which column to update, and you keep talking through the pill. The pill shows what Wingsuit heard. Agent A circles Send and counts down before it acts, Agent B asks with numbered badges instead of guessing, and your own cursor stays free the whole time. (See page 1 of `docs/design/wingsuit-overlay-designs.pdf`.)

## Build plan

Build the fast loops first, and measure them before adding features. Each milestone ends with a number we can check. Numbers are our proposal.

1. **M0. Latency harness.** Record mic, screen and a timestamp for every stage. Exit: p50 and p95 for end of turn, first partial word, decision call and click, on every commit.
2. **M1. Voice in.** Silero VAD, Smart Turn, streaming speech-to-text, and the pill with a live transcript. Exit: first partial word under 300 ms, end-of-turn call under 500 ms, early cut-ins under 5% on our recordings.
3. **M2. One agent, voice to click.** Element list from Accessibility, Laya and Kev on /v1/systemone, cua-driver to act, the commit rules. Exit: the safe first step fires before you finish talking, and the right target is picked in 90% of a 200-command test set across 10 Mac apps.
4. **M3. The overlay.** Ghost cursor, annotations, numbered badges, soft confirms, takeover. Exit: every action is visible before it lands, and Esc twice stops all work in under 100 ms.
5. **M4. Hard tasks.** LLM fallback for plans and text, a check after every action, loop detection and rollback. Exit: an OSWorld 2.1 subset at 2 min or less per task.
6. **M5. Parallel agents.** Pilot plus several agents, window leases, background input. Exit: two agents and you working at once, with zero stolen focus.
7. **M6. Open-source launch.** Permissive license, docs, and the latency dashboard in public. Exit: one-command install on macOS.

Keep every dependency permissive. cua's perception add-ons are AGPL, so stay on the MIT driver.

## Open questions

- [ ] Which Kev size is fast enough on a 16 GB Mac? We only have public timings for 0.8B (M3 Pro) and 4B (M5).
- [ ] Where do fine-tuning logs come from? We need opt-in recordings of voice commands with the screen state to tune Laya and Kev.
- [ ] Does Wingsuit need to talk back by voice, or are the overlay plus short spoken confirms enough? Decide after M3 user tests.
- [ ] Default cloud picker: hosted Jev or a hosted Karpo, and the cost per hour of use.
- [ ] Exact Skydive visuals (sizes, motion, colors) are not documented in text. Do a screen-recording teardown once we have access.
- [ ] Languages: Voxtral Realtime covers 13. Check which ones our first users need.
- [ ] Wingsuit's own license: MIT or Apache-2.0.

## Research behind the plan

Everything below is the research the plan stands on: how Skydive works and where it falls short, background computer use, and the decision-model landscape.

### What Skydive is and how it works

Skydive is OpenAI's real-time computer-use mode in the ChatGPT desktop app for macOS, launched on December 14, 2026. You talk or type, and it drives your Mac live: it watches the screen, clicks, types, scrolls, and draws on top of your apps.

The big change is the loop. Older computer-use agents take a screenshot, call the model, click, then take a new screenshot. Skydive streams live video of the whole desktop plus raw mic audio into GPT-6.1 Terra, and the model watches, reasons and acts at the same time (VentureBeat).

| Area | Skydive at launch |
|---|---|
| Where it runs | ChatGPT desktop app, macOS only. Windows is planned, no date |
| Who gets it | ChatGPT Pro outside the EEA, UK and Switzerland. Business Premium in all supported regions |
| Model | GPT-6.1 Terra only. OpenAI says there are no plans for model choice |
| Speed | 17x faster perception-to-click on Default, 26x on Fastest (Pro 500 only). OSWorld 2.1: about 2 min per task vs 11, similar accuracy |
| Usage caps (hours/week) | Shared with ChatGPT and Codex. Pro 100: ~5. Pro 200: ~10. Pro 500: ~25 Default or ~2.7 Fastest. Business Premium: ~5. Listening counts, even in silence |
| Opening | Skydive button next to your profile, Dock icon, or Ctrl+Space |
| Stopping | Move your mouse to take over, press Stop, or press Esc twice |
| Safety | Lightweight probes check tokens before execution and escalate to a reasoning model. Pauses a few seconds before sending messages or deleting files |
| Privacy | Raw video, audio and images are not kept. If a safety check fires: a transcript, a text summary of the screen and an action log, kept up to 30 days |
| Permissions | macOS screen recording and accessibility. No Full Disk Access |

Sources: ChatGPT docs, VentureBeat, explainx.

### Why it feels natural

Skydive feels natural because it acts like a person sitting next to you, not a bot taking turns. It streams instead of polling, talks back on your screen, and gives up the mouse the moment you touch it.

| Pattern | What Skydive does | Why it lands |
|---|---|---|
| Streams, not turns | Continuous screen video and raw mic audio go into the model. It watches, reasons and acts in parallel | It sees time pass, so it reacts mid-action instead of after a screenshot round trip |
| Starts before you finish | Acts on step one while you are still talking. You can cut in by voice any time | No dead air. It feels like someone who is already moving |
| No push-to-talk | Usually tells when you talk to it vs to someone else in the room | You talk normally, no button ritual |
| Voice or text, any time | Switch mid-session. Typed follow-ups work while it is in other apps. A "Keep focus in Skydive" setting lets you type while it drives | Works on the couch and in a quiet office |
| Talks back on the screen | Text, annotations and drawings over your apps. Circles where to click, teaches tools like layer masks. Overlay colors can change | The answer sits on the thing it is about. It shows instead of tells |
| You stay in control | Move your mouse and it yields, then resumes when you pause. Stop button or Esc twice | Safe to let it run. Takeover costs zero effort |
| Soft confirms | Pauses a few seconds and asks for review before sending a message or deleting files | Guardrails without modal walls |
| Raw speed | 17x faster perception-to-click. Fastest mode clicks up to 300 times a minute. Tasks take about 2 min instead of 11 | At this speed it stops feeling like an agent and starts feeling like an interface |
| Your real Mac | Runs on your own apps and logins, not a cloud sandbox. Visible cursor with adjustable speed | Nothing to set up, nothing to reconnect |

The craft has a source. OpenAI bought Sky's maker, Software Applications Inc., in October 2025. Its co-founders Ari Weinstein and Conrad Kramer built Workflow, which Apple bought and turned into Shortcuts (TechCrunch). Weinstein now speaks for Skydive.

Sources: OpenAI, ChatGPT docs, VentureBeat, explainx (300 clicks a minute, citing TechCrunch).

### What users praise

Speed is the headline, and accessibility is the clearest real-world win. The Hacker News launch thread hit 873 points and 825 comments, the most discussed tech story that day (Finexus).

- **Speed.** A two-hour hands-on calls it "lightning fast" and better than anything off the shelf (AGI Hunt). Several early testers say it moves faster than they can by hand (skills-hub).
- **The sci-fi moment.** HN commenters say it is finally the assistant Siri was supposed to be (HN). Matt Shumer says it feels like science fiction when it works (skills-hub).
- **Accessibility.** About five HN comments name it as the biggest benefit. OpenAI's launch shows a co-founder with a spinal injury editing video in Premiere by voice (VentureBeat).
- **Real output.** Users report building slideshows and small apps by voice, and some say voice input made them far more productive (HN).

### What's missing and what users complain about

Skydive is one agent, on one cursor, on one Mac, on one model. Almost every complaint comes back to that shape. Complaints are the largest theme in the HN thread, about 30 substantive comments (HN).

| Gap | What is wrong | Evidence |
|---|---|---|
| Takes over your computer | It drives your real cursor. Touch the mouse and it pauses. You cannot work while it works | ChatGPT docs, HN |
| Single-threaded | Struggles to type two things at once. OpenAI documents no parallel tasks | AGI Hunt, OpenAI |
| Privacy | Full desktop video goes to the cloud, including background windows and other monitors. No on-device blackout zones. Flagged records kept up to 30 days | VentureBeat |
| Cost and caps | About 5 h/week on Pro 100. 2.7 h/week in Fastest on Pro 500. Listening counts even in silence. About 6 HN comments call it too expensive | OpenAI, HN |
| Judgment lags speed | Silly mistakes and slow routes on simple tasks | skills-hub, TechSpot |
| One model, no API | GPT-6.1 Terra only, with no plans for model choice. No developer API announced | VentureBeat, explainx |
| Mac only, region locks | No Windows (planned, no date), no Linux. Pro users in the EEA, UK and Switzerland wait | OpenAI |
| Voice in shared spaces | Talking to your computer all day in an office is awkward | HN |
| Not proactive | Acts only when asked. No background or scheduled work | HN, OpenAI |
| Small gaps | No pinch-to-zoom. Needs a live connection. Bot detection on sites. Slow apps cap its speed | VentureBeat, HN, OpenAI |

### Subtasking and shared mouse control

OpenAI already ships both halves, in two different products. Codex has run background computer use since April 2026: several agents work your Mac in parallel, each on its own cursor, while you keep working. Skydive ships the opposite trade: real-time voice and overlays, but one agent on your one cursor. Nobody ships both in one product. That is the Wingsuit wedge.

*(Diagram in the original:)* Codex proves parallel background cursors work. Skydive proves real-time voice with overlays works. Wingsuit puts both in one open product: you keep your cursor, the pilot keeps the conversation, and each agent works in its own window.

#### Why Skydive is single-threaded

- **One stream, one actor.** It watches the whole desktop and drives the real OS cursor, so you and the agent fight for the same pointer. Your input wins and it pauses (ChatGPT docs).
- **Two tasks break it.** A two-hour hands-on found it struggles with two typing tasks at once. Talking while it runs things helps, but coordinating work across windows is still hard (AGI Hunt).
- **Users already asked.** HN commenters want a separate user session or a virtual display so it can work without blocking them (HN).

#### How background, parallel control works today

- **Codex (OpenAI, closed).** Each agent sees, clicks and types with its own cursor, and several run in parallel without touching your work in other apps (OpenAI). It reads each app's Accessibility tree first and falls back to screenshots, coordinates and AppleScript. Its virtual cursors never bring apps to the front, wiggle while the model thinks, and take their color from your wallpaper (MacStories).
- **cua-driver (open source, MIT).** Posts clicks to one process through SkyLight's private SLEventPostToPid, so the global cursor never moves. It flips AppKit's active state without raising the window, so no Space switch. Element-indexed clicks fire Accessibility actions on hidden or covered targets (cua blog). It targets macOS, Windows and Linux, in the background only where the app and platform allow (cua GitHub).
- **Limits to plan for.** Canvas apps like Blender, Unity and games need a brief foreground moment, so the cursor jumps. Chromium turns synthetic right-clicks into left-clicks. The driver is v0.1 on private Apple APIs, so a macOS update can break it (cua blog). Accessibility trees can nest about 20 levels deep and are hard to parse (MacStories).
- **License trap.** cua's optional perception and set-of-marks add-ons are AGPL. Stay on the MIT driver to keep Wingsuit permissive (cua GitHub).

#### Design rules for Wingsuit (our proposal)

1. **One voice, many hands.** A single pilot holds the conversation and the overlay. It splits a request into subtasks and runs each as its own agent.
2. **Lease windows, not the screen.** An agent owns a window while it works there. Click into that window and only that agent pauses. The rest keep going.
3. **Ghost cursors with names.** Each agent draws its own labeled cursor on the overlay, so you always see who is doing what.
4. **Borrow the screen, never grab it.** When an app refuses background input, the agent asks for a few seconds of foreground and waits for a yes or a pause in your typing.
5. **Isolation on demand.** Long or risky jobs run in a VM instead of your desktop. cua's Lume already manages macOS and Linux VMs on Apple Silicon (cua GitHub).

### What Wingsuit should build

Copy Skydive's feel, beat it on control, privacy and openness, and skip full-desktop cloud video. Everything in this section is our proposal.

#### Copy: table stakes from day one

- Act while the user is still talking, with voice barge-in. No push-to-talk, with addressed-or-not detection.
- Voice and text, switchable mid-task, plus a text-first mode for open offices.
- The overlay: text, arrows, circles and drawings, and a teach mode that circles where to click.
- Instant takeover. User input always wins, plus a double-Esc kill switch.
- Soft confirms before send, delete, pay or post.
- Agent cursors that feel alive: adjustable speed, and a wiggle while the model thinks, like Codex.

#### Beat: the wedge

| Area | Skydive | Wingsuit |
|---|---|---|
| Parallel work | One agent, one task | A pilot plus several agents, each in its own window |
| Your mouse | The agent takes it and you wait | Background input per app, so you keep your cursor |
| Models | GPT-6.1 Terra only | Bring your own: speech-to-text, decision models (Laya, Kev) and any LLM, local or cloud |
| Privacy | Full desktop video to the cloud, no blackout zones | Capture only leased windows, blackout zones on device, local-only mode |
| Cost | Hour caps, from about 5 h/week at $100/month | Your own tokens, no caps |
| Platforms | macOS only | macOS first, then Linux and Windows through cua-driver |
| Proactive | Acts only when asked | Scheduled and background jobs, like Codex automations |
| Ownership | Closed, no API | Open source, MCP server, scriptable CLI |

**The perception bet.** Pixels are the slow path. Gemini Live, a leading realtime voice API, takes video as JPEG at 1 frame per second (Google Cloud). Skydive gets continuous video only because OpenAI rebuilt its own inference stack. Off-the-shelf APIs will not match that, so Wingsuit should act on narrow Accessibility queries and change events, never full-tree dumps (they are slow, see North star), and use pixels to check its work. Codex already reads the Accessibility tree first (MacStories).

#### Skip for v1

- Full-desktop continuous video to the cloud. It is costly and it is the top privacy complaint.
- Training our own model. Use the best available model for each role.
- Windows and Linux in v1. The driver supports them, but background limits differ per platform.
- Gestures like pinch-to-zoom, and mobile.

### Decision models: Jev, Kev, Laya and others

Decision models answer typed questions in one pass instead of writing text, which trades a little accuracy for a lot of speed. On TypeSafe's own tasks, Jev scored 67.8% vs 73.1% for Claude Opus 5, but answered in 0.4 s instead of 37.8 s (Pasquale Pillitteri). Jev itself is closed, hosted only, and takes no images or audio (VideoSDK).

| Model | License | Size | Speed | Images | Notes |
|---|---|---|---|---|---|
| Jev 1.14 (TypeSafe) | Closed, hosted | Not disclosed | 92 ms per task | No | Decision Index 60.24. $0.042 per million input tokens, output free |
| Kev | Apache-2.0 | 0.8B to 27B | 0.8B: 77 ms on M3 Pro. 4B: 721 ms for five questions on M5 | Not stated | Jev's /v1/systemone API. 27B scores 59.56 |
| Laya | Apache-2.0 | 421M | 33 to 40 ms per question on T4, runs on CPU | No | 512-token English context. Weak past about 20 options. Needs fine-tuning |
| Karpo Decision 31B | Apache-2.0 | 31B | 94 ms median | Yes | Decision Index 73.86, first place |
| Elephant-1 | MIT | 9B | 79 ms per task | Yes | Fits a 24 GB card |
| vLLM-SR d3-ultra | Apache-2.0 | 26B | 304 ms for one photo question | Yes, plus video | 131K-token context |

Sources: Pinggy (scores checked November 17 to 18, 2026; rankings change weekly), Kev, Laya, VideoSDK.

The open clones copy Jev's interface, not its model (Pasquale Pillitteri). Still, open decision models now lead Jev on public leaderboards (Pinggy), which is why Wingsuit codes to the protocol and keeps the model swappable.

## Sources

- OpenAI: Meet Skydive
- ChatGPT docs: Skydive
- VentureBeat: OpenAI unveils Skydive
- explainx: Skydive speed and hour limits
- aiagentskit: Skydive guide
- Latent Space: Skydive and realtime computer use
- TechSpot: Skydive is 20x faster
- skills-hub: early tester reactions
- AGI Hunt: two-hour hands-on
- Hacker News launch thread
- Finexus: HN thread stats
- TechCrunch: OpenAI buys Sky
- OpenAI: Codex for (almost) everything
- MacStories: Codex computer use review
- cua blog: macOS window internals
- cua on GitHub
- Google Cloud: Gemini Live API
- CORDIS: turn-taking in human communication
- OSWorld-Human: efficiency of computer-use agents (MLSys 2026)
- LLM Learner: OSWorld 2.0 leaderboard
- AmphionLive: open full-duplex voice agent
- NemotronLabs VoiceChat: open full-duplex speech model
- OpenAI: GPT-Realtime-2 and GPT-Realtime-Whisper
- Smart Turn on GitHub
- LiveKit: turn detector
- Voxtral Realtime paper
- Apidog: best open-source speech-to-text models
- VideoSDK: what is Jev
- Pasquale Pillitteri: Jev open-source clones
- Pinggy: open-source Jev alternatives compared
- Kev on Open Source Alternatives
- Laya on Hugging Face
- Verdict server for Laya
- jev-voice-browser write-up
