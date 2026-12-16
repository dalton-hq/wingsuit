#!/usr/bin/env bash
# Cuts the 30-second launch video from raw screen recordings, an edit list and music.wav.
#
#   scripts/launch/cut-video.sh EDIT.json [options]
#
#   --out-dir DIR        write the outputs to DIR (default: the edit list's "out")
#   --formats LIST       16x9,1x1 (default both)
#   --var NAME=VALUE     fill {NAME} in cards and captions, e.g. --var repo_url=github.com/you/wingsuit
#   --preset P           x264 preset for the final encode (default slow; veryfast for drafts)
#   --crf N              x264 CRF for the final encode (default 18)
#   --keep-work          keep <out>-work/ (per-shot renders, stills, plan.json)
#
# Outputs, next to the edit list's "out" stem:
#   <out>-16x9.mp4   1920x1080, 60 fps, H.264 High + AAC, -14 LUFS, for X and the README
#   <out>-1x1.mp4    1080x1080, the same cut laid out for feeds, captions under the window
#   <out>.srt        the captions as subtitles, for X's caption upload
#
# Every cut lands on the music's beat grid (128 BPM: one bar is 1.875 s). The edit list format is
# in scripts/launch/edl.py and docs/launch/media/README.md; docs/launch/edit-list.json is the
# storyboard's cut. Needs ffmpeg (with libx264) and python3 with numpy and Pillow.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
for tool in ffmpeg ffprobe python3; do
  command -v "$tool" >/dev/null || { echo "cut-video: $tool is needed" >&2; exit 1; }
done
if ! python3 -c 'import numpy, PIL' 2>/dev/null; then
  echo "cut-video: python3 needs numpy and Pillow (python3 -m pip install numpy pillow)" >&2
  exit 1
fi
exec python3 "$here/cut.py" "$@"
