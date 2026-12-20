#!/bin/bash
# Stage the self-contained Apple silicon speech runtime before signing the app.
# Build-time only. Reuse downloads across builds, always checking the pinned digests.
set -euo pipefail
if [[ $# != 1 || "$1" != /* ]]; then
  echo "Usage: scripts/stage-speech-runtime.sh /absolute/path/to/Wingsuit.app/Contents" >&2
  exit 2
fi
root="$(cd "$(dirname "$0")/.." && pwd)"
cache="$root/target/speech-runtime"
lib="$1/Frameworks"
models="$1/Resources/Speech"
notices="$1/Resources/Notices"
mkdir -p "$cache" "$lib" "$models" "$notices"
tmp="$(mktemp -d "$cache/stage.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# fetch <name> <url> <sha256>
fetch() {
  local name="$1" url="$2" sha="$3"
  if [[ -f "$cache/$name" && "$(shasum -a 256 < "$cache/$name" | awk '{print $1}')" == "$sha" ]]; then
    return
  fi
  echo "Downloading $name"
  curl --proto '=https' --proto-redir '=https' --fail --location --retry 3 --silent --show-error \
    --output "$tmp/$name" "$url"
  if [[ "$(shasum -a 256 < "$tmp/$name" | awk '{print $1}')" != "$sha" ]]; then
    echo "SHA-256 mismatch for $name" >&2
    exit 1
  fi
  mv -f "$tmp/$name" "$cache/$name"
}

# Microsoft publishes the archive digest with the v1.32.0 release assets.
ort=onnxruntime-osx-arm64-1.32.0
fetch "$ort.tgz" "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/$ort.tgz" \
  8ddca23f532b9d4fbb279ba9b08dab6c0ac94fdc9aec2eb44a1db7049216c043
tar -xzf "$cache/$ort.tgz" -C "$tmp" \
  "$ort/lib/libonnxruntime.dylib" "$ort/LICENSE" "$ort/ThirdPartyNotices.txt" "$ort/Privacy.md"
runtime="$tmp/$ort/lib/libonnxruntime.dylib"
lipo "$runtime" -verify_arch arm64
# Skip the path and the dylib's own install name. Only macOS may supply dependencies.
otool -L "$runtime" | awk 'NR > 2 && $1 !~ /^\/(usr\/lib|System\/Library)\// {
  print "Unexpected ONNX Runtime dependency: " $1 > "/dev/stderr"; exit 1
}'
install -m 755 "$runtime" "$lib/libonnxruntime.dylib"
# Remove local symbols before Wingsuit signs this library. Keep the public ONNX API.
strip -x "$lib/libonnxruntime.dylib"
install -m 644 "$tmp/$ort/LICENSE" "$notices/ONNX-Runtime-LICENSE.txt"
install -m 644 "$tmp/$ort/ThirdPartyNotices.txt" "$notices/ONNX-Runtime-ThirdPartyNotices.txt"
install -m 644 "$tmp/$ort/Privacy.md" "$notices/ONNX-Runtime-Privacy.md"

# Keep model URLs and digests identical to the source installer. The Smart Turn
# model card refers to Pipecat's BSD-2-Clause project and the Whisper backbone.
WINGSUIT_MODELS_DIR="$cache/models" bash "$root/scripts/fetch-models.sh"
install -m 644 "$cache/models/silero_vad.onnx" "$cache/models/smart-turn-v3.2-cpu.onnx" "$models/"
raw=https://raw.githubusercontent.com
fetch Silero-VAD-LICENSE.txt "$raw/snakers4/silero-vad/63d4a2a7bfce8cd9bb39ed8fa0afcb5236d73e01/LICENSE" \
  2e63e9a38b6e8fc0c7bc37ce174caca1862870856c6daf5697cfb785e925520b
fetch Smart-Turn-LICENSE.txt "$raw/pipecat-ai/smart-turn/4e12f2bbef04e47c348836f57100885f6973a5ae/LICENSE" \
  0d66364067f678c08586ebb60a16a2aed4fa081ec11057df35585759ce0e774f
fetch Whisper-LICENSE.txt "$raw/openai/whisper/86098128c0b4f24f0e2aa2994de830614b474227/LICENSE" \
  b5d65a59060e68c4ff940e1eddfa6f94b2d68fdf58ed7f4dd57721c997e35e9d
install -m 644 "$cache"/{Silero-VAD,Smart-Turn,Whisper}-LICENSE.txt "$notices/"
