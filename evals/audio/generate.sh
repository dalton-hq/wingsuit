#!/usr/bin/env bash
# Render evals/audio/specs.jsonl into 16 kHz mono WAVs with ground truth, in
# evals/audio/generated (gitignored): {id}.wav and {id}.truth.json per spec.
#
#   evals/audio/generate.sh                    # every spec
#   evals/audio/generate.sh --out /tmp/audio   # elsewhere
#
# Uses macOS `say -o` (writes a file, plays nothing) and `afconvert`. Extra
# arguments go to `wingsuit bench gen-audio` and override the defaults.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CARGO="${CARGO:-$HOME/.cargo/bin/cargo}"

cd "$ROOT"
exec "$CARGO" run --quiet --release -p wingsuit -- bench gen-audio \
  --specs evals/audio/specs.jsonl --out evals/audio/generated "$@"
