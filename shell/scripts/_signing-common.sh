# Shared by make-dev-identity.sh and sign.sh. Source it; don't run it.
#
# Wingsuit signs every build with one self-signed identity, "Wingsuit Dev", kept
# in a keychain of its own: ~/Library/Keychains/wingsuit-dev.keychain-db.
# macOS ties privacy grants (Microphone, Accessibility, ...) to the app's
# designated requirement, `identifier + certificate leaf hash`, so one stable
# identity means the grants survive rebuilds.
#
# Overrides (tests use these):
#   WINGSUIT_DEV_KEYCHAIN       keychain path; its file name must be wingsuit-dev.keychain-db
#   WINGSUIT_DEV_KEYCHAIN_PASS  password file
#   WINGSUIT_SIGN_TIMEOUT       seconds before a codesign/security call is killed (default 30)
#   WINGSUIT_SECURITY_BIN       the `security` tool (tests swap in a fake)

WS_IDENTITY_NAME="Wingsuit Dev"
WS_KEYCHAIN="${WINGSUIT_DEV_KEYCHAIN:-$HOME/Library/Keychains/wingsuit-dev.keychain-db}"
WS_PASS_FILE="${WINGSUIT_DEV_KEYCHAIN_PASS:-$HOME/Library/Application Support/Wingsuit/dev-keychain.pass}"
WS_TIMEOUT="${WINGSUIT_SIGN_TIMEOUT:-30}"
WS_SECURITY="${WINGSUIT_SECURITY_BIN:-/usr/bin/security}"

# ws_guard CMD [ARGS...]: run CMD and kill it after $WS_TIMEOUT seconds.
# A killed command exits 142 (SIGALRM). For codesign and security a hang means
# a macOS password prompt is waiting, so callers stop instead of retrying.
# macOS has no `timeout`; perl's alarm survives exec.
ws_guard() {
  /usr/bin/perl -e '$t = shift @ARGV; alarm $t; exec { $ARGV[0] } @ARGV or die "cannot run $ARGV[0]: $!\n"' \
    "$WS_TIMEOUT" "$@"
}

# ws_hang_message CMD: explain a watchdog kill, on stderr.
ws_hang_message() {
  echo "error: '$1' did not finish in ${WS_TIMEOUT}s. A macOS password prompt probably appeared." >&2
  echo "       Click Cancel, then run 'make setup' and build again. Nothing was retried." >&2
}

# ws_is_dedicated_keychain PATH: true only for a keychain file named
# wingsuit-dev.keychain-db. Guards every write so these scripts can never
# operate on the login, System or any other keychain.
ws_is_dedicated_keychain() {
  [[ -n "${1:-}" && "$(basename -- "$1")" == "wingsuit-dev.keychain-db" ]]
}

# ws_parse_keychain_list: `security list-keychains` output on stdin, one bare
# path per line on stdout.
ws_parse_keychain_list() {
  sed -e 's/^[[:space:]]*"//' -e 's/"[[:space:]]*$//' -e '/^[[:space:]]*$/d'
}

# ws_merge_search_list NEW: paths on stdin; prints them in order, then NEW if it
# was not already there.
ws_merge_search_list() {
  local new="$1" line found=0
  while IFS= read -r line; do
    [[ -z "$line" ]] && continue
    printf '%s\n' "$line"
    [[ "$line" == "$new" ]] && found=1
  done
  [[ $found == 1 ]] || printf '%s\n' "$new"
}

# ws_pick_identity_sha1 NAME: `security find-identity` output on stdin; prints
# the SHA-1 of the first identity whose name is exactly NAME. Reads all of its
# input (no early exit), so the writer never gets SIGPIPE under pipefail.
ws_pick_identity_sha1() {
  awk -v want="\"$1\"" '!done && index($0, want) && length($2) == 40 { print $2; done = 1 }'
}

# ws_on_search_list: true if the dedicated keychain is on the user search list.
# codesign finds an identity only through that list, even with --keychain.
ws_on_search_list() {
  local list
  list="$("$WS_SECURITY" list-keychains -d user | ws_parse_keychain_list)"
  grep -qxF "$WS_KEYCHAIN" <<<"$list"
}

# ws_add_to_search_list: append the dedicated keychain to the user search list,
# keeping every entry already there, in order. Refuses (returns 1) if the list
# reads as empty, rather than replace it. Returns 142 on a hang.
ws_add_to_search_list() {
  local current line
  local -a merged=()
  current="$("$WS_SECURITY" list-keychains -d user | ws_parse_keychain_list)"
  [[ -n "$current" ]] || return 1
  while IFS= read -r line; do merged+=("$line"); done \
    < <(printf '%s\n' "$current" | ws_merge_search_list "$WS_KEYCHAIN")
  ws_guard "$WS_SECURITY" list-keychains -d user -s "${merged[@]}"
}

# ws_unlock: unlock the dedicated keychain with its stored password.
# Returns 142 on a hang, non-zero on a wrong or missing password.
ws_unlock() {
  [[ -r "$WS_PASS_FILE" ]] || return 1
  ws_guard "$WS_SECURITY" unlock-keychain -p "$(cat "$WS_PASS_FILE")" "$WS_KEYCHAIN" 2>/dev/null
}

# ws_identity_sha1: SHA-1 of "Wingsuit Dev" in the dedicated keychain, or empty.
# Searches only that keychain. Unlock it first.
ws_identity_sha1() {
  ws_guard "$WS_SECURITY" find-identity -p codesigning "$WS_KEYCHAIN" 2>/dev/null \
    | ws_pick_identity_sha1 "$WS_IDENTITY_NAME"
}
