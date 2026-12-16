# Launch media

Everything here is made by the scripts in `scripts/launch/`. Large renders are not committed (see `.gitignore`): rerun the command to get them back.

| File | Committed | Made by |
|---|---|---|
| `music.mp3` | yes (1.2 MB, 320 kbps) | `make launch-music` |
| `music.wav` | no (5.8 MB) | `make launch-music`, the same bytes every run |
| `wingsuit-launch-16x9.mp4` | no | `scripts/launch/cut-video.sh docs/launch/edit-list.json` after the shoot |
| `wingsuit-launch-1x1.mp4` | no | the same command |
| `wingsuit-launch.srt` | no | the same command |
| `test/` | no | the placeholder rehearsal (below) |
| `stills/` | yes | frames from the placeholder rehearsal, to judge the look |

## The soundtrack

`scripts/launch/make-music.py` writes an original 30.000 s track at 128 BPM in A minor. Every sound is an oscillator or seeded noise rendered by the script, so there is nothing to license and nothing to credit. It is ours, under the repo's MIT license.

- **0.000 s:** the full kit on the first sample, with a crash.
- **15.000 s:** the lift. Open hats, 16th hats, the arpeggio an octave up, chord stabs, a fuller bass, the pad's filter opens. It is +2 LU louder and +6 dB brighter than the phrase before.
- **22.500 s (bar 13):** the kick and bass drop out.
- **28.125 s:** one hit (kick, crash, the A minor chord), then the tail fades to silence by 29.9 s.
- **Level:** −14.0 LUFS integrated, true peak −2.0 dBTP.

`make test-launch` checks all of that (`scripts/launch/tests/test_music.py`). Nobody has listened to it yet: it was made at night with no audio playback allowed. **Listen before you use it.** If it isn't good enough, `music.md` lists the fallbacks.

## Cutting the video

```sh
scripts/launch/cut-video.sh docs/launch/edit-list.json --var repo_url=github.com/<github-user>/wingsuit
```

The edit list (`docs/launch/edit-list.json`) is the storyboard as data. Each shot lasts a whole number of beats, and the shots must add up to exactly 16 bars, so every cut lands on the music's grid (one bar is 1.875 s). A shot fills its slot one of four ways:

| `fit` | What happens |
|---|---|
| `trim` (default) | Real time from `in`. |
| `hold` | Real time from `in` to `out`, then the last frame holds. |
| `speed` | All of `in`..`out` at one constant speed, at most `max_speed` (2×). |
| `ramp` | All of `in`..`out`: it starts and ends at real time and is fastest in the middle (a sin² ramp). The peak must stay within `max_speed`. |

`crop: [x, y, w, h]` (source pixels) punches in on part of the screen. Captions are given in beats from the shot's start. A caption runs until the next one in its shot, or to the shot's end. Cards are title or end cards: `lines` with a `style` (`title`, `body`, `url`, `small`) and the beat `at` which each line appears.

What the script does:
1. Checks the edit list and that every recording holds the seconds it needs.
2. Draws the stills with Pillow in **Mona Sans** (from `~/Library/Fonts`; SF Pro if it's missing): the dark "wall" background from the design, the window with rounded corners and a soft shadow, the captions as dark glass pills like Wingsuit's own, and the cards with the glide mark.
3. Renders each shot to its exact frame count, in 16:9 (1920×1080) and 1:1 (1080×1080). The square puts the window in the middle, a small mark and wordmark above it, and the captions in a band under it.
4. Joins the shots, burns in the captions (sound-off friendly), and lays the music under it, normalized to −14 LUFS with true peaks at or under −1 dBTP (two-pass `loudnorm`).
5. Writes H.264 High, yuv420p, 60 fps, AAC 256 kbps with `+faststart`, plus an `.srt` of the captions for X's caption upload.
6. Prints which shots were sped up. If any were, the alt text says so, and the post never says "real time".

Options: `--formats 16x9` (one format only), `--preset veryfast` (a fast draft), `--keep-work` (keep per-shot renders, stills and `plan.json`), `--out-dir DIR`.

## The placeholder rehearsal

Before the shoot, the whole pipeline was run on footage made by ffmpeg (`scripts/launch/make-placeholder-footage.sh`): three 1440×900 takes with a clock block that encodes the source time. The end-to-end test (`scripts/launch/tests/test_cut.py`) checks the outputs:
- the size, codec, 60 fps and exactly 1800 frames (30.000 s);
- every cut within 1.5 frames of its bar line;
- that trim, speed, ramp and hold each show the right source moments;
- that the captions are burned in;
- the SRT;
- the loudness.

The stills in `stills/` come from a render of the real edit list with placeholder footage in place of the takes.
