# Music for the 30-second video (L4)

Date: 2026-12-16 · Owner: L4 · Status: options, for the user to choose at the gate

**What every option must allow:** use as the soundtrack of a promotional video posted on X, and the same file on GitHub (the README), with no fee per view. Whatever we choose, save its license proof in `docs/launch/music-license/` at the gate: the license page as a PDF, the track page URL, the track ID and the download date.

**The sound we want:** modern electronic, bright and confident, at or near 128 BPM. A clear downbeat at the start (or a section we can start on), a lift around 15 s, and a clean last hit or stop near 28 s. No vocals, because of the muted autoplay on X and the bar text on screen.

## Option A: fully original, made in code (recommended; we own it outright)

A small, self-contained generator writes a 30.0 s track at exactly 128 BPM. It renders oscillators and noise into a WAV, so it uses no samples, loops or third-party audio. We own every second of it, and it can be released under the repo's MIT license, or as CC0.

- **What it needs:**
  - Python 3, from the Command Line Tools: the standard library's `wave`, `math`, `struct` and `random` only, no packages;
  - macOS's built-in `afconvert`, to turn the WAV into AAC (`afconvert -f mp4f -d aac music.wav music.mp4`). Screen Studio takes MP3 or MP4 audio (`screen-studio.md` §2). Use `-f m4af` and an `.m4a` name if MP4 is refused; check that at the L2 rehearsal.
- **The arrangement on the grid:**

  | Bars | Time (s) | Layers |
  |---|---|---|
  | 1 | 0–1.875 | Full kit from beat 1 (the hook needs energy at once), a short riser into bar 2 |
  | 2–4 | 1.875–7.5 | Kick on every beat, offbeat hats, a sidechained saw-pad chord loop (i–VI–III–VII in A minor), and a plucked arpeggio |
  | 5–8 | 7.5–15.0 | Add an octave bass. A snare fill in bar 8. |
  | 9–12 | 15.0–22.5 | The lift: open hats, the arpeggio an octave up, a filter opening |
  | 13–15 | 22.5–28.125 | Drop the kick for bar 13 (shot 8, "Claude at its side"), back in at bar 14. A riser through bar 15. |
  | 16 | 28.125–30.0 | One big hit (kick, crash noise, the chord) on beat 1, then a 1.5 s tail and a fade to silence at 30.0 |

- **Where it lives:** `scripts/launch/make-music.py`, with output in `~/Movies/WingsuitLaunch/` (never committed; it is generated). A hermetic test checks that the length is 30.000 s ± 1 ms at 48 kHz, that the peak is ≤ −1 dBFS, and that the file is the same on every run for a fixed seed. See the plan, Task L4.
- **The risk:** synthesized music can sound cheap. Listen at the gate. If it isn't "cool", use option B or C, or have Wingsuit build a track in GarageBand from Apple Loops (option A2).

### Option A2: original, from Apple Loops in GarageBand

Apple's GarageBand license lets you use its Apple and third-party loops royalty-free "to create your own original music compositions or audio projects", and you may distribute the finished work. You may not distribute the loops on their own or repackage them as samples or music beds ([Apple support 102034](https://support.apple.com/en-us/102034)). A 30 s arrangement of several loops in a promo video is an original composition, so it is allowed.

- **What it needs:** GarageBand (free from Apple) and its loop library download (a few GB), installed by the user. About 30 minutes. It could be a fun extra B-roll: Wingsuit arranging loops in GarageBand.
- **No attribution needed.** One caveat: forum reports mention automated claims on other platforms against loop-based tracks. This is unlikely on X. Keep the GarageBand project file as proof.

## Option B: Pixabay Music (no attribution)

