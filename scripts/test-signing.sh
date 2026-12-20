#!/usr/bin/env bash
# Verify that dev signing never prompts and that the designated requirement
# stays the same across rebuilds.
#
#   scripts/test-signing.sh        (or: make test-signing)
#
# NOT part of `make test`: it creates or reuses the dedicated keychain
# ~/Library/Keychains/wingsuit-dev.keychain-db and signs throwaway binaries in
# a temp dir. It never touches the login keychain.
#
# Every `codesign` and `security` call runs under a watchdog
# (WINGSUIT_SIGN_TIMEOUT, 20 s here). If one hangs, a macOS password prompt
# almost certainly appeared: the test stops and says so. It never retries.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MAKE_ID="$ROOT/shell/scripts/make-dev-identity.sh"
SIGN="$ROOT/shell/scripts/sign.sh"
ENTITLEMENTS="$ROOT/shell/Resources/Wingsuit.entitlements"
export WINGSUIT_SIGN_TIMEOUT="${WINGSUIT_SIGN_TIMEOUT:-20}"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-signing.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

pass=0
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { pass=$((pass + 1)); echo "ok   $*"; }

[[ -x "$MAKE_ID" ]] || fail "missing $MAKE_ID"
[[ -x "$SIGN" ]] || fail "missing $SIGN"
[[ -f "$ENTITLEMENTS" ]] || fail "missing $ENTITLEMENTS"

# run_guarded <log> <cmd...>: run, stop on a hang (exit 142 = SIGALRM).
run_guarded() {
  local log="$1"; shift
  local rc=0
  "$@" >"$log" 2>&1 || rc=$?
  cat "$log"
  if [[ $rc -eq 142 ]] || grep -q 'did not finish in' "$log"; then
    fail "a command hung for ${WINGSUIT_SIGN_TIMEOUT}s: a GUI prompt probably appeared. Stopping; not retrying."
  fi
  return $rc
}

build_hello() { # build_hello <out> <greeting>
  printf '#include <stdio.h>\nint main(void){puts("%s");return 0;}\n' "$2" >"$WORK/hello.c"
  cc -o "$1" "$WORK/hello.c"
}

leaf_of() { codesign -d -r- "$1" 2>&1 | sed -n 's/.*certificate leaf = H"\([0-9a-fA-F]*\)".*/\1/p' | tr 'a-f' 'A-F'; }
dr_of() { codesign -d -r- "$1" 2>&1 | grep '^designated =>' || true; }
cdhash_of() { codesign -dvvv "$1" 2>&1 | sed -n 's/^CDHash=//p'; }

LOGIN_KC="$HOME/Library/Keychains/login.keychain-db"
search_list() { security list-keychains -d user | sed -e 's/^[[:space:]]*"//' -e 's/"[[:space:]]*$//'; }
default_before="$(security default-keychain -d user | sed -e 's/^[[:space:]]*"//' -e 's/"[[:space:]]*$//')"

echo "== 1. make-dev-identity.sh (first run creates, or reuses)"
run_guarded "$WORK/id1.log" "$MAKE_ID" || fail "make-dev-identity.sh failed"
sha1="$(sed -n 's/^identity SHA-1: //p' "$WORK/id1.log" | tail -1)"
[[ "$sha1" =~ ^[0-9A-F]{40}$ ]] || fail "no SHA-1 printed (got '$sha1')"
ok "identity SHA-1 $sha1"

echo "== 2. make-dev-identity.sh again (idempotent)"
run_guarded "$WORK/id2.log" "$MAKE_ID" || fail "second run failed"
sha1_again="$(sed -n 's/^identity SHA-1: //p' "$WORK/id2.log" | tail -1)"
[[ "$sha1_again" == "$sha1" ]] || fail "second run changed the identity: $sha1 -> $sha1_again"
grep -q 'already' "$WORK/id2.log" || fail "second run did not report existing state"
ok "second run kept $sha1"

