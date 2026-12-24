#!/usr/bin/env bash
# Hermetic tests for the setup and signing shell scripts.
#
#   scripts/test-scripts.sh        (or: make test-scripts)
#
# Touches no keychain, opens no window and makes no network call. HOME points at
# a temp dir for the setup dry run. The keychain-backed path is covered by
# scripts/test-signing.sh, which is kept out of the hermetic suite.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
COMMON="$ROOT/shell/scripts/_signing-common.sh"
SIGN="$ROOT/shell/scripts/sign.sh"
MAKE_ID="$ROOT/shell/scripts/make-dev-identity.sh"
SETUP="$ROOT/scripts/setup.sh"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-scripts.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

pass=0
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
ok() { pass=$((pass + 1)); echo "ok   $*"; }

for f in "$COMMON" "$SIGN" "$MAKE_ID" "$SETUP"; do [[ -f "$f" ]] || fail "missing $f"; done

# shellcheck source=../shell/scripts/_signing-common.sh
source "$COMMON"

# --- keychain search list parsing -------------------------------------------
raw='    "/Users/me/Library/Keychains/login.keychain-db"
    "/Users/me/Library/Keychains/My Things.keychain-db"'
got="$(ws_parse_keychain_list <<<"$raw")"
want='/Users/me/Library/Keychains/login.keychain-db
/Users/me/Library/Keychains/My Things.keychain-db'
[[ "$got" == "$want" ]] || fail "parse: got [$got]"
ok "parses security list-keychains output, including paths with spaces"

# --- merge keeps existing entries and order, appends once -------------------
got="$(printf '%s\n' /a/login.keychain-db '/b/x y.keychain-db' | ws_merge_search_list /k/wingsuit-dev.keychain-db)"
want='/a/login.keychain-db
/b/x y.keychain-db
/k/wingsuit-dev.keychain-db'
[[ "$got" == "$want" ]] || fail "merge append: got [$got]"
got="$(printf '%s\n' /a/login.keychain-db /k/wingsuit-dev.keychain-db | ws_merge_search_list /k/wingsuit-dev.keychain-db)"
want='/a/login.keychain-db
/k/wingsuit-dev.keychain-db'
[[ "$got" == "$want" ]] || fail "merge idempotent: got [$got]"
ok "merge keeps existing entries in order and appends only once"

# --- the guard refuses anything that is not a dedicated dev keychain ---------
ws_is_dedicated_keychain "$HOME/Library/Keychains/wingsuit-dev.keychain-db" || fail "rejects the real path"
ws_is_dedicated_keychain "$WORK/x/wingsuit-dev.keychain-db" || fail "rejects a temp path"
for bad in "$HOME/Library/Keychains/login.keychain-db" /Library/Keychains/System.keychain \
           "$HOME/Library/Keychains/metadata.keychain-db" "" "$WORK/login.keychain-db"; do
  if ws_is_dedicated_keychain "$bad"; then fail "accepted $bad"; fi
done
ok "refuses login, System, metadata and unnamed keychains"

# --- identity line parsing ----------------------------------------------------
fi_out='Policy: Code Signing
  Matching identities
  1) 0123456789ABCDEF0123456789ABCDEF01234567 "Wingsuit Local Dev" (CSSMERR_TP_NOT_TRUSTED)
  2) 89ABCDEF0123456789ABCDEF0123456789ABCDEF "Wingsuit Dev" (CSSMERR_TP_NOT_TRUSTED)
     2 identities found'
got="$(ws_pick_identity_sha1 "Wingsuit Dev" <<<"$fi_out")"
[[ "$got" == 89ABCDEF0123456789ABCDEF0123456789ABCDEF ]] || fail "picked [$got]"
got="$(ws_pick_identity_sha1 "Wingsuit Dev" <<<'  0 identities found')"
[[ -z "$got" ]] || fail "picked [$got] from an empty list"
ok "picks the exact \"Wingsuit Dev\" identity, never \"Wingsuit Local Dev\""

