#!/usr/bin/env bash
# Create, once, the self-signed "Wingsuit Dev" code-signing identity that every
# build is signed with, in a keychain of its own, so `codesign` never asks for a
# password.
#
#   shell/scripts/make-dev-identity.sh          create or repair; safe to rerun
#   shell/scripts/make-dev-identity.sh --check  report only; exit 1 if anything is missing
#   shell/scripts/make-dev-identity.sh --reset  delete the dedicated keychain and start over
#                                               (macOS then forgets Wingsuit's grants, once)
#
# Why a dedicated keychain. A key in the login keychain is guarded by your login
# password, and codesign has to ask for it on every build unless the key's
# access list was set up for codesign. Changing that access list on an existing
# login item itself needs your password. A fresh keychain that we create gets
# the right access list from the start: the key is imported with
# `-T /usr/bin/codesign`, and `set-key-partition-list` lets Apple-signed tools,
# codesign included, use it without asking.
#
# Why the password sits in a file. This keychain holds nothing but a throwaway,
# self-signed dev signing key that no one else trusts. Storing its random
# password at ~/Library/Application Support/Wingsuit/dev-keychain.pass (mode
# 0600) lets the build unlock it after a reboot without asking you. Never put
# anything else in this keychain.
#
# Why no trust settings. `security add-trusted-cert` would prompt, and nothing
# needs trust: macOS keys privacy grants on the designated requirement,
# `identifier + certificate leaf hash`, which this identity keeps stable.
#
# This script never reads, changes or deletes anything in the login keychain.
# It only appends the dedicated keychain to your keychain search list, keeping
# the entries that are already there.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=_signing-common.sh
source "$here/_signing-common.sh"

OPENSSL=/usr/bin/openssl   # LibreSSL ships with macOS; its .p12 files import cleanly
SECURITY="$WS_SECURITY"

mode=create
case "${1:-}" in
  "") ;;
  --check) mode=check ;;
  --reset) mode=reset ;;
  -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
  *) echo "unknown argument: $1" >&2; exit 2 ;;
esac

die() { echo "error: $*" >&2; exit 1; }
say() { printf '%-8s %s\n' "$1" "$2"; }

# guarded SECURITY-SUBCOMMAND ARGS...: run security under the watchdog; stop on a hang.
guarded() {
  local rc=0
  ws_guard "$SECURITY" "$@" || rc=$?
  if [[ $rc -eq 142 ]]; then ws_hang_message "security $1"; exit 3; fi
  return $rc
}

ws_is_dedicated_keychain "$WS_KEYCHAIN" \
  || die "refusing to use $WS_KEYCHAIN: the dedicated keychain must be named wingsuit-dev.keychain-db"

