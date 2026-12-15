#!/usr/bin/env bash
# Download the ONNX models used by `wingsuit-ears` and verify their SHA-256.
#
#   scripts/fetch-models.sh            # Silero VAD v6.3 + Smart Turn v3.2 (int8, CPU)
#   scripts/fetch-models.sh --fp32     # also Smart Turn v3.2 fp32 ("gpu") variant, 32 MB
#
# Destination: $WINGSUIT_MODELS_DIR, default ~/Library/Caches/Wingsuit/models.
# Files already present with the right hash are left alone. URLs are pinned to a
# commit (GitHub) and a revision (Hugging Face), so the hashes cannot drift.
# See docs/reference/ears-models.md.
set -euo pipefail

DEST="${WINGSUIT_MODELS_DIR:-$HOME/Library/Caches/Wingsuit/models}"

SILERO_URL="https://raw.githubusercontent.com/snakers4/silero-vad/63d4a2a7bfce8cd9bb39ed8fa0afcb5236d73e01/src/silero_vad/data/silero_vad.onnx"
SILERO_SHA256="f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31"

HF_REV="f766f81d3cfdf7737ac64aad813d91bbfd56bf93"
SMART_TURN_URL="https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/${HF_REV}/smart-turn-v3.2-cpu.onnx"
SMART_TURN_SHA256="2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f"
SMART_TURN_FP32_URL="https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/${HF_REV}/smart-turn-v3.2-gpu.onnx"
SMART_TURN_FP32_SHA256="ab8dc64b88713f90b571c15b714bd1330e6c883cad8763dacf65c9376dc539be"

want_fp32=0
for arg in "$@"; do
  case "$arg" in
    --fp32) want_fp32=1 ;;
    -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

# Partial downloads are removed on any exit (works with macOS bash 3.2 and set -u).
TMP_FILES=()
cleanup() { if [[ ${#TMP_FILES[@]} -gt 0 ]]; then rm -f "${TMP_FILES[@]}"; fi; }
trap cleanup EXIT

sha256_of() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    sha256sum "$1" | awk '{print $1}'
  fi
}

# fetch <file name> <url> <sha256>
fetch() {
  local name="$1" url="$2" want="$3"
  local path="$DEST/$name"
  if [[ -f "$path" ]] && [[ "$(sha256_of "$path")" == "$want" ]]; then
    echo "ok       $name (already present)"
    return 0
  fi
  local tmp
  tmp="$(mktemp "$DEST/.${name}.XXXXXX")"
  TMP_FILES+=("$tmp")
  echo "download $name"
  curl --fail --location --silent --show-error --retry 3 --output "$tmp" "$url"
  local got
  got="$(sha256_of "$tmp")"
  if [[ "$got" != "$want" ]]; then
    echo "error: sha256 mismatch for $name" >&2
    echo "  expected $want" >&2
    echo "  got      $got" >&2
    return 1
  fi
  chmod 644 "$tmp"
  mv -f "$tmp" "$path"
  echo "ok       $name ($got)"
}

mkdir -p "$DEST"
fetch "silero_vad.onnx" "$SILERO_URL" "$SILERO_SHA256"
fetch "smart-turn-v3.2-cpu.onnx" "$SMART_TURN_URL" "$SMART_TURN_SHA256"
if [[ "$want_fp32" == 1 ]]; then
  fetch "smart-turn-v3.2-gpu.onnx" "$SMART_TURN_FP32_URL" "$SMART_TURN_FP32_SHA256"
fi
echo "models in $DEST"
