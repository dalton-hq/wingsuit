#!/bin/bash
# Setup and Settings launch Kev from the signed app, including local builds.
set -euo pipefail
if [[ $# != 1 || "$1" != /* ]]; then
  echo "Usage: scripts/stage-kev.sh /absolute/path/to/Wingsuit.app/Contents" >&2
  exit 2
fi
cd "$(dirname "$0")/.."
res="$1/Resources"
mkdir -p "$res/models"
cp models/kev.sh "$res/models/"
# Only the small, verified routing models and runtime go into the app. Kev and
# its Python environment remain optional, installed independently by models up.
speech="$res/models/speech"
mkdir -p "$speech/weights"
cp models/speech/{KEV-LICENSE,NOTICE.md} "$speech/"
cp models/speech/{assets,audience,entry,guard,linguistic,linkage,listener,network,phrasing,policy,slim,speech_server,turns}.py "$speech/"
python3 -B - "$speech/weights" <<'PY'
import sys
from pathlib import Path
sys.path.insert(0, "models/speech")
import assets

for name in assets.FILES:
    (Path(sys.argv[1]) / name).write_bytes(assets.verified(name))
PY
