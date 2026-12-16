#!/usr/bin/env bash
# The launch video in one command (docs/launch/shoot-plan.md, "The one command").
#
#   scripts/launch/shoot.sh --preflight          read-only: Wingsuit, doctor, alerts, disk, music, recorder
#   scripts/launch/shoot.sh --rehearse           every request as a dry run; flags any that would ask or fail
#   scripts/launch/shoot.sh                      record every take, stamp it, fill the edit list, cut it
#
# Options: --set full|simple (default full), --recorder screencapture|screen-studio|none,
# --region x,y,w,h, --repo-url URL, --preset veryfast, --no-cut. All of them: shoot.sh --help.
# The takes are data in scripts/launch/takes.toml; the logic is scripts/launch/shoot.py.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
command -v python3 >/dev/null || { echo "shoot: python3 is needed" >&2; exit 1; }
exec python3 "$here/shoot.py" "$@"
