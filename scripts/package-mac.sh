#!/bin/bash
# Assemble the drag-to-install disk image and both updater ZIPs without touching an installed app.
# --unsigned skips the separate updater signatures for local packaging tests.
# --notarize requires a Developer ID Application identity and a Keychain profile.
# --interim uses one pinned publisher identity while Apple enrollment is pending.
set -euo pipefail
if [[ $# != 1 || ( $1 != --notarize && $1 != --unsigned && $1 != --interim ) ]]; then
  echo 'Usage: scripts/package-mac.sh --notarize | --interim | --unsigned' >&2
  exit 2
fi
cd "$(dirname "$0")/.."
root="$PWD"
[[ "$(uname -sm)" == "Darwin arm64" ]] || { echo 'Build on an Apple silicon Mac.' >&2; exit 1; }
unset WINGSUIT_REPO WINGSUIT_INTERIM_KEYCHAIN WINGSUIT_INTERIM_SHA1
version="$(plutil -extract CFBundleShortVersionString raw shell/Resources/Info.plist)"
out="$PWD/build/download"
sign="$root/shell/scripts/sign.sh"
if [[ ${1:-} == --notarize ]]; then
  : "${WINGSUIT_DEVELOPER_ID:?Set the full Developer ID Application certificate name}"
  : "${WINGSUIT_NOTARY_PROFILE:?Set the notarytool Keychain profile name}"
  security find-identity -v -p codesigning | grep -F "\"$WINGSUIT_DEVELOPER_ID\"" >/dev/null ||
    { echo 'Missing Developer ID signing identity and private key.' >&2; exit 1; }
  xcrun notarytool history --keychain-profile "$WINGSUIT_NOTARY_PROFILE" >/dev/null
  export WINGSUIT_AD_HOC=0
elif [[ $1 == --interim ]]; then
  if [[ -n ${WINGSUIT_PREVIOUS_INTERIM_ZIP:-} ]]; then
    [[ $WINGSUIT_PREVIOUS_INTERIM_ZIP == /* && -f $WINGSUIT_PREVIOUS_INTERIM_ZIP ]] ||
      { echo 'Provide an absolute path to the previous interim full ZIP.' >&2; exit 1; }
  fi
  unset WINGSUIT_DEVELOPER_ID
  export WINGSUIT_AD_HOC=0
  sign="$root/scripts/sign-interim.sh"
  "$sign" --check
  out="$out/interim"
  echo "Interim publisher signature. Apple has not notarized this build." >&2
else
  unset WINGSUIT_DEVELOPER_ID
  export WINGSUIT_AD_HOC=1
  echo "Local test build only. Its ad-hoc signature changes across builds and can reset permissions." >&2
  out="$out/local"
fi
# Keep each release together. The DMG name stays stable across releases, while
# installed copies of Wingsuit look for a versioned ZIP and detached signature.
out="$out/v$version"
mkdir -p "$out"
stage="$(mktemp -d "$out/stage.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
name="Wingsuit-$version-macOS-arm64"
pkg="$stage/Wingsuit"
contents="$stage/Contents"
res="$contents/Resources"
mkdir -p "$pkg" "$res/scripts" "$res/models" "$res/Notices"
if [[ $1 == --interim ]]; then cp shell/Resources/InterimSigner.sha1 "$res/"; fi
cp scripts/{fetch-models,fetch-voxtral}.sh "$res/scripts/"
cp models/{kev.sh,compose.yaml} "$res/models/"
# Only the small, verified routing models and runtime go into the app. Kev and
# its Python environment remain optional, installed independently by models up.
speech="$res/models/speech"
mkdir -p "$speech/weights"
cp models/speech/{KEV-LICENSE,NOTICE.md} "$speech/"
cp models/speech/{assets,audience,entry,guard,linguistic,linkage,listener,network,phrasing,policy,speech_server,turns}.py "$speech/"
python3 -B - "$speech/weights" <<'PY'
import sys
from pathlib import Path
sys.path.insert(0, "models/speech")
import assets

for name in assets.FILES:
    (Path(sys.argv[1]) / name).write_bytes(assets.verified(name))
PY
scripts/stage-speech-runtime.sh "$contents"
scripts/stage-cua-driver.sh "$contents"
scripts/stage-ollama.sh "$contents"
cp LICENSE THIRD_PARTY.md "$res/Notices/"
python3 scripts/release-notices.py > "$res/Notices/Third-party notices.txt"
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$res/Notices/Rust standard library.html"

export CARGO_TARGET_DIR="$PWD/target/mac-download"
export RUSTFLAGS="--remap-path-prefix=$PWD=/src/wingsuit --remap-path-prefix=$HOME=/build -C strip=symbols"
export WINGSUIT_PACKAGED=1
make -C shell speech-embed BUILD=build/download
install -m 755 shell/build/download/speech-embed "$contents/Helpers/speech-embed"
# Optimize the downloadable core for size. Keep the workspace's thin LTO and panic handling.
CARGO_PROFILE_RELEASE_OPT_LEVEL=z CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
  cargo build --locked --release -p wingsuit --bin wingsuit
ents="$stage/Wingsuit.entitlements"
cp shell/Resources/Wingsuit.entitlements "$ents"
if [[ ${1:-} == --notarize ]]; then
  # The private libraries now have our Team ID. Keep library validation enabled.
  plutil -remove com\\.apple\\.security\\.cs\\.disable-library-validation "$ents"
fi
make -C shell app BUILD=build/download CORE="$CARGO_TARGET_DIR/release/wingsuit" SIGN="$sign" \
  ENTITLEMENTS="$ents" ORT_DYLIB='' EXTRA_CONTENTS="$contents"
app="$pkg/Wingsuit.app"
ditto shell/build/download/Wingsuit.app "$app"
mkdir -p "$pkg/Examples"
cp docs/demo/*.{rtf,html,md} "$pkg/Examples/"
cp docs/download.txt "$pkg/Start here.txt"
if [[ ${1:-} == --notarize ]]; then
  ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/notary.zip"
  xcrun notarytool submit "$stage/notary.zip" --keychain-profile "$WINGSUIT_NOTARY_PROFILE" \
    --wait --output-format plist > "$stage/result.plist"
  plutil -p "$stage/result.plist"
  [[ "$(plutil -extract status raw "$stage/result.plist")" == Accepted ]] ||
    { echo "Apple did not accept this build. Check the submission ID above." >&2; exit 1; }
  xcrun stapler staple "$app"
  xcrun stapler validate "$app"
  spctl --assess --type execute --verbose "$app"
  cat >> "$pkg/Start here.txt" <<'EOF'

This build is signed with Developer ID and notarized by Apple.
EOF
elif [[ $1 == --interim ]]; then
  cat >> "$pkg/Start here.txt" <<'EOF'

Wingsuit signed this interim build with its own certificate. Apple has
not notarized it. macOS may block it. Check the source of the download
and review https://support.apple.com/en-us/102445 before opening it.

You may need to grant permissions when you first switch to this build
and again when switching to a Developer ID release. Between interim
versions, use Check for Updates… to keep the same signing identity.
EOF
else
  cat >> "$pkg/Start here.txt" <<'EOF'

This build is ad-hoc signed and has not been notarized by Apple. macOS
may block it. Check the source of the download and read Apple’s guidance
at https://support.apple.com/en-us/102445 before deciding whether to open it.
EOF
fi

# Preserve relative library links and, if present, the stapled ticket.
ditto -c -k --sequesterRsrc --keepParent --zlibCompressionLevel 9 "$pkg" "$stage/$name.zip"
if [[ $(stat -f %z "$stage/$name.zip") -gt $((512 * 1024 * 1024)) ]]; then
  echo 'The ZIP exceeds the 512 MiB limit in installed updaters.' >&2
  exit 1
fi
check="$stage/Extracted download"
ditto -x -k "$stage/$name.zip" "$check"
cd "$check/Wingsuit"
codesign --verify --strict --deep Wingsuit.app
if [[ ${1:-} == --notarize ]]; then
  xcrun stapler validate Wingsuit.app
  spctl --assess --type execute --verbose Wingsuit.app
fi
cmp "$root/shell/Resources/UpdateKey.pub" Wingsuit.app/Contents/Resources/UpdateKey.pub
if [[ $1 == --interim ]]; then
  cmp "$root/shell/Resources/InterimSigner.sha1" Wingsuit.app/Contents/Resources/InterimSigner.sha1
fi
for exe in Wingsuit.app/Contents/{MacOS/{Wingsuit,wingsuit-core},Helpers/{ollama,llama-server,cua-driver,speech-embed},Frameworks/*.dylib}; do
  lipo "$exe" -verify_arch arm64
  if LC_ALL=C grep -aFq "$HOME/" "$exe"; then echo "Build path in $exe" >&2; exit 1; fi
  if otool -L "$exe" | grep -Eq '/(opt/homebrew|usr/local|Users)/'; then echo "External dependency in $exe" >&2; exit 1; fi
done
[[ -f Wingsuit.app/Contents/Helpers/mlx_metal_v3/mlx.metallib ]]
mkdir "$check/bin" "$check/home"
ln -s "$PWD/Wingsuit.app/Contents/MacOS/wingsuit-core" "$check/bin/wingsuit"
(
  export PATH=/usr/bin:/bin HOME="$check/home"
  "$check/bin/wingsuit" --version | grep -Fx "wingsuit $version"
  "$check/bin/wingsuit" models install --dry-run | grep -i 'Settings'
)
cd "$stage"
compact="$name-compact.zip"
python3 -B "$root/scripts/package-compact.py" "$name.zip" "$compact" "$@"
if [[ $(stat -f %z "$compact") -ge $(stat -f %z "$name.zip") ]]; then
  echo 'The compact update must be smaller than the full ZIP.' >&2
  exit 1
fi
"$root/scripts/package-dmg.sh" "$app" "$stage/Wingsuit.dmg" "$@"
files=(Wingsuit.dmg Wingsuit.dmg.sha256)
for zip in "$name.zip" "$compact"; do
  shasum -a 256 "$zip" > "$zip.sha256"
  files+=("$zip" "$zip.sha256")
  if [[ ${1:-} != --unsigned ]]; then
    "$root/scripts/sign-update.sh" "$zip"
    files+=("$zip.sig")
  fi
done
stat -f '%N: %z bytes' Wingsuit.dmg "$name.zip" "$compact"
mv "${files[@]}" "$out/"
echo "Verified the installer and both updates in $out"
