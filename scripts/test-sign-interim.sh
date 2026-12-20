#!/bin/bash
# Test the maintainer's temporary identity with throwaway keys. No login keychain,
# network, app launch, or writes outside the scratch directory.
set -euo pipefail
work="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-interim-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
root="$(cd "$(dirname "$0")/.." && pwd)"
repo="$work/test checkout"
export HOME="$work/home"
unset WINGSUIT_DEVELOPER_ID WINGSUIT_AD_HOC WINGSUIT_INTERIM_KEYCHAIN WINGSUIT_INTERIM_SHA1
mkdir -p "$repo/scripts" "$repo/shell/Resources" "$HOME"
cp "$root/scripts/sign-interim.sh" "$repo/scripts/"
sign="$repo/scripts/sign-interim.sh"
pin="$repo/shell/Resources/InterimSigner.sha1"
key="$HOME/Library/Application Support/Wingsuit Release/interim.pem"
reject() {
  if "$@" > "$work/log" 2>&1; then echo "unexpected success: $*" >&2; exit 1; fi
}
reject "$sign" --check
[[ ! -e "$pin" && ! -e "$key" ]]
"$sign" --init
"$sign" --check
[[ $(stat -f %Lp "$key") == 600 && $(stat -f %Lp "$pin") == 644 ]]
[[ $(wc -c < "$pin") -eq 41 && $(<"$pin") =~ ^[A-F0-9]{40}$ ]]
cp "$pin" "$work/first.pin"
reject "$sign" --init
mv "$key" "$work/saved.pem"
reject "$sign" --init
reject "$sign" --check
mv "$work/saved.pem" "$key"
chmod 644 "$key"
reject "$sign" --check
chmod 600 "$key"
printf '%040d\n' 1 >"$pin"
reject "$sign" --check
rm "$pin"
reject "$sign" --init
cp "$work/first.pin" "$pin"
"$sign" --check
echo "ok   explicit initialization, correct pin, private key protection and no rotation"

# The wrong or missing keychain must never fall through to local or ad-hoc signing.
cp /usr/bin/true "$work/tool"
reject env WINGSUIT_INTERIM_KEYCHAIN="$work/missing.keychain-db" \
  WINGSUIT_INTERIM_SHA1="$(<"$pin")" WINGSUIT_DEV_KEYCHAIN="$work/no-dev" \
  "$root/shell/scripts/sign.sh" "$work/tool" dev.wingsuit.app
cmp "$work/tool" /usr/bin/true
reject env WINGSUIT_INTERIM_SHA1="$(<"$pin")" WINGSUIT_AD_HOC=1 \
  "$root/shell/scripts/sign.sh" "$work/tool" dev.wingsuit.app
cmp "$work/tool" /usr/bin/true
reject env HOME="$work/no-key" "$root/scripts/package-mac.sh" --interim
grep -Fq 'interim.pem' "$work/log"
echo "ok   missing interim credentials stop packaging before any build or download"
