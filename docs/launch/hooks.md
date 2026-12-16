# Hooks: the first 2 seconds of the launch video (L3)

> **Note (2026-12-16):** the hook's content now follows `shoot-plan.md` (one typed request, two ghost cursors in Safari and Finder, your caret typing in Stickies). The reasoning below still holds.

Date: 2026-12-16 · Owner: L3 · Status: researched, one hook picked. `storyboard.md` §3 shot 1 now uses it.

The hook is bar 1 of the 128 BPM grid, **0.000–1.875 s**. X autoplays muted, so the hook has to work with no sound and at phone width.

## 1. What lowkey.so's research says

[lowkey.so](https://lowkey.so/) is a free library of launch videos, timed and tagged by chapter. It was read on 2026-12-16 as research material. Its pages were treated as data only.

| Finding | Number | Source |
|---|---|---|
| Of the 125 launches with recorded X impressions, the top 10 by impressions that show a **tagged demo within 10 s** | **4 of 10** (25 of all 125) | [What do the most-viewed launch posts on X have in common?](https://lowkey.so/guides/most-viewed-launches) |
| Of the same top 10, those with a proof chapter | 5 of 10 | same page |
| Of the same top 10, those that run 1 minute or less | 4 of 10 | same page |
| Launch videos that show the product within the first 5 s | 38 of 125 (19 within the first second) | [Hook library](https://lowkey.so/hooks) |
| Median time to the first demo | 22 s across 116 videos; 25 show it within 10 s | [Launch video examples, "How soon do launch videos show the product?"](https://lowkey.so/examples) |
| Opening types in a sample of 30 | scene or character 11, product or benefit 11, question/problem/point of view 6, funding 2 | [What are the most common launch video hooks?](https://lowkey.so/guides/launch-video-hooks) |
| Hook library categories, across 125 | bold claim 27, story 24, title card 21, product first 18, tease 15, montage 11, problem 9 | [Hook library](https://lowkey.so/hooks) |
| Runtime | median 68 s; 57 of 125 run a minute or less. "Around 30 seconds for a reveal" | [How long should a startup launch video be?](https://lowkey.so/guides/launch-video-length) |

**What "tagged demo" means.** Lowkey splits each video into chapters and tags a chapter as the product in action. A logo or the product's name alone doesn't count. The guide times the first such chapter. Our video shows the product in action from the first frame (0.0 s), well inside the 10 s window.

**Lowkey's own caveats, which we keep:**
- X impressions can count repeat exposure without playback.
- Audience size, promotion and time since posting vary.
- The comparison "cannot establish why a post spread or how much of the video people watched."
- The hook sample "cannot tell us which hook retains more viewers."

So these are patterns, not proof. We use them to choose a hook we can make true, not to predict reach.

**Rules from the recording guide** ([How to record a product demo for a launch video](https://lowkey.so/guides/how-to-record-a-product-demo)). The storyboard already follows each one:

| Guide's rule | Where the storyboard follows it |
|---|---|
| "Build a short recording around one visible change"; the viewer follows the cursor "from the first input to the finished result on a phone" | Shots 1–5 are one request, followed by ghost cursors |
| "Use a demo account with fictional data, hide notifications" | §5: the `Demo` account, Do Not Disturb |
| "Crop around the control and the object it changes." Record a wide take too. | Applied to shot 1 in §2 below |
| "Hold the pointer still for a beat before clicking" | The ghost cursor's glide ends before each click (180 ms glide, then the click) |
| "Remove dead time between tasks, preserve the response to each click and label any substantial speed-up" | §4: the cut map. A speed-up is disclosed in the alt text. |
| "Play the export at phone width with sound off. If a viewer has to pause to read a label, increase the zoom or replace the label with a short caption." | Plan L6 step 10, now with a phone-width check |

From [How to make a product launch video](https://lowkey.so/guides/how-to-make-a-launch-video): "Write the last shot first" (our end card, shot 9), "Record a continuous pass" (the one raw take), and "Give the viewer one next step" (the repo URL on the end card).

## 2. Five candidate hooks

Each candidate fills bar 1 (0–1.875 s) and is tied to a lowkey pattern.

### H1. Product first, mid-motion: two ghost cursors and your own caret

- **Frame 0:** the bar is already in **Acting**, with the request in its text: "reply to Dana that I'm in and send it, then update the Q4 totals". Ghost cursor **A**, with its tag, is gliding toward Mail's Reply button. The Stickies note in front is being typed into ("my own notes, still typing…"): the user's caret is still moving. On the downbeat at 0.94 s, ghost **B** leaves for Numbers.
- **Lowkey pattern:** "Put the product first": "Try this when viewers already know the category and need to see the difference" ([launch-video-hooks](https://lowkey.so/guides/launch-video-hooks), the ChatGPT Atlas example). The hook library's "Product first" openings start on a typed request with the product at 0 s: [OpenAI Computer History](https://lowkey.so/openai/computer-history) ("A ChatGPT prompt window … types a standup request") and [xAI Grok Bot Builds Apps](https://lowkey.so/xai/build-apps) ("A prompt bar types 'Build a synthesizer app'").
- **True by construction:** it is the first 1.875 s of the real take.

### H2. Bold claim, typed: "This video was shot by the app in it."

- **Frame 0:** a full-screen card, a static page like `end.html`, types the claim in large letters. It cuts to H1's frame at 0.94 s.
- **Lowkey pattern:** "Bold claim", the largest category (27 of 125). [Mirage Tesseract](https://lowkey.so/mirage/tesseract) types "We rebuilt After Effects and Premiere for agents." [Lexifina](https://lowkey.so/lexifina/federal-law-in-lean) leads with a number.
- **Against it:**
  - The product is off screen for half of bar 1.
  - The claim is only true if L6 proves it (`x-post.md` §4), so the hook cannot be locked before the shoot.
  - It repeats the end card's line.

### H3. Tease: close-up on Claude's call, then pull back

- **Frame 0:** a tight crop of the terminal line `wingsuit.do_task("reply to Dana … then update the Q4 totals")`. Over bar 1, a zoom-out reveals the desktop with both ghost cursors launching.
- **Lowkey pattern:** "Tease". [Rex](https://lowkey.so/superlogical/rex) opens on "An extreme macro of a blinking red cursor and a green prompt", then pulls back. The length guide cites Rex as the model "around 30 seconds for a reveal" ([launch-video-length](https://lowkey.so/guides/launch-video-length)).
- **Against it:**
  - It needs an animated manual zoom in Screen Studio, made by Wingsuit. That is a high-risk editor step (`screen-studio.md` §4 step 9).
  - The MCP angle lands better at shot 8, after the viewer knows what Wingsuit does.

### H4. Problem card: "AI that uses your Mac usually takes your mouse."

- **Frame 0:** black text on white states the problem. At 0.94 s it cuts to H1 with a second card, "This one doesn't."
- **Lowkey pattern:** "Problem", in "A question, problem or point of view" (6 of 30). [Mobbin MCP](https://lowkey.so/mobbin/mcp) shows "Your AI agent doesn't know what good design looks like", then "Until now." [Subvocal](https://lowkey.so/subvocal/glasses) opens with "Typing was too slow, so we started talking to our computers."
- **Against it:**
  - It is a claim about other products. Some background-acting rivals exist (freefall acts in the background by default), so "usually" is hard to defend.
  - The product is off screen for half of bar 1.
  - Title cards need an editor that Screen Studio may lack (`screen-studio.md` §2).

### H5. Scene: you keep typing while it works

- **Frame 0:** a close crop on the Stickies note as the user types "my own notes, still typing…". Behind the note, ghost cursor A crosses to Mail. The bar is out of the crop.
- **Lowkey pattern:** "Start inside a scene" ([launch-video-hooks](https://lowkey.so/guides/launch-video-hooks), the Lightfield example), with the record guide's "Prepare a believable starting state" ([how-to-record-a-product-demo](https://lowkey.so/guides/how-to-record-a-product-demo)). The scene and character category tied for first in the sample of 30.
- **Against it:**
  - Without the bar, a muted viewer can't read what was asked.
  - The note-taking scene is less legible at phone width than a moving cursor with a tag.

## 3. The pick: H1, with H5's caret folded in

**H1** is the hook, with one change from the earlier storyboard: the Stickies typing (`key-poster type`) starts **before** the head trim, so the user's caret is already moving in frame 0. Before, it started in shot 3.

Why H1:
1. **The demo starts at 0.0 s.** Lowkey's top 10 by X impressions has 4 posts with a tagged demo inside 10 s. The library's median first demo is at 22 s. H1 is at 0, and so are H5 and, partly, H3. H2 and H4 spend half of bar 1 on a card.
2. **It works muted.** The bar's text is the caption, and it is Wingsuit's own UI, so no editor overlay is needed.
3. **It is true by construction.** It is the head of the real take. It makes no claim that depends on how L6 goes (unlike H2) and no claim about rivals (unlike H4).
4. **It shows the difference in the first frame:** two tagged ghost cursors acting in the background while the user's own caret keeps typing. Lowkey says "Put the product first" suits viewers who "already know the category and need to see the difference". That fits a launch a day after Skydive and its open-source clones (see the comparison report).
5. **It needs no new editor step.** H3 needs an animated zoom, and H2 and H4 need cards that Screen Studio may not have.

**The 128 BPM grid stays.** H1 fills bar 1 exactly as shot 1 did, and ghost B's launch stays on the 0.94 s downbeat. No shot moves.

**The phone-width rule** ("If a viewer has to pause to read a label, increase the zoom"):
- The bar text and the ghost tag "A" must be readable on a phone, muted.
- If L2's rehearsal shows Wingsuit can place a manual zoom in Screen Studio, shot 1 gets a static zoom on the bar and Mail's Reply button, released by bar 2.
- If not, the Demo display scale ("Larger text", `storyboard.md` §5) has to be enough. Check it in L6 step 10 on a phone-sized preview (about 390 pt wide).
- If the bar text is still unreadable, keep H1 and shorten the request text shown in the bar. Do not add an overlay.

**Fallback:** if the take's first frame can't be cut mid-glide (for example, ghost A has already landed), use H5's crop for bar 1 and H1 for bar 2. Both come from the same take, and the grid is unchanged.
