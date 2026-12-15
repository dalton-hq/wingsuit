#!/usr/bin/env bash
# Build voxtral.c and download the Voxtral Realtime model, for `models.stt = "voxtral"`.
#
#   scripts/fetch-voxtral.sh
#
# Destination: $WINGSUIT_MODELS_DIR/voxtral, default ~/Library/Caches/Wingsuit/models/voxtral:
#   voxtral/voxtral   the binary (voxtral.c built with `make mps`, Apple Silicon Metal)
#   voxtral/model/    consolidated.safetensors (~8.9 GB), params.json, tekken.json
#
# Licenses (checked for Task 44): voxtral.c is MIT; the Voxtral Mini 4B Realtime 2602 weights
# are Apache-2.0. The source is pinned to a commit. Files already present are left alone, and
# partial downloads never take a final name. Needs git, make, a C compiler (the Command Line
# Tools) and about 9 GB of disk. Meant for Macs with 32 GB of RAM or more.
set -euo pipefail

DEST="${WINGSUIT_MODELS_DIR:-$HOME/Library/Caches/Wingsuit/models}/voxtral"

REPO="https://github.com/antirez/voxtral.c"
COMMIT="134d366c24d20c64b614a3dcc8bda2a6922d077d"
MODEL_ID="mistralai/Voxtral-Mini-4B-Realtime-2602"
MODEL_URL="https://huggingface.co/${MODEL_ID}/resolve/main"
MODEL_FILES=(params.json tekken.json consolidated.safetensors)

for arg in "$@"; do
  case "$arg" in
    -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

mkdir -p "$DEST/model"

# Partial downloads and the build tree are removed on any exit (macOS bash 3.2 and set -u).
TMP_PATHS=()
cleanup() { if [[ ${#TMP_PATHS[@]} -gt 0 ]]; then rm -rf "${TMP_PATHS[@]}"; fi; }
trap cleanup EXIT

# The binary.
if [[ -x "$DEST/voxtral" ]]; then
  echo "ok       voxtral (already built)"
else
  src="$(mktemp -d "${TMPDIR:-/tmp}/voxtral-src.XXXXXX")"
  TMP_PATHS+=("$src")
  echo "build    voxtral.c @ ${COMMIT:0:12}"
  git -C "$src" init --quiet
  git -C "$src" remote add origin "$REPO"
  git -C "$src" fetch --quiet --depth 1 origin "$COMMIT"
  git -C "$src" checkout --quiet FETCH_HEAD
  make -C "$src" mps
  install -m 0755 "$src/voxtral" "$DEST/voxtral.tmp"
  mv "$DEST/voxtral.tmp" "$DEST/voxtral"
  echo "ok       voxtral"
fi

# The model.
for file in "${MODEL_FILES[@]}"; do
  path="$DEST/model/$file"
  if [[ -s "$path" ]]; then
    echo "ok       model/$file (already present)"
    continue
  fi
  tmp="$(mktemp "$DEST/model/.${file}.XXXXXX")"
  TMP_PATHS+=("$tmp")
  echo "download model/$file"
  curl --fail --location --show-error --retry 3 --progress-bar --output "$tmp" "$MODEL_URL/$file"
  mv "$tmp" "$path"
done

echo
echo "Voxtral is in $DEST. Choose it for Speech to text in Settings (Models),"
echo "or set models.stt = \"voxtral\" in ~/Library/Application Support/Wingsuit/config.toml."
