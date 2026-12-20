#!/bin/bash
# Maintainers only. Requires brew install openssl@3 on Apple silicon.
#   scripts/sign-update.sh --init        create the release key pair once
#   scripts/sign-update.sh ARCHIVE.zip   write ARCHIVE.zip.sig for GitHub Releases
# WINGSUIT_UPDATE_PRIVATE_KEY overrides the private key file, e.g. in CI.
set -euo pipefail
umask 077
die() { echo "sign-update: $*" >&2; exit 1; }
[[ $# == 1 ]] || die 'expected --init or a release ZIP'
case "$1" in
  -h|--help) sed -n '2,5p' "$0"; exit 0 ;;
  --init) ;;
  *.zip) [[ -f "$1" && -s "$1" ]] || die "missing or empty ZIP: $1" ;;
  *) die 'expected --init or a release ZIP' ;;
esac

openssl=/opt/homebrew/opt/openssl@3/bin/openssl
[[ -x "$openssl" ]] || die 'install OpenSSL 3 with brew install openssl@3'
root="$(cd "$(dirname "$0")/.." && pwd -P)"
pin="$root/shell/Resources/UpdateKey.pub"
key="${WINGSUIT_UPDATE_PRIVATE_KEY:-$HOME/Library/Application Support/Wingsuit Release/update-key.pem}"
dir="$(dirname "$key")"
if [[ "$1" == --init ]]; then
  [[ ! -e "$pin" && ! -L "$pin" ]] || die "refusing to replace $pin"
  [[ ! -e "$key" && ! -L "$key" ]] || die "refusing to replace $key"
  mkdir -p "$dir"
fi
[[ -d "$dir" ]] || die 'missing release key directory'
[[ "$(cd "$dir" && pwd -P)/" != "$root/"* ]] || die 'keep the private key outside the checkout'
if [[ "$1" == --init ]]; then
  set -o noclobber
  "$openssl" genpkey -algorithm Ed25519 > "$key"
fi
[[ -f "$key" && ! -L "$key" && -O "$key" && "$(stat -f %Lp "$key")" =~ ^[46]00$ ]] ||
  die "expected a private key owned by you with mode 600 or 400 at $key"

# The Ed25519 SubjectPublicKeyInfo header is 12 bytes, so its base64 encoding
# ends on a complete group. CryptoKit takes only the remaining 32 raw bytes.
spki="$("$openssl" pkey -in "$key" -passin pass: -pubout -outform DER | "$openssl" base64 -A)"
[[ "$spki" == MCowBQYDK2VwAyEA* && ${#spki} == 60 ]] || die 'expected an Ed25519 private key'
public="${spki#MCowBQYDK2VwAyEA}"
if [[ "$1" == --init ]]; then
  umask 022  # This file ships in every copy of the app.
  printf '%s\n' "$public" > "$pin"
  echo "Commit $pin. Securely back up the private key stored at $key."
  exit 0
fi
[[ -f "$pin" && "$(<"$pin")" == "$public" ]] || die 'private key does not match UpdateKey.pub'

# Ed25519 signs the ZIP itself, with no extra hashing or encoding.
sig="$("$openssl" pkeyutl -sign -rawin -inkey "$key" -passin pass: -in "$1" | "$openssl" base64 -A)"
out="$1.sig"
[[ ! -d "$out" && ! "$out" -ef "$key" ]] || die "invalid signature path: $out"
tmp="$(mktemp "$out.XXXXXX")"
trap 'rm -f "$tmp"' EXIT
printf '%s\n' "$sig" > "$tmp"
chmod 644 "$tmp"
mv -f "$tmp" "$out"
echo "Signed $1. Upload $out alongside it."
