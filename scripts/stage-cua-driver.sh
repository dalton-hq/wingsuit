#!/bin/bash
# Stage the standalone CLI from Cua's release, before the app is signed.
# WINGSUIT_CUA_ARCHIVE can point to a cached copy of the exact same tarball.
set -euo pipefail

if [[ $# != 1 || ${1:-} != /*/Contents || ! -d $1 ]]; then
  echo 'Usage: scripts/stage-cua-driver.sh /absolute/path/Wingsuit.app/Contents' >&2
  exit 2
fi
contents="$1"
version=0.76.3
name="cua-driver-rs-$version-darwin-arm64"
base="https://github.com/trycua/cua/releases/download/cua-driver-rs-v$version"
# From $base/SHA256SUMS, also published as the GitHub release asset digest.
sha=b4b5601b61bf9320120c1c192c2bc32b453a60c3b9edc9280c9aacef7249211c
work="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-driver.XXXXXX")"
trap 'rm -rf "$work"' EXIT

if [[ -n ${WINGSUIT_CUA_ARCHIVE:-} ]]; then
  cp "$WINGSUIT_CUA_ARCHIVE" "$work/driver.tar.gz"
else
  curl --proto '=https' -fLsS --retry 3 "$base/$name.tar.gz" -o "$work/driver.tar.gz"
fi
(
  cd "$work"
  echo "$sha  driver.tar.gz" | shasum -a 256 -c -
  # No installer, standalone app, SDK, cursor theme or perception extension.
  tar -xzf driver.tar.gz "$name/cua-driver" "$name/LICENSE" "$name/THIRD_PARTY_NOTICES.md"
  # This release's arm64 archive contains a universal executable.
  lipo "$name/cua-driver" -thin arm64 -output cua-driver
  lipo cua-driver -verify_arch arm64
  # Thinning preserves the standalone CLI's Developer ID signature and entitlements.
  codesign --verify --strict \
    -R='anchor apple generic and certificate leaf[subject.OU] = "YCK386LBJ7" and identifier "cua-driver"' \
    cua-driver
)

notices="$contents/Resources/Notices"
mkdir -p "$contents/Helpers" "$notices"
install -m 0755 "$work/cua-driver" "$contents/Helpers/cua-driver"
install -m 0644 "$work/$name/LICENSE" "$notices/Cua Driver LICENSE.txt"
install -m 0644 "$work/$name/THIRD_PARTY_NOTICES.md" "$notices/Cua Driver THIRD_PARTY_NOTICES.md"
