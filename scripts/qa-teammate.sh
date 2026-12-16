#!/usr/bin/env bash
# The teammate suite: runs evals/teammate/*.toml through `wingsuit do` and scores each one.
#
#   scripts/qa-teammate.sh [id ...]                 run the suite (or just these tasks)
#     --kind simple|multi|goal   --wording plain|casual|indirect|messy   --tag NAME   --id ID
#     --dry-run      print what would run; change nothing
#     --list         print the matching task ids
#     --fake         fake desktop, stub wingsuit and a throwaway HOME: tests the runner itself
#     --preflight    read-only: can this terminal read the desktop, and which wingsuit runs?
#     --self-test    the hermetic tests (also part of `make test`)
#     --wingsuit PATH  --tasks DIR  --results DIR
#
# A real run opens TextEdit, Finder, Calculator, Preview, Safari, System Settings and Spotify in
# the background, and skips a task rather than touch a window you already have open. It never
# plays audio, sends anything or changes a system setting. See evals/teammate/README.md.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# tomllib needs Python 3.11 or newer; the Command Line Tools python is 3.9.
python=""
for candidate in "${QA_PYTHON:-}" python3 /opt/homebrew/bin/python3 python3.13 python3.12 python3.11; do
  [[ -n "$candidate" ]] || continue
  if "$candidate" -c 'import tomllib' >/dev/null 2>&1; then
    python="$(command -v "$candidate")"
    break
  fi
done

if [[ "${1:-}" == --self-test ]]; then
  if [[ -z "$python" ]]; then
    echo "qa-teammate: skipped the runner tests (no Python 3.11 or newer)"
    exit 0
  fi
  cd "$ROOT"
  exec env PYTHONDONTWRITEBYTECODE=1 "$python" -m unittest discover -s scripts -p 'test_qa_teammate.py'
fi

[[ -n "$python" ]] || { echo "qa-teammate: needs Python 3.11 or newer (brew install python)" >&2; exit 2; }
PYTHONDONTWRITEBYTECODE=1 exec "$python" "$ROOT/scripts/qa_teammate.py" "$@"
