#!/bin/bash
# Make a drag-to-install disk image from the same signed app as the updater ZIP.
set -euo pipefail
if [[ $# -lt 2 || $# -gt 3 || $2 != *.dmg ||
      ( -n ${3:-} && $3 != --notarize && $3 != --interim && $3 != --unsigned && $3 != --verify ) ]]; then
  echo 'Usage: scripts/package-dmg.sh Wingsuit.app output.dmg [--unsigned | --interim | --notarize | --verify]' >&2
  exit 2
fi
app="$1"
here="$(cd "$(dirname "$0")" && pwd -P)"
[[ -x "$app/Contents/MacOS/Wingsuit" ]] || { echo "Missing Wingsuit executable in $app" >&2; exit 1; }
out="$(cd "$(dirname "$2")" && pwd -P)"
name="$(basename "$2")"
stage="$(mktemp -d "$out/stage-dmg.XXXXXX")"
mount="$stage/volume"
mounted=0
cleanup() {
  if [[ $mounted == 1 ]]; then hdiutil detach -quiet "$mount" || return 1; fi
  rm -rf "$stage"
}
trap cleanup EXIT

# Repeat this comparison against the authenticated updater ZIP immediately before release.
verify_image() {
  hdiutil attach -quiet -verify -readonly -nobrowse -noautoopen -mountpoint "$mount" "$2"
  mounted=1
  [[ "$(readlink "$mount/Applications")" == /Applications ]]
  codesign --verify --strict --deep "$mount/Wingsuit.app"
  diff -rq --no-dereference "$1" "$mount/Wingsuit.app"
  hdiutil detach -quiet "$mount"
  mounted=0
}
if [[ ${3:-} == --verify ]]; then
  verify_image "$app" "$out/$name"
  exit 0
fi

mkdir "$stage/install"
ditto "$app" "$stage/install/Wingsuit.app"
ln -s /Applications "$stage/install/Applications"
cd "$stage"
# LZMA compresses the bundled MLX shaders particularly well. Supported since macOS 10.15.
hdiutil create -quiet -fs HFS+ -format ULMO -volname 'Drag Wingsuit to Applications' \
  -srcfolder install "$name"

if [[ ${3:-} == --notarize ]]; then
  codesign --sign "$WINGSUIT_DEVELOPER_ID" --timestamp --identifier dev.wingsuit.app.dmg "$name"
  xcrun notarytool submit "$name" --keychain-profile "$WINGSUIT_NOTARY_PROFILE" \
    --wait --output-format plist > result.plist
  plutil -p result.plist
  [[ "$(plutil -extract status raw result.plist)" == Accepted ]] ||
    { echo 'Apple did not accept the disk image. Check the submission ID above.' >&2; exit 1; }
  xcrun stapler staple "$name"
  xcrun stapler validate "$name"
  codesign --verify --strict "$name"
  spctl --assess --type open --context context:primary-signature --verbose "$name"
elif [[ ${3:-} == --interim ]]; then
  "$here/sign-interim.sh" "$name" dev.wingsuit.app.dmg
fi

verify_image install/Wingsuit.app "$name"

shasum -a 256 "$name" > "$name.sha256"
mv "$name" "$name.sha256" "$out/"