- **License:** the [Pixabay Content License](https://pixabay.com/service/license/). Content can be used free, commercially, **without attribution**. The [Pixabay FAQ](https://pixabay.com/service/faq/) says it may be used on social media. You may not sell or redistribute the track on its own, which we don't. The FAQ warns that some content may carry third-party rights (identifiable people, logos, **audio samples**). Only the full license text is binding, so save that text, not the summary.
- **How to pick:** search `https://pixabay.com/music/search/electronic%20upbeat/`, filter by length (> 0:30) and look for a listed BPM between 124 and 132. Tracks with a "Content ID registered" notice are not a problem for X, but skip them anyway in case the video is also posted on YouTube.
- **Attribution:** optional. A thanks in the thread's last post is a nice gesture: "Music: <title> by <artist> (Pixabay)".
- **Similar:** [Mixkit's free music license](https://mixkit.co/terms/) also allows social media marketing with no attribution. Mixkit's own page excludes TV, radio, CDs, DVDs and games, none of which we need. Check each track's license line, because Mixkit also has a "Restricted" non-commercial license for some items.

## Option C: Kevin MacLeod / Incompetech (CC BY 4.0)

- **License:** [Creative Commons Attribution 4.0](https://creativecommons.org/licenses/by/4.0/), per the [Incompetech FAQ](https://incompetech.com/music/royalty-free/faq.html). Commercial use is allowed **with credit**. A paid license that removes the credit requirement is also sold. Some older tracks are CC BY 3.0, and a few use a different license (filmmusic.io's standard license). Check the license on each track's own page.
- **Attribution text** (it must be in the post or the first reply, and in the README credits):

  ```
  Music: "<Track Title>" by Kevin MacLeod (incompetech.com), licensed under CC BY 4.0: https://creativecommons.org/licenses/by/4.0/
  ```

  Shorter, for a reply on X: `Music: "<Track Title>", Kevin MacLeod (incompetech.com), CC BY 4.0`
- **The cost:** the credit takes room in the thread. The catalog's electronic tracks are well known and can sound dated. Choose this only if A and B fail.

## 4. Cut points (for any track)

The storyboard runs on **128 BPM, 16 bars = 30.000 s**. For a track at another tempo, BPM:

- one bar is `240 / BPM` seconds;
- the number of bars is `N = round(30 × BPM / 240)`;
- the stretch factor is `30 / (N × 240 / BPM)`. Keep it within ±2%: re-time the shot ranges instead of stretching the audio further.

| BPM | Bar (s) | Bars in 30 s | Phrase lines (every 4 bars) | Last hit |
|---|---|---|---|---|
| **128** | 1.875 | 16 (exact) | 0, 7.5, 15.0, 22.5 | 28.125 |
| 120 | 2.000 | 15 (exact) | 0, 8.0, 16.0, 24.0 | 28.0 (bar 15); fade by 30.0 |
| 124 | 1.935 | 15.5, so use 15 and end at 29.03 | 0, 7.74, 15.48, 23.23 | 27.10 |
| 132 | 1.818 | 16.5, so use 16 and end at 29.09 | 0, 7.27, 14.55, 21.82 | 27.27 |

**Choosing the start of the track:** find the first downbeat of a high-energy section, usually after the intro, and call that `t0`. In Screen Studio, the background audio has to start at `t0`. If the editor can't offset audio, trim the track first with `afconvert` or ffmpeg (`ffmpeg -ss <t0> -t 30 -i in.mp3 -af "afade=t=out:st=28.5:d=1.5" music.mp3`).

**Fades:** no fade-in, because the hook needs the beat at once. A 1.5 s fade-out from 28.5 s.

**Level:** music only, about −14 LUFS integrated, with peaks at −1 dBFS or below.

## Only if needed: Higgsfield (a generated track)

A fallback, not a plan. Nothing is generated during prep.

**When to use it (the trigger).** Use it only if all of these are true:
- **both original routes fail.** That means option A (made in code) doesn't sound good enough at the gate, and option A2 (Apple Loops in GarageBand) is not possible or also falls short;
- the user wants a track made for this video rather than a library track (B or C);
- the user agrees before anything is generated.

**Which skill or command.** Use the `higgsfield-generate` skill with its audio default, **Seed Audio 1.0** (text-to-audio or music), run by the video owner after the gate.

The prompt describes the brief from the top of this file: "modern electronic, bright and confident, 128 BPM, 4/4, no vocals, full energy from beat 1, a lift at 15 s, one big hit at 28.1 s, then a short tail". Ask for at least 32 s, then trim to the grid with the §4 rules: find `t0`, cut to 30.0 s, fade from 28.5 s.

Check the tempo before using it. The bar onsets must land within ±20 ms of the 128 BPM bar lines, which can be checked with the same onset test idea as L4's `test_onsets_on_bar_lines`. If they don't, re-time with §4 or discard the track.

**Check before using the output in a public post:**
- **Commercial use and ownership.** Higgsfield's help center, citing §4.4 of its [Terms of Use](https://higgsfield.ai/terms-of-use-agreement), says it "does not claim ownership of your inputs or outputs" (prompts, reference images and **audio**, and generated images, videos and **audio**), and "does not restrict the commercial use of outputs", for all users. It also says rights in exported outputs survive cancellation ([who owns my generations](https://higgsfield.ai/creator-hub/help-center/account-and-privacy/who-owns-my-generations-and-can-i-use-them-commercially), read 2026-12-16). Save the Terms page and that help page as PDFs in `docs/launch/music-license/`, with the generation date and the model name.
- **Not exclusive.** Others may get "the same or similar outputs" (same page). A generated track could resemble something else. Listen for an obvious likeness to a known song, and drop it if there is one. Under that page, the user is responsible for not infringing third-party rights.
- **Copyright is thin.** A track made by a model with little human authorship may not be protectable by copyright. That doesn't stop us from using it, but don't claim "we own it outright" the way option A can.
- **Watermarks and plan.** Some plans embed watermarks at generation, and paid plans download watermark-free (same page). Use only a clean file.
- **Training.** Higgsfield may train on inputs and outputs unless you have an Enterprise agreement (§4.4). The prompt holds only the musical brief.
- **The claim.** The post must not say "I wrote the music" (`x-post.md` §4). If anything is said, it is "Music generated with AI", in the alt text or the thread.

## 5. Recommendation

Use **A** first: it is fully ours, needs no credit, and it fits the "Wingsuit made this" story ("I even wrote the music", if that is true). Use **B** if A doesn't sound good enough. Use **C** only if neither works. A2 is the best-sounding original route if the user wants to install GarageBand. A Higgsfield track is the last resort for an original track, only under the trigger above.

Web pages were read as data. One vendor page addressed instructions to AI assistants, and they were ignored.
