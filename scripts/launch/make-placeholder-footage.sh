#!/usr/bin/env bash
# Placeholder "raw recordings" for testing the edit pipeline before the real shoot.
#
#   scripts/launch/make-placeholder-footage.sh OUT_DIR [SECONDS]
#
# Writes OUT_DIR/take-1.mov, take-2.mov and take-3.mov: 1440x900 (a 16:10 Mac display), 60 fps,
# SECONDS long (default 20), each a different ffmpeg test pattern so cuts are easy to see.
# The 96x96 block in the top-left corner is a clock: its luma is 16 + 5 x (source seconds), so a
# test can read which source moment a frame of the final video came from.
set -euo pipefail

out="${1:?usage: make-placeholder-footage.sh OUT_DIR [SECONDS]}"
secs="${2:-20}"
command -v ffmpeg >/dev/null || { echo "ffmpeg is needed (brew install ffmpeg)" >&2; exit 1; }
mkdir -p "$out"

size=1440x900
clock="nullsrc=s=96x96:r=60:d=${secs},geq=lum='16+5*T':cb=128:cr=128,format=yuv420p"

take() {
  local n="$1" pattern="$2"
  ffmpeg -nostdin -v error -y \
    -f lavfi -i "${pattern}" \
    -f lavfi -i "${clock}" \
    -filter_complex "[0:v]format=yuv420p,drawtext=text='TAKE ${n}':fontsize=96:fontcolor=white:box=1:boxcolor=black@0.5:boxborderw=24:x=(w-tw)/2:y=h-th-120[bg];[bg][1:v]overlay=0:0:shortest=1,format=yuv420p[v]" \
    -map "[v]" -r 60 -c:v libx264 -preset veryfast -crf 16 -pix_fmt yuv420p -t "${secs}" \
    "$out/take-${n}.mov"
}

take 1 "testsrc2=s=${size}:r=60:d=${secs}"
take 2 "smptehdbars=s=${size}:r=60:d=${secs}"
take 3 "testsrc=s=${size}:r=60:d=${secs},negate"
echo "wrote $out/take-1.mov take-2.mov take-3.mov (${secs} s each)"
