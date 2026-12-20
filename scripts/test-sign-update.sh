#!/bin/bash
# Exercise the release signer with a disposable checkout, home and keys.
set -euo pipefail
umask 077
work="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-update.XXXXXX")"
trap 'rm -rf "$work"' EXIT
export HOME="$work/home"
unset WINGSUIT_UPDATE_PRIVATE_KEY
repo="$work/test checkout"
mkdir -p "$repo/scripts" "$repo/shell/Resources" "$HOME"
cp "$(dirname "$0")/sign-update.sh" "$repo/scripts/"
cd "$work"
sign="$repo/scripts/sign-update.sh"
key="$HOME/Library/Application Support/Wingsuit Release/update-key.pem"
pin="$repo/shell/Resources/UpdateKey.pub"
openssl=/opt/homebrew/opt/openssl@3/bin/openssl
archive="Wingsuit test.zip"
echo test > sample
/usr/bin/zip -q "$archive" sample

reject() {
  if "$sign" "$@" > log 2>&1; then
    echo "unexpected success: $*" >&2
    exit 1
  fi
}

reject "$archive"
[[ ! -e "$archive.sig" && ! -e "$pin" && ! -e "$key" ]] || exit 1
WINGSUIT_UPDATE_PRIVATE_KEY="$repo/leak.pem" reject --init
[[ ! -e "$repo/leak.pem" && ! -e "$pin" ]] || exit 1
"$sign" --init
[[ "$(stat -f %Lp "$key")" == 600 && "$(stat -f %Lp "$pin")" == 644 ]] || exit 1
[[ "$(wc -c < "$pin")" -eq 45 ]] || exit 1
cp "$key" original.pem
cp "$pin" original.pub
reject --init
WINGSUIT_UPDATE_PRIVATE_KEY="$work/new.pem" reject --init
[[ ! -e new.pem ]] || exit 1
mv "$pin" saved.pub
reject --init
cmp "$key" original.pem
mv saved.pub "$pin"
cmp "$pin" original.pub
echo 'ok   creates a private key outside the repo once and never replaces either key'

"$openssl" genpkey -algorithm Ed25519 -out other.pem
WINGSUIT_UPDATE_PRIVATE_KEY="$work/other.pem" reject "$archive"
chmod 644 original.pem
WINGSUIT_UPDATE_PRIVATE_KEY="$work/original.pem" reject "$archive"
[[ ! -e "$archive.sig" ]] || exit 1
echo 'ok   rejects mismatched or shared signing keys'

chmod 600 original.pem
WINGSUIT_UPDATE_PRIVATE_KEY="$work/original.pem" "$sign" "$archive"
[[ "$(wc -c < "$archive.sig")" -eq 89 ]] || exit 1
# Reconstruct the Ed25519 SubjectPublicKeyInfo from just the shipped raw key.
{ printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; "$openssl" base64 -d -in "$pin"; } > test.der
"$openssl" base64 -d -in "$archive.sig" -out raw.sig
verify() {
  "$openssl" pkeyutl -verify -rawin -pubin -keyform DER -inkey test.der -in "$archive" -sigfile raw.sig
}
verify
printf . >> "$archive"
if verify > log 2>&1; then echo 'accepted changed archive' >&2; exit 1; fi
echo 'ok   detached signature covers every ZIP byte'
