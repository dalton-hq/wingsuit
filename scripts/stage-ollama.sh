#!/bin/bash
# Stage the CLI runtime with its original Developer ID signatures.
# Set WINGSUIT_OLLAMA_ARCHIVE to use a pre-fetched copy instead of the build cache.
set -euo pipefail

if [[ $# != 1 || ${1:-} != /*/Contents || ! -d $1 ]]; then
  echo 'Usage: scripts/stage-ollama.sh /absolute/path/Wingsuit.app/Contents' >&2
  exit 2
fi
contents="$1"
root="$(cd "$(dirname "$0")/.." && pwd)"
version=v0.40.25
url="https://github.com/ollama/ollama/releases/download/$version/ollama-darwin.tgz"
# SHA-256 published with the GitHub release asset.
sha=156f23311c9c6fe4c103f9f8dcbb9333856993d670991ab77205cfe23eadd988
cache="$root/build/dependencies/ollama-$version-darwin.tgz"
work="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-ollama.XXXXXX")"
trap 'rm -rf "$work"' EXIT

if [[ -n ${WINGSUIT_OLLAMA_ARCHIVE:-} || -f $cache ]]; then
  cp "${WINGSUIT_OLLAMA_ARCHIVE:-$cache}" "$work/ollama.tgz"
else
  curl --proto '=https' -fLsS --retry 3 "$url" -o "$work/ollama.tgz"
fi
(
  cd "$work"
  echo "$sha  ollama.tgz" | shasum -a 256 -c -
  # Ollama prefers MLX for Qwen on Apple silicon. Metal 3 covers all macOS
  # 26 releases. The Metal 4 dylibs in this archive target 26.2 and later.
  # The arm64 llama.cpp runner for GGUF statically links its native backends.
  tar -xzf ollama.tgz ollama llama-server mlx_metal_v3 '*_LICENSE' '*_NOTICE'
  grep -Fq 'Copyright (c) Ollama' GO_LICENSE
)
if [[ -z ${WINGSUIT_OLLAMA_ARCHIVE:-} && ! -f $cache ]]; then
  mkdir -p "$(dirname "$cache")"
  mv "$work/ollama.tgz" "$cache"
fi

helpers="$contents/Helpers"
frameworks="$contents/Frameworks"
notices="$contents/Resources/Notices/Ollama"
mkdir -p "$helpers" "$frameworks" "$notices"

# The hardened Ollama executable must be able to load its own team's dylibs.
stage_arm64() {
  lipo "$1" -thin arm64 -output "$2"
  chmod 0755 "$2"
  codesign --verify --strict \
    -R='anchor apple generic and certificate leaf[subject.OU] = "3MU9H2V9Y9" and identifier "ai.ollama.ollama"' "$2"
}
for tool in ollama llama-server; do
  stage_arm64 "$work/$tool" "$helpers/$tool"
done
for lib in libmlx libmlxc libollama_xgrammar; do
  stage_arm64 "$work/mlx_metal_v3/$lib.dylib" "$frameworks/$lib.dylib"
done

# Ollama looks for mlx_metal_v3 beside its executable, and MLX expects its
# shader beside its dylib. Keep only signed Mach-O files in code directories.
install -m 0644 "$work/mlx_metal_v3/mlx.metallib" "$contents/Resources/"
ln -sfn ../Resources/mlx.metallib "$frameworks/mlx.metallib"
ln -sfn ../Frameworks "$helpers/mlx_metal_v3"

# GO_LICENSE includes Ollama's MIT license. The CLI tarball's *_LICENSE glob
# omits two MLX dependencies whose upstream license filenames have extensions.
install -m 0644 "$work"/*_LICENSE "$work"/*_NOTICE "$notices/"
cat > "$notices/README.txt" <<EOF
Ollama $version for Apple silicon, from $url
This bundle contains the arm64 executables and Metal 3 backend. It does not include model weights.
See GO_LICENSE for Ollama and its Go dependencies.

MLX also includes the following components.
Apple Metal-cpp, Copyright © 2024 Apple Inc. Apache License 2.0 (text in DLPACK_LICENSE).
JSON for Modern C++, Copyright (c) 2013-2022 Niels Lohmann. MIT License (text in MLX_C_LICENSE).
EOF
