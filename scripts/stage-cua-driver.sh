#!/bin/bash
# Build the pinned Cua CLI with native macOS mouse timestamps.
set -euo pipefail

# Only the isolated CI check may run without a bundle destination.
if [[ $# != 1 || ( $1 != --test && ( $1 != /*/Contents || ! -d $1 ) ) ]]; then
  echo 'Usage: scripts/stage-cua-driver.sh /absolute/path/Wingsuit.app/Contents | --test' >&2
  exit 2
fi
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
# cua-driver-rs-v0.76.3, including its locked Rust dependencies.
rev=c41cbc0c629bcf7eafea959a6ed4919b9717eecf
# Verify the source before extracting or patching it.
sha=9de89d9d9948b0eda4a0f16133937beea088141e8dc925ddb5a6cdf12540cd28
cache="$root/target/cua-driver"
mkdir -p "$cache"
# Patch a private copy so separate builds never edit the same sources.
work="$(mktemp -d "$cache/stage.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# A pre-fetched source archive avoids downloading Cua again.
archive="${WINGSUIT_CUA_SOURCE_ARCHIVE:-$cache/$rev.tar.gz}"
# A missing explicit archive must fail without a network request.
if [[ ! -f "$archive" && -z ${WINGSUIT_CUA_SOURCE_ARCHIVE:-} ]]; then
  curl --proto '=https' --proto-redir '=https' -fLsS --retry 3 \
    "https://codeload.github.com/trycua/cua/tar.gz/$rev" -o "$work/source.tar.gz"
  mv "$work/source.tar.gz" "$archive"
fi
# Cached files and explicit overrides must match the pinned release too.
if [[ "$(shasum -a 256 < "$archive" | awk '{print $1}')" != "$sha" ]]; then
  echo "Cua source checksum mismatch: $archive" >&2
  exit 1
fi
# cua-telemetry embeds the image list from outside the two Rust workspaces.
tar -xzf "$archive" -C "$work" "cua-$rev/LICENSE.md" "cua-$rev/libs/cua" \
  "cua-$rev/libs/cua-driver" "cua-$rev/libs/images/sandbox-images.json"
src="$work/cua-$rev/libs/cua-driver/rust"
# Reject mismatched context instead of patching a different event handler.
patch -d "$src" -p1 -F 0 < scripts/cua-event-time.patch
# Source archives have no Git metadata for the driver version report.
export CUA_DRIVER_GIT_SHA="$rev"
export MACOSX_DEPLOYMENT_TARGET=13.0
# Keep compiled dependencies when the temporary source tree is removed.
export CARGO_TARGET_DIR="$cache/target"
# Keep local paths out of the distributed binary.
export RUSTFLAGS="--remap-path-prefix=$cache=/src/cua --remap-path-prefix=$HOME=/build"
# Two dependencies build Swift packages, which leftover Command Line Tools files can break.
swiftc="$(scripts/swift-clt.sh "$work")"
if [[ -n $swiftc ]]; then export SWIFT_EXEC="$swiftc" SWIFT_EXEC_MANIFEST="$swiftc"; fi
# CI checks an in-memory mouse event and builds the CLI without installing it.
if [[ $1 == --test ]]; then
  cargo test --locked --manifest-path "$src/Cargo.toml" -p platform-macos --lib wingsuit_preserves_mouse_event_time
  cargo build --locked --manifest-path "$src/Cargo.toml" -p cua-driver --bin cua-driver
  exit 0
fi
cargo build --release --locked --manifest-path "$src/Cargo.toml" -p cua-driver --bin cua-driver

# Ship the license and dependency notices with the patched driver.
notices="$1/Resources/Notices"
mkdir -p "$1/Helpers" "$notices"
install -m 0755 "$CARGO_TARGET_DIR/release/cua-driver" "$1/Helpers/wingsuit-cua-driver"
install -m 0644 "$work/cua-$rev/LICENSE.md" "$notices/Cua Driver LICENSE.txt"
install -m 0644 "$src/THIRD_PARTY_NOTICES.md" "$notices/Cua Driver THIRD_PARTY_NOTICES.md"