unlock_or_die() {
  local rc=0
  ws_unlock || rc=$?
  if [[ $rc -eq 142 ]]; then ws_hang_message "security unlock-keychain"; exit 3; fi
  [[ $rc -eq 0 ]] || die "cannot unlock $WS_KEYCHAIN with the password in $WS_PASS_FILE.
       Run '$0 --reset' to recreate it (macOS will ask for Wingsuit's permissions once more)."
}

# load_sha1: set $sha to the identity's SHA-1, or empty if there is none.
# Runs in this shell (not in $(...)) so a hang or an error stops the script
# instead of looking like "no identity" and minting a second one.
load_sha1() {
  local rc=0
  sha="$(ws_identity_sha1)" || rc=$?
  if [[ $rc -eq 142 ]]; then ws_hang_message "security find-identity"; exit 3; fi
  [[ $rc -eq 0 ]] || die "security find-identity failed ($rc) on $WS_KEYCHAIN"
}

# --- --check: report, change nothing ------------------------------------------
if [[ $mode == check ]]; then
  [[ -f "$WS_KEYCHAIN" ]] || { say missing "dev keychain $WS_KEYCHAIN"; exit 1; }
  [[ -r "$WS_PASS_FILE" ]] || { say missing "keychain password file $WS_PASS_FILE"; exit 1; }
  unlock_or_die
  load_sha1
  [[ -n "$sha" ]] || { say missing "\"$WS_IDENTITY_NAME\" identity in $WS_KEYCHAIN"; exit 1; }
  ws_on_search_list || { say missing "$WS_KEYCHAIN on the keychain search list"; exit 1; }
  say ok "\"$WS_IDENTITY_NAME\" in $WS_KEYCHAIN"
  echo "identity SHA-1: $sha"
  exit 0
fi

# --- --reset: remove only the dedicated keychain and its password file -------
if [[ $mode == reset ]]; then
  if [[ -f "$WS_KEYCHAIN" ]]; then
    guarded delete-keychain "$WS_KEYCHAIN"
    say removed "$WS_KEYCHAIN"
  fi
  rm -f "$WS_PASS_FILE"
fi

# --- 1. the keychain and its password -----------------------------------------
if [[ -f "$WS_KEYCHAIN" ]]; then
  [[ -r "$WS_PASS_FILE" ]] || die "$WS_KEYCHAIN exists but its password file $WS_PASS_FILE is gone.
       Run '$0 --reset' to recreate it (macOS will ask for Wingsuit's permissions once more)."
  say ok "dev keychain already exists: $WS_KEYCHAIN"
else
  mkdir -p "$(dirname "$WS_PASS_FILE")" "$(dirname "$WS_KEYCHAIN")"
  ( umask 077; "$OPENSSL" rand -hex 32 >"$WS_PASS_FILE.tmp" )
  chmod 600 "$WS_PASS_FILE.tmp"
  mv -f "$WS_PASS_FILE.tmp" "$WS_PASS_FILE"
  guarded create-keychain -p "$(cat "$WS_PASS_FILE")" "$WS_KEYCHAIN"
  [[ -f "$WS_KEYCHAIN" ]] || die "security create-keychain did not create $WS_KEYCHAIN"
  say created "dev keychain $WS_KEYCHAIN (password in $WS_PASS_FILE, mode 0600)"
fi
unlock_or_die

# --- 2. never auto-lock (no -l, -u or -t means no timeout, no lock on sleep) ---
guarded set-keychain-settings "$WS_KEYCHAIN"
say ok "auto-lock is off for the dev keychain"

# --- 3-5. the identity: self-signed cert, .p12 import for codesign, partition list
load_sha1
if [[ -n "$sha" ]]; then
  say ok "\"$WS_IDENTITY_NAME\" identity already present"
else
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-identity.XXXXXX")"
  chmod 700 "$tmp"
  trap 'rm -rf "$tmp"' EXIT
  cat >"$tmp/openssl.cnf" <<EOF
[ req ]
distinguished_name = dn
x509_extensions = codesign
prompt = no
[ dn ]
CN = $WS_IDENTITY_NAME
[ codesign ]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
  "$OPENSSL" req -x509 -newkey rsa:2048 -nodes -sha256 -days 3650 \
    -config "$tmp/openssl.cnf" -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>"$tmp/openssl.log" \
    || { cat "$tmp/openssl.log" >&2; die "openssl could not create the certificate"; }
  p12pass="$("$OPENSSL" rand -hex 16)"
  "$OPENSSL" pkcs12 -export -name "$WS_IDENTITY_NAME" -inkey "$tmp/key.pem" -in "$tmp/cert.pem" \
    -passout "pass:$p12pass" -out "$tmp/identity.p12" 2>"$tmp/openssl.log" \
    || { cat "$tmp/openssl.log" >&2; die "openssl could not export the .p12"; }
  want="$("$OPENSSL" x509 -noout -fingerprint -sha1 -in "$tmp/cert.pem" | sed 's/.*=//; s/://g' | tr 'a-f' 'A-F')"
  # -T: codesign may use the key without asking. -x: the key can never be exported.
  guarded import "$tmp/identity.p12" -k "$WS_KEYCHAIN" -f pkcs12 -P "$p12pass" -x -T /usr/bin/codesign >/dev/null
  rm -rf "$tmp"
  load_sha1
  [[ "$sha" == "$want" ]] || die "imported identity not found (expected $want, found '${sha:-none}')"
  say created "\"$WS_IDENTITY_NAME\" identity, RSA 2048, valid 10 years"
fi
# Always (idempotent): let Apple tools and codesign use the key with no prompt.
# Scoped to the dedicated keychain; -s limits it to signing keys.
guarded set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$(cat "$WS_PASS_FILE")" "$WS_KEYCHAIN" >/dev/null
say ok "codesign may use the key without asking"

# --- 6. append to the user search list, keeping what is there ---------------
if ws_on_search_list; then
  say ok "dev keychain already on the keychain search list"
else
  kept="$("$SECURITY" list-keychains -d user | ws_parse_keychain_list | tr '\n' ' ')"
  rc=0
  ws_add_to_search_list || rc=$?
  if [[ $rc -eq 142 ]]; then ws_hang_message "security list-keychains"; exit 3; fi
  [[ $rc -eq 0 ]] || die "your keychain search list reads as empty; not touching it. Add $WS_KEYCHAIN in Keychain Access."
  ws_on_search_list || die "could not add $WS_KEYCHAIN to the keychain search list"
  say added "dev keychain to the keychain search list (kept: ${kept% })"
fi

# --- 8. report -----------------------------------------------------------------
echo "keychain: $WS_KEYCHAIN"
echo "identity SHA-1: $sha"
