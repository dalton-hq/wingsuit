#!/bin/bash
# The release ZIP puts this command beside install.sh and Wingsuit.app.
set -eu

finish() {
  status=$?
  if [[ $status != 0 ]]; then
    echo "Setup stopped. Check the error above, then double-click Install Wingsuit.command to retry." >&2
  fi
  if [[ -t 0 ]]; then
    read -r -p "Press Return to close this window. " _ || true
  fi
}
trap finish EXIT

unset CDPATH
cd -- "$(dirname "$0")"
if [[ ! -r ./install.sh ]]; then
  echo "Can't find install.sh. Extract the whole Wingsuit ZIP and keep the files together." >&2
  exit 1
fi

cat <<'WELCOME'
Install Wingsuit

You'll need macOS 26 or later on Apple silicon and Homebrew (https://brew.sh).
This installs Wingsuit.app, its command-line tool, ONNX Runtime and cua-driver.
It also sets up Ollama and downloads local models for your Mac.

The first download can exceed 20 GB, depending on your Mac's memory.
Keep this window open until setup finishes. You can run this again to resume.

This release is ad-hoc signed and has not been notarized by Apple.
WELCOME
printf '\nContinue with installation? [y/N] '
read -r answer || answer=""
case "$answer" in
  [yY]|[yY][eE][sS]) /bin/bash ./install.sh --prebuilt --local ;;
  *) echo "Cancelled. Nothing was installed." ;;
esac