echo "== 3. keychain search list and default keychain"
list="$(search_list)"
grep -qxF "$LOGIN_KC" <<<"$list" || fail "login keychain dropped from the search list:\n$list"
grep -qxF "$HOME/Library/Keychains/wingsuit-dev.keychain-db" <<<"$list" || fail "dev keychain not on the search list"
default_after="$(security default-keychain -d user | sed -e 's/^[[:space:]]*"//' -e 's/"[[:space:]]*$//')"
[[ "$default_after" == "$default_before" ]] || fail "default keychain changed: $default_before -> $default_after"
ok "search list keeps login and adds wingsuit-dev; default keychain unchanged"

echo "== 4. sign build 1"
build_hello "$WORK/hello" "build one"
run_guarded "$WORK/s1.log" "$SIGN" "$WORK/hello" dev.wingsuit.signing-test || fail "sign.sh failed on build 1"
grep -q 'ad-hoc' "$WORK/s1.log" && fail "sign.sh fell back to ad-hoc with the identity present"
dr1="$(dr_of "$WORK/hello")"; leaf1="$(leaf_of "$WORK/hello")"; cd1="$(cdhash_of "$WORK/hello")"
echo "codesign -dr - (build 1):"; codesign -d -r- "$WORK/hello" 2>&1 | sed 's/^/    /'
[[ "$leaf1" == "$sha1" ]] || fail "leaf hash $leaf1 is not the identity $sha1"
[[ "$dr1" == "designated => identifier \"dev.wingsuit.signing-test\" and certificate leaf = H\"$(tr 'A-F' 'a-f' <<<"$sha1")\"" ]] \
  || fail "unexpected designated requirement: $dr1"
grep -q 'flags=0x10000(runtime)' <<<"$(codesign -dvv "$WORK/hello" 2>&1)" || fail "hardened runtime flag missing"
codesign --verify --strict "$WORK/hello" || fail "codesign --verify failed on build 1"
[[ "$("$WORK/hello")" == "build one" ]] || fail "signed binary does not run"
ok "build 1 signed by $leaf1, runtime on, verifies, runs"

echo "== 5. rebuild (different code), sign again"
build_hello "$WORK/hello" "build two"
run_guarded "$WORK/s2.log" "$SIGN" "$WORK/hello" dev.wingsuit.signing-test || fail "sign.sh failed on build 2"
dr2="$(dr_of "$WORK/hello")"; leaf2="$(leaf_of "$WORK/hello")"; cd2="$(cdhash_of "$WORK/hello")"
echo "codesign -dr - (build 2):"; codesign -d -r- "$WORK/hello" 2>&1 | sed 's/^/    /'
[[ "$cd1" != "$cd2" ]] || fail "cdhash did not change; the rebuild was not a real change"
[[ "$leaf2" == "$leaf1" ]] || fail "leaf hash changed across rebuilds: $leaf1 -> $leaf2"
[[ "$dr2" == "$dr1" ]] || fail "designated requirement changed across rebuilds"
[[ "$("$WORK/hello")" == "build two" ]] || fail "rebuilt binary does not run"
ok "cdhash $cd1 -> $cd2, designated requirement identical"

echo "== 6. bundle with a nested helper and the app entitlements"
APP="$WORK/Probe.app"
mkdir -p "$APP/Contents/MacOS"
cat >"$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>dev.wingsuit.signing-probe</string>
  <key>CFBundleExecutable</key><string>Probe</string>
  <key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
