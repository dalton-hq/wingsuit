#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
dest=/Applications/Wingsuit.app
id=dev.wingsuit.app
if pgrep -x Wingsuit >/dev/null; then
  echo "Quit Wingsuit before rebuilding it." >&2
  exit 1
fi
if [[ -e "$dest" ]]; then
  [[ "$(plutil -extract CFBundleIdentifier raw "$dest/Contents/Info.plist")" == "$id" ]] || exit 1
fi
export PATH="$HOME/.cargo/bin:$PATH"
unset WINGSUIT_AD_HOC WINGSUIT_DEVELOPER_ID WINGSUIT_INTERIM_KEYCHAIN WINGSUIT_INTERIM_SHA1
shell/scripts/make-dev-identity.sh
export WINGSUIT_PACKAGED=1
stage="$(mktemp -d /Applications/.wingsuit.XXXXXX)"
trap 'if [[ ! -e "$stage/previous.app" ]]; then rm -rf "$stage"; fi' EXIT
contents="$stage/Contents"
res="$contents/Resources"
mkdir -p "$res/models" "$res/scripts"
cp models/{kev.sh,compose.yaml} "$res/models/"
cp scripts/{fetch-models,fetch-voxtral}.sh "$res/scripts/"
scripts/stage-speech-runtime.sh "$contents"
scripts/stage-cua-driver.sh "$contents"
scripts/stage-ollama.sh "$contents"
cargo build --locked --release -p wingsuit --bin wingsuit
app="$stage/Wingsuit.app"
make -C shell app BUILD=build/local APP="$app" ORT_DYLIB='' EXTRA_CONTENTS="$contents"
codesign -dr - "$app" 2>&1 | grep -F "identifier \"$id\" and certificate leaf" >/dev/null || {
  echo 'Missing stable development signature. Keeping the previous app.' >&2
  exit 1
}
if pgrep -x Wingsuit >/dev/null; then echo "Quit Wingsuit before replacing it." >&2; exit 1; fi
if [[ -e "$dest" ]]; then mv "$dest" "$stage/previous.app"; fi
if ! mv "$app" "$dest"; then
  if [[ -e "$stage/previous.app" ]]; then mv "$stage/previous.app" "$dest"; fi
  exit 1
fi
rm -rf "$stage/previous.app"
open "$dest"
