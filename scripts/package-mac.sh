#!/bin/bash
# Build the Apple silicon download with a fresh ad-hoc signature. Does not install or publish.
# Requires the source-build tools, Python 3.9+ and the pinned rust-docs component.
# Maintainers sign the ZIP for in-app updates. Use --unsigned for a local packaging test.
set -euo pipefail
if [[ $# -gt 1 || ( $# -eq 1 && "$1" != --unsigned ) ]]; then
  echo 'Usage: scripts/package-mac.sh [--unsigned]' >&2
  exit 2
fi
cd "$(dirname "$0")/.."
root="$PWD"
[[ "$(uname -sm)" == "Darwin arm64" ]] || { echo 'Build on an Apple silicon Mac.' >&2; exit 1; }
unset WINGSUIT_REPO
version="$(plutil -extract CFBundleShortVersionString raw shell/Resources/Info.plist)"
out="$PWD/build/download"
mkdir -p "$out"
stage="$(mktemp -d "$out/stage.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
name="Wingsuit-$version-macOS-arm64"
pkg="$stage/Wingsuit"
res="$stage/resources"
mkdir -p "$pkg" "$res/scripts" "$res/models"
cp scripts/{fetch-models,fetch-voxtral,install-local}.sh "$res/scripts/"
cp models/{kev.sh,compose.yaml} "$res/models/"

export CARGO_TARGET_DIR="$PWD/target/mac-download"
export RUSTFLAGS="--remap-path-prefix=$PWD=/src/wingsuit --remap-path-prefix=$HOME=/build -C strip=symbols"
export WINGSUIT_PACKAGED=1
cargo build --locked --release -p wingsuit --bin wingsuit
make -C shell app BUILD=build/download CORE="$CARGO_TARGET_DIR/release/wingsuit" \
  WINGSUIT_AD_HOC=1 ORT_DYLIB='' EXTRA_RESOURCES="$res"
# A Homebrew dylib would reference this build machine's exact dependency versions.
# The installer sets up ONNX Runtime on the destination Mac instead.
ditto shell/build/download/Wingsuit.app "$pkg/Wingsuit.app"
ditto "$res" "$pkg"
cp scripts/install-lib.sh "$pkg/scripts/"
cp install.sh 'scripts/Install Wingsuit.command' "$pkg/"
mkdir -p "$pkg/docs/demo" "$pkg/Notices"
cp docs/{onboarding,permissions}.md "$pkg/docs/"
cp docs/demo/*.{rtf,html,md} "$pkg/docs/demo/"
cp LICENSE THIRD_PARTY.md "$pkg/Notices/"
python3 scripts/release-notices.py > "$pkg/Notices/Third-party notices.txt"
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$pkg/Notices/Rust standard library.html"
cp docs/download.txt "$pkg/Start here.txt"

export COPYFILE_DISABLE=1
(cd "$stage" && /usr/bin/zip -q -X -r "$name.zip" Wingsuit)
# Check the actual ZIP, including paths with spaces, executable bits and nested signatures.
check="$stage/Extracted download"
ditto -x -k "$stage/$name.zip" "$check"
cd "$check/Wingsuit"
[[ -x 'Install Wingsuit.command' && -x install.sh ]]
codesign --verify --strict --deep Wingsuit.app
cmp "$root/shell/Resources/UpdateKey.pub" Wingsuit.app/Contents/Resources/UpdateKey.pub
for exe in Wingsuit.app/Contents/MacOS/{Wingsuit,wingsuit-core}; do
  lipo "$exe" -verify_arch arm64
  if LC_ALL=C grep -aFq "$HOME/" "$exe"; then echo "Build path in $exe" >&2; exit 1; fi
done
# Exercise discovery through the same kind of symlink the installer creates.
mkdir "$check/bin"
ln -s "$PWD/Wingsuit.app/Contents/MacOS/wingsuit-core" "$check/bin/wingsuit"
"$check/bin/wingsuit" --version | grep -Fx "wingsuit $version"
"$check/bin/wingsuit" models install --dry-run > "$stage/model-plan.txt"
grep -q 'dry run' "$stage/model-plan.txt"
./install.sh --prebuilt --local --dry-run > "$stage/setup-plan.txt"
grep -q 'dry run: nothing was changed' "$stage/setup-plan.txt"
cd "$stage"
shasum -a 256 "$name.zip" > "$name.zip.sha256"
if [[ ${1:-} == --unsigned ]]; then
  rm -f "$out/$name.zip.sig"
  echo "Local build only. No update signature." >&2
else
  "$root/scripts/sign-update.sh" "$name.zip"
  mv "$name.zip.sig" "$out/"
fi
mv "$name.zip" "$name.zip.sha256" "$out/"
echo "Verified $out/$name.zip"
