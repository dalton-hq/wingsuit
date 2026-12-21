#!/bin/bash
# Run make dev after switching branches or editing code to replace and open your one local Wingsuit app.
set -euo pipefail

# Resolve all build paths from the repository root.
cd "$(dirname "$0")/.."
# Every branch installs here so the same app opens on relaunch.
dest=/Applications/Wingsuit.app
# This bundle ID identifies Wingsuit to macOS.
id=dev.wingsuit.app

# Avoid a long build if the running app would block installation.
if pgrep -x Wingsuit >/dev/null; then
  echo "Quit Wingsuit before rebuilding it." >&2
  exit 1
fi
# Protect any unrelated app that happens to have the same filename.
if [[ -e "$dest" ]]; then
  [[ "$(plutil -extract CFBundleIdentifier raw "$dest/Contents/Info.plist")" == "$id" ]] || exit 1
fi

# Make Cargo available even when the terminal has a minimal search path.
export PATH="$HOME/.cargo/bin:$PATH"
# Ignore release and temporary signing options so builds use the same development certificate.
unset WINGSUIT_AD_HOC WINGSUIT_DEVELOPER_ID WINGSUIT_INTERIM_KEYCHAIN WINGSUIT_INTERIM_SHA1
# Reuse the Wingsuit Dev identity or create it on the first run.
shell/scripts/make-dev-identity.sh
# Tell the core to use the resources shipped inside the app.
export WINGSUIT_PACKAGED=1

# Build beside the installed app so the final move stays on one disk.
stage="$(mktemp -d /Applications/.wingsuit.XXXXXX)"
# Keep the backup for manual recovery if restoring the previous app fails.
trap 'if [[ ! -e "$stage/previous.app" ]]; then rm -rf "$stage"; fi' EXIT

# Collect everything the Mac app needs before signing it.
contents="$stage/Contents"
# Store model installers where the app can find them after it leaves the checkout.
res="$contents/Resources"
mkdir -p "$res/models" "$res/scripts"
# Bundle the download tools so users can choose when to install models.
cp models/{kev.sh,compose.yaml} "$res/models/"
cp scripts/{fetch-models,fetch-voxtral}.sh "$res/scripts/"
# Include the tools for speech, app control and local models.
scripts/stage-speech-runtime.sh "$contents"
scripts/stage-cua-driver.sh "$contents"
scripts/stage-ollama.sh "$contents"

# Build the Rust core with the dependency versions recorded in the repository.
cargo build --locked --release -p wingsuit --bin wingsuit
# Keep the candidate app separate until its signature passes the check.
app="$stage/Wingsuit.app"
# Build the Mac interface and package it with the core and resources.
make -C shell app BUILD=build/local APP="$app" ORT_DYLIB='' EXTRA_CONTENTS="$contents"
# Require the expected app ID and a certificate before replacing the installed copy.
codesign -dr - "$app" 2>&1 | grep -F "identifier \"$id\" and certificate leaf" >/dev/null || {
  echo 'Missing stable development signature. Keeping the previous app.' >&2
  exit 1
}

# Wingsuit may have reopened during the build.
if pgrep -x Wingsuit >/dev/null; then echo "Quit Wingsuit before replacing it." >&2; exit 1; fi
# Save the installed copy until its replacement is in place.
if [[ -e "$dest" ]]; then mv "$dest" "$stage/previous.app"; fi
# A failed move must leave the previous installation usable when possible.
if ! mv "$app" "$dest"; then
  # First installs have no backup to restore.
  if [[ -e "$stage/previous.app" ]]; then mv "$stage/previous.app" "$dest"; fi
  exit 1
fi

# Only discard the backup after the replacement succeeds.
rm -rf "$stage/previous.app"
# Open the installed copy so the temporary folder can be removed.
open "$dest"
