#!/bin/bash
# Release Mac only. Keep the certificate and key together, outside the checkout.
# --init is a one-time operation. Builds cannot create or rotate this identity.
# --check verifies the private file against the checked-in public fingerprint.
# Otherwise this is the SIGN command for the app or its disk image.
set -euo pipefail
umask 077
root="$(cd "$(dirname "$0")/.." && pwd -P)"
dir="$HOME/Library/Application Support/Wingsuit Release"
key="$dir/interim.pem"
pin="$root/shell/Resources/InterimSigner.sha1"
ssl=/usr/bin/openssl
die() { echo "sign-interim: $*" >&2; exit 1; }
case "${1:-}" in
  --init|--check) [[ $# == 1 ]] || die "expected --init or --check" ;;
  *) [[ $# == 2 && $2 == dev.wingsuit.app.dmg && -f "$1" && $1 == *.dmg ||
        $# == 3 && $2 == dev.wingsuit.app && -d "$1" && $1 == *.app ]] ||
       die "expected a Wingsuit app or disk image" ;;
esac
if [[ $1 == --init ]]; then
  [[ ! -e "$pin" && ! -L "$pin" && ! -e "$key" && ! -L "$key" ]] ||
    die "refusing to replace the interim certificate or key"
  mkdir -p "$dir"
fi
[[ -d "$dir" && ! -L "$dir" && -O "$dir" && "$(cd "$dir" && pwd -P)/" != "$root/"* ]] ||
  die "expected $key outside the checkout"

work="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-interim.XXXXXX")"
work="$(cd "$work" && pwd -P)"
kc="$work/wingsuit-interim.keychain-db"
cleanup() {
  if [[ -f "$kc" ]]; then /usr/bin/security delete-keychain "$kc"; fi
  rm -rf "$work"
}
trap cleanup EXIT
fingerprint() {
  "$ssl" x509 -in "$1" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g' | tr a-f A-F
}
if [[ $1 == --init ]]; then
  cat >"$work/openssl.cnf" <<'EOF'
[req]
distinguished_name = dn
x509_extensions = codesign
prompt = no
[dn]
CN = Wingsuit Interim
[codesign]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
  "$ssl" req -x509 -newkey rsa:3072 -nodes -sha256 -days 365 -config "$work/openssl.cnf" \
    -keyout "$work/key.pem" -out "$work/cert.pem" 2>"$work/openssl.log" ||
    die "could not create the interim certificate"
  sha="$(fingerprint "$work/cert.pem")"
  [[ $sha =~ ^[A-F0-9]{40}$ ]] || die "missing certificate fingerprint"
  set -o noclobber
  cat "$work/cert.pem" "$work/key.pem" >"$key"
  (umask 022; printf '%s\n' "$sha" >"$pin")
  echo "Keep $key private and backed up. Only the public fingerprint belongs in Git."
  exit 0
fi
[[ -f "$key" && ! -L "$key" && -O "$key" && "$(stat -f %Lp "$key")" =~ ^[46]00$ ]] ||
  die "expected $key owned by you with mode 600 or 400"
[[ -f "$pin" && ! -L "$pin" ]] || die "missing interim publisher fingerprint"
sha="$(fingerprint "$key")"
[[ $sha =~ ^[A-F0-9]{40}$ ]] && printf '%s\n' "$sha" | cmp -s - "$pin" ||
  die "certificate does not match InterimSigner.sha1"
"$ssl" x509 -in "$key" -checkend 0 -noout >/dev/null || die "interim certificate expired"
password="$("$ssl" rand -hex 32)"
"$ssl" pkcs12 -export -name 'Wingsuit Interim' -in "$key" -inkey "$key" -passin pass: \
  -passout "pass:$password" -out "$work/identity.p12"
if [[ $1 == --check ]]; then exit 0; fi

# Only the temporary keychain is ever unlocked. Remove it on success or failure.
source "$root/shell/scripts/_signing-common.sh"
ws_guard /usr/bin/security create-keychain -p "$password" "$kc"
ws_guard /usr/bin/security unlock-keychain -p "$password" "$kc"
ws_guard /usr/bin/security import "$work/identity.p12" -k "$kc" -f pkcs12 -P "$password" \
  -x -T /usr/bin/codesign >/dev/null
ws_guard /usr/bin/security set-key-partition-list -S apple-tool:,apple:,codesign: -s \
  -k "$password" "$kc" >/dev/null
# codesign also needs the temporary keychain on the search list. Deleting
# that keychain on exit removes its entry without disturbing other entries.
WS_KEYCHAIN="$kc"
WS_SECURITY=/usr/bin/security
ws_on_search_list || ws_add_to_search_list
ws_on_search_list || die "temporary signing keychain unavailable"
umask 022
WINGSUIT_INTERIM_KEYCHAIN="$kc" WINGSUIT_INTERIM_SHA1="$sha" "$root/shell/scripts/sign.sh" "$@"
/usr/bin/codesign --verify --strict --deep \
  -R="identifier \"$2\" and certificate leaf[subject.CN] = \"Wingsuit Interim\" and certificate leaf = H\"$sha\"" "$1"