PLIST
build_hello "$APP/Contents/MacOS/Probe" "probe"
# The helper stands in for the Rust core: it dlopens a library from
# Contents/Frameworks, as `ort` (load-dynamic) does with libonnxruntime.dylib.
mkdir -p "$APP/Contents/Frameworks"
printf 'int wingsuit_probe(void){return 7;}\n' >"$WORK/lib.c"
cc -dynamiclib -o "$APP/Contents/Frameworks/libprobe.dylib" "$WORK/lib.c"
cat >"$WORK/helper.c" <<'C'
#include <dlfcn.h>
#include <stdio.h>
int main(int argc, char **argv) {
  void *h = dlopen(argv[1], RTLD_NOW);
  if (!h) { printf("dlopen failed: %s\n", dlerror()); return 1; }
  puts("dlopen ok"); return 0;
}
C
cc -o "$APP/Contents/MacOS/helper" "$WORK/helper.c"
run_guarded "$WORK/s3.log" "$SIGN" "$APP" "" "$ENTITLEMENTS" || fail "sign.sh failed on the bundle"
codesign --verify --deep --strict "$APP" || fail "bundle does not verify"
[[ "$(leaf_of "$APP/Contents/MacOS/helper")" == "$sha1" ]] || fail "nested helper not signed with the identity"
[[ "$(leaf_of "$APP/Contents/Frameworks/libprobe.dylib")" == "$sha1" ]] || fail "Frameworks dylib not signed with the identity"
grep -q 'flags=0x10000(runtime)' <<<"$(codesign -dvv "$APP/Contents/MacOS/helper" 2>&1)" || fail "helper lacks the hardened runtime"
# Hardened runtime + a self-signed identity (no Team ID) refuses to map any
# non-Apple library unless the executable has disable-library-validation.
helper_out="$("$APP/Contents/MacOS/helper" "$APP/Contents/Frameworks/libprobe.dylib" 2>&1)" \
  || fail "hardened helper could not load its library: $helper_out"
entitlements="$(codesign -d --entitlements - --xml "$APP" 2>/dev/null)"
grep -q 'com.apple.security.device.audio-input' <<<"$entitlements" \
  || fail "app entitlements missing audio-input"
if grep -q 'com.apple.security.automation.apple-events' <<<"$entitlements"; then
  fail "unused Apple Events permission is still present"
fi
dr_app="$(dr_of "$APP")"
[[ "$dr_app" == *'identifier "dev.wingsuit.signing-probe" and certificate leaf = H"'* ]] || fail "bundle DR: $dr_app"
ok "bundle, nested helper and dylib signed; hardened helper loads its library; deep verify passes"

echo "== 7. dev keychain dropped from the search list: sign.sh puts it back and still signs"
# codesign finds the identity only through the search list, even with --keychain.
others=()
while IFS= read -r line; do
  [[ "$line" == "$HOME/Library/Keychains/wingsuit-dev.keychain-db" ]] || others+=("$line")
done < <(search_list)
security list-keychains -d user -s "${others[@]}"
build_hello "$WORK/relist" "relist"
run_guarded "$WORK/s5.log" "$SIGN" "$WORK/relist" dev.wingsuit.signing-test || fail "sign.sh failed with the keychain off the list"
[[ "$(leaf_of "$WORK/relist")" == "$sha1" ]] || fail "not signed with the identity after re-adding"
list="$(search_list)"
grep -qxF "$HOME/Library/Keychains/wingsuit-dev.keychain-db" <<<"$list" || fail "sign.sh did not re-add the keychain"
for kc in "${others[@]}"; do grep -qxF "$kc" <<<"$list" || fail "sign.sh dropped $kc from the search list"; done
ok "sign.sh re-added the dev keychain, kept the other entries, signed with the identity"

echo "== 8. missing identity falls back to ad-hoc with one line"
build_hello "$WORK/adhoc" "adhoc"
WINGSUIT_DEV_KEYCHAIN="$WORK/absent/wingsuit-dev.keychain-db" "$SIGN" "$WORK/adhoc" >"$WORK/s4.log" 2>&1 || fail "ad-hoc fallback failed: $(cat "$WORK/s4.log")"
[[ "$(grep -c 'ad-hoc' "$WORK/s4.log")" == 1 ]] || fail "expected exactly one ad-hoc line, got: $(cat "$WORK/s4.log")"
grep -q 'make setup' "$WORK/s4.log" || fail "ad-hoc line does not mention make setup"
grep -q 'Signature=adhoc' <<<"$(codesign -dv "$WORK/adhoc" 2>&1)" || fail "not ad-hoc signed"
ok "ad-hoc fallback"

echo
echo "PASS ($pass checks). No command hung, so no password prompt appeared."
