# The launch kit

## Morning quick start (under 10 minutes)

1. Answer any macOS alert on screen yourself, put on Do Not Disturb, and hide every app that isn't in the shot.
2. `scripts/launch/shoot.sh --preflight`: fix any line marked `fix` (it says how), until it prints `ready`.
3. `scripts/launch/shoot.sh --rehearse`: every request as a dry run; anything flagged would ask or fail. If the full set flags, use `--set simple` below.
4. `scripts/launch/shoot.sh --repo-url github.com/<github-user>/wingsuit` (add `--set simple` for the safer set): follow its prompts: press Enter on each cue, and type the word a cue asks for (`1`, `stop`, `just do it`) in the pill.
5. Watch `docs/launch/media/wingsuit-launch-16x9.mp4` and `-1x1.mp4` with the sound on and off, then confirm the posts' **[confirm after shoot]** lines against `docs/launch/shoot-log.md`.

## What's here

| File | What |
|---|---|
| `shoot-plan.md` | The shots, the exact wording, the setup, and the one command (§0) |
| `../../scripts/launch/takes.toml` | The takes as data: windows, requests, keys, cues, which shot each step starts |
| `edit-list.json`, `edit-list-simple.json` | The cuts on the 128 BPM grid; `shoot.sh` fills `src`, `in` and captions from the run |
| `shoot-log.md` | Written by `shoot.sh` after the shoot: every event's time and every line Wingsuit printed |
| `x-post.md`, `reddit-post.md` | The posts; the user posts them |
| `storyboard.md`, `hooks.md`, `music.md`, `screen-studio.md` | Background: the beat grid, hooks, the soundtrack, the recorder |
| `media/` | `music.mp3` (`make launch-music` rebuilds `music.wav`), stills, and the cut's outputs (gitignored) |

`make test-launch` runs the kit's tests (posts, music, edit list, the cut, the shoot runner with a stub Wingsuit).