# --- the watchdog kills a hang with exit 142 ---------------------------------
rc=0; WS_TIMEOUT=1 ws_guard /bin/sleep 5 || rc=$?
[[ $rc -eq 142 ]] || fail "watchdog exit $rc, want 142"
rc=0; WS_TIMEOUT=5 ws_guard /usr/bin/true || rc=$?
[[ $rc -eq 0 ]] || fail "watchdog broke a fast command ($rc)"
ok "watchdog stops a hung command after the timeout"

# --- sign.sh: no identity -> ad-hoc, one line, no keychain access ------------
printf 'int main(void){return 0;}\n' >"$WORK/t.c"
cc -o "$WORK/t" "$WORK/t.c"
out="$(WINGSUIT_DEV_KEYCHAIN="$WORK/absent/wingsuit-dev.keychain-db" "$SIGN" "$WORK/t" dev.wingsuit.test 2>&1)" \
  || fail "sign.sh ad-hoc failed: $out"
[[ "$(grep -c . <<<"$out")" == 1 ]] || fail "expected one line, got: $out"
grep -q 'ad-hoc' <<<"$out" && grep -q 'make setup' <<<"$out" || fail "line should say ad-hoc and make setup: $out"
info="$(codesign -dv "$WORK/t" 2>&1)"
grep -q 'Signature=adhoc' <<<"$info" || fail "not ad-hoc"
grep -q 'Identifier=dev.wingsuit.test' <<<"$info" || fail "identifier not applied"
ok "sign.sh falls back to ad-hoc with one line when the identity is missing"

out="$("$SIGN" 2>&1)" && fail "sign.sh with no args should fail"
grep -q 'usage' <<<"$out" || fail "no usage line: $out"
ok "sign.sh without arguments prints usage"

# Developer ID builds enable library validation, but the installed signing helper
# must still be usable on the second update of a locally signed copy.
dist="$WORK/dist"
mkdir -p "$dist"
cp "$WORK/t" "$dist/Wingsuit"
touch "$dist/AppIcon.icns"
cp "$ROOT/shell/Resources/Wingsuit.entitlements" "$dist/Wingsuit.entitlements"
plutil -remove 'com\.apple\.security\.cs\.disable-library-validation' "$dist/Wingsuit.entitlements"
WINGSUIT_AD_HOC=1 WINGSUIT_DEVELOPER_ID='' make -s -C "$ROOT/shell" app \
  BUILD="$dist" CORE='' ORT_DYLIB='' ENTITLEMENTS="$dist/Wingsuit.entitlements" \
  -o "$dist/Wingsuit" -o "$dist/AppIcon.icns" >/dev/null
if codesign -d --entitlements - --xml "$dist/Wingsuit.app" 2>/dev/null | grep -q 'disable-library-validation'; then
  fail "distribution executable signed with local entitlements"
fi
cmp -s "$ROOT/shell/Resources/Wingsuit.entitlements" \
  "$dist/Wingsuit.app/Contents/Resources/UpdateSigning/Wingsuit.entitlements" \
  || fail "a locally signed update lost its entitlements for the following update"
ok "the distribution executable and local update helper use separate entitlements"

# Kev setup uses the same launcher in source, development and release apps.
models="$dist/Wingsuit.app/Contents/Resources/models"
cmp -s "$ROOT/models/kev.sh" "$models/kev.sh" || fail "app missing the Kev launcher"
cmp -s "$ROOT/models/speech/speech_server.py" "$models/speech/speech_server.py" || fail "missing Kev speech server"
cmp -s "$ROOT/models/speech/slim.py" "$models/speech/slim.py" || fail "missing Kev memory savings"
PYTHONPATH="$models/speech" python3 -B -c 'import assets; [assets.verified(k) for k in assets.FILES]'
ok "the signed app includes the Kev launcher, speech server and verified model assets"

# --- a hang in `security` stops the scripts; it never mints a second identity -
# A fake `security` stands in for the real one (WINGSUIT_SECURITY_BIN), so this
# touches no keychain. find-identity hangs, as it would behind a GUI prompt.
FK="$WORK/fake-kc"; mkdir -p "$FK"
printf 'not a real keychain\n' >"$FK/wingsuit-dev.keychain-db"
printf 'pw\n' >"$FK/pass"
cat >"$FK/security" <<'FAKE'
#!/bin/bash
echo "$*" >>"${FAKE_SECURITY_LOG:?}"
case "$1" in
  unlock-keychain|set-keychain-settings) exit 0 ;;
  find-identity) sleep 30 ;;
  list-keychains) echo '    "/fake/login.keychain-db"' ;;
  *) exit 1 ;;
esac
FAKE
chmod +x "$FK/security"
fake_env=(WINGSUIT_SECURITY_BIN="$FK/security" FAKE_SECURITY_LOG="$FK/log"
          WINGSUIT_DEV_KEYCHAIN="$FK/wingsuit-dev.keychain-db" WINGSUIT_DEV_KEYCHAIN_PASS="$FK/pass"
          WINGSUIT_SIGN_TIMEOUT=1)
rc=0; out="$(env "${fake_env[@]}" "$MAKE_ID" 2>&1)" || rc=$?
[[ $rc -eq 3 ]] || fail "make-dev-identity.sh exit $rc on a hang, want 3: $out"
grep -q 'did not finish in' <<<"$out" || fail "no hang message: $out"
grep -q '^import' "$FK/log" && fail "it imported a new identity after a hang"
grep -q '^find-identity' "$FK/log" || fail "the fake security was not used"
: >"$FK/log"
rc=0; out="$(env "${fake_env[@]}" "$SIGN" "$WORK/t" 2>&1)" || rc=$?
[[ $rc -eq 3 ]] || fail "sign.sh exit $rc on a hang, want 3: $out"
grep -q 'ad-hoc' <<<"$out" && fail "sign.sh fell back to ad-hoc after a hang"
ok "a hung security call stops both scripts (exit 3); no new identity, no ad-hoc"

# --- make-dev-identity.sh --check in an empty HOME changes nothing ----------
FAKE_HOME="$WORK/home"; mkdir -p "$FAKE_HOME"
out="$(HOME="$FAKE_HOME" "$MAKE_ID" --check 2>&1)" && fail "--check should exit non-zero when missing: $out"
grep -q 'missing' <<<"$out" || fail "--check output: $out"
[[ -z "$(ls -A "$FAKE_HOME")" ]] || fail "--check wrote into HOME: $(find "$FAKE_HOME")"
ok "make-dev-identity.sh --check reports missing and writes nothing"

# --- setup.sh --dry-run names every step and changes nothing -----------------
out="$(HOME="$FAKE_HOME" WINGSUIT_HOME="$FAKE_HOME/ws" "$SETUP" --dry-run 2>&1)" || fail "setup --dry-run failed: $out"
for step in '[1/5] ONNX Runtime' '[2/5] Signing identity' '[3/5] Speech models' '[4/5] Test folder' '[5/5] Permissions checklist'; do
  grep -qF "$step" <<<"$out" || fail "dry run does not name '$step':
$out"
done
for anchor in Privacy_Microphone Privacy_Accessibility Privacy_ListenEvent Privacy_ScreenCapture; do
  grep -q "x-apple.systempreferences:com.apple.preference.security?$anchor" <<<"$out" || fail "checklist lacks $anchor"
done
# SpeechTranscriber works without Speech Recognition (docs/reference/apple-shell-apis.md, finding 2).
grep -q 'Privacy_SpeechRecognition' <<<"$out" && fail "checklist asks for Speech Recognition, which Wingsuit does not need"
grep -q 'docs/onboarding.md' <<<"$out" || fail "checklist does not point at docs/onboarding.md"
grep -qi 'sudo' <<<"$(grep -v '^#' "$SETUP")" && fail "setup.sh mentions sudo"
[[ -z "$(ls -A "$FAKE_HOME")" ]] || fail "dry run wrote into HOME: $(find "$FAKE_HOME")"
ok "setup.sh --dry-run names all five steps, prints the four-grant checklist, writes nothing"

"$ROOT/scripts/test-sign-interim.sh"
ok "interim release signing checks"

echo
echo "PASS ($pass checks)"
