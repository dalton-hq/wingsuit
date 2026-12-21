#!/usr/bin/env bash
# Sign a binary or an app bundle with the "Wingsuit Dev" identity, without prompts.
#
#   shell/scripts/sign.sh <bundle-or-binary> [identifier] [entitlements]
#
# - Unlocks the dedicated keychain (~/Library/Keychains/wingsuit-dev.keychain-db)
#   with its stored password, then signs by the identity's SHA-1, not its name,
#   with --keychain, so codesign never looks at keys in the login keychain.
# - Uses --force --options runtime --timestamp=none (no network).
# - A bundle is signed inside out: Mach-O files and frameworks at the top of
#   Contents/Frameworks, Contents/Helpers and Contents/MacOS (except the main
#   executable) first, then the bundle. Executables in Contents/MacOS also get
#   the entitlements, because the Rust core loads ONNX Runtime itself.
# - With no identity (before `make setup`) it signs ad-hoc and says so in one
#   line. Ad-hoc signatures change on every build, so macOS forgets grants.
# - WINGSUIT_AD_HOC=1 skips the developer keychain for local packaging tests.
# - scripts/sign-interim.sh supplies a temporary publisher keychain and its pinned leaf.
# - Every codesign/security call is killed after WINGSUIT_SIGN_TIMEOUT seconds
#   (default 30). A hang means a password prompt appeared; it is not retried.
# - Quiet on success.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=_signing-common.sh
source "$here/_signing-common.sh"

if [[ $# -lt 1 || $# -gt 3 || -z "${1:-}" ]]; then
  echo "usage: sign.sh <bundle-or-binary> [identifier] [entitlements]" >&2
  exit 2
fi
target="$1"
ident="${2:-}"
ents="${3:-}"
[[ -e "$target" ]] || { echo "sign.sh: no such file: $target" >&2; exit 2; }
[[ -z "$ents" || -f "$ents" ]] || { echo "sign.sh: no such entitlements file: $ents" >&2; exit 2; }

sha=""
if [[ -n ${WINGSUIT_INTERIM_KEYCHAIN:-} || -n ${WINGSUIT_INTERIM_SHA1:-} ]]; then
  WS_KEYCHAIN="${WINGSUIT_INTERIM_KEYCHAIN:-}"
  [[ -z ${WINGSUIT_DEVELOPER_ID:-} && ${WINGSUIT_AD_HOC:-0} != 1 &&
     ${WINGSUIT_INTERIM_SHA1:-} =~ ^[A-F0-9]{40}$ && $WS_KEYCHAIN == */wingsuit-interim.keychain-db &&
     -f "$WS_KEYCHAIN" && ! -L "$WS_KEYCHAIN" ]] ||
    { echo "Expected the temporary publisher keychain and pinned identity" >&2; exit 2; }
  sha="$(ws_guard /usr/bin/security find-identity -p codesigning "$WS_KEYCHAIN" | ws_pick_identity_sha1 'Wingsuit Interim')"
  [[ "$sha" == "$WINGSUIT_INTERIM_SHA1" ]] ||
    { echo "Wrong interim code signing identity" >&2; exit 1; }
elif [[ -n ${WINGSUIT_DEVELOPER_ID:-} ]]; then
  [[ "$WINGSUIT_DEVELOPER_ID" == 'Developer ID Application: '* && ${WINGSUIT_AD_HOC:-0} != 1 ]] ||
    { echo "Expected a Developer ID Application identity for distribution" >&2; exit 2; }
elif [[ ${WINGSUIT_AD_HOC:-0} != 1 ]] && ws_is_dedicated_keychain "$WS_KEYCHAIN" && [[ -f "$WS_KEYCHAIN" && -r "$WS_PASS_FILE" ]]; then
  rc=0
  ws_unlock || rc=$?
  if [[ $rc -eq 142 ]]; then ws_hang_message "security unlock-keychain"; exit 3; fi
  if [[ $rc -eq 0 ]]; then
    rc=0
    sha="$(ws_identity_sha1)" || rc=$?
    if [[ $rc -eq 142 ]]; then ws_hang_message "security find-identity"; exit 3; fi
  fi
  # codesign finds the identity only through the search list. If something
  # dropped the dev keychain from it, put it back (other entries are kept).
  if [[ -n "$sha" ]] && ! ws_on_search_list; then
    echo "sign.sh: the dev keychain was missing from the keychain search list; adding it back." >&2
    rc=0
    ws_add_to_search_list || rc=$?
    if [[ $rc -eq 142 ]]; then ws_hang_message "security list-keychains"; exit 3; fi
    [[ $rc -eq 0 ]] || sha=""
  fi
fi

if [[ -n ${WINGSUIT_DEVELOPER_ID:-} ]]; then
  base=(--force --options runtime --timestamp --sign "$WINGSUIT_DEVELOPER_ID")
elif [[ -n "$sha" ]]; then
  base=(--force --options runtime --timestamp=none --keychain "$WS_KEYCHAIN" --sign "$sha")
elif [[ ${WINGSUIT_AD_HOC:-0} == 1 ]]; then
  base=(--force --options runtime --timestamp=none --sign -)
else
  echo "sign.sh: no \"$WS_IDENTITY_NAME\" identity, signing ad-hoc: macOS permission grants will not survive rebuilds until you run 'make setup'." >&2
  base=(--force --sign -)
fi

# sign_one PATH [EXTRA ARGS...]
sign_one() {
  local path="$1"; shift
  local rc=0 out
  out="$(ws_guard /usr/bin/codesign "${base[@]}" "$@" "$path" 2>&1)" || rc=$?
  if [[ $rc -eq 142 ]]; then ws_hang_message "codesign $path"; exit 3; fi
  if [[ $rc -ne 0 ]]; then
    printf '%s\n' "$out" >&2
    echo "sign.sh: codesign failed ($rc) on $path" >&2
    exit 1
  fi
}

is_macho() { [[ "$(/usr/bin/file -b "$1")" == *Mach-O* ]]; }

if [[ -d "$target" && -f "$target/Contents/Info.plist" ]]; then
  plist="$target/Contents/Info.plist"
  main_exec="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$plist" 2>/dev/null || true)"
  bundle_id="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist" 2>/dev/null || true)"
  prefix=()
  [[ -n "${ident:-$bundle_id}" ]] && prefix=(--prefix "${ident:-$bundle_id}.")
  for dir in Frameworks Helpers MacOS; do
    [[ -d "$target/Contents/$dir" ]] || continue
    for item in "$target/Contents/$dir"/*; do
      [[ -e "$item" && ! -L "$item" ]] || continue
      name="$(basename "$item")"
      # Our source build needs its own screen and automation entitlements.
      if [[ "$dir/$name" == Helpers/wingsuit-cua-driver ]]; then
        sign_one "$item" ${prefix[@]+"${prefix[@]}"} --entitlements "$target/Contents/Resources/UpdateSigning/CuaDriver.entitlements"
        continue
      fi
      if [[ "$dir/$name" == Helpers/cua-driver ]]; then
        # Keep the vendor's entitlements, Team ID and secure timestamp.
        codesign --verify --strict -R='anchor apple generic and certificate leaf[subject.OU] = "YCK386LBJ7" and identifier "cua-driver"' "$item"
        continue
      fi
      case "$dir/$name" in
        Helpers/ollama|Helpers/llama-server|Frameworks/libmlx.dylib|Frameworks/libmlxc.dylib|Frameworks/libollama_xgrammar.dylib)
          # The hardened Ollama process and its private libraries must share their Team ID.
          codesign --verify --strict -R='anchor apple generic and certificate leaf[subject.OU] = "3MU9H2V9Y9" and identifier "ai.ollama.ollama"' "$item"
          continue ;;
      esac
      [[ "$dir" == MacOS && "$name" == "$main_exec" ]] && continue
      if [[ -d "$item" ]]; then
        case "$name" in *.framework) sign_one "$item" ;; esac
      elif is_macho "$item"; then
        if [[ "$dir" == MacOS && -n "$ents" ]]; then
          sign_one "$item" ${prefix[@]+"${prefix[@]}"} --entitlements "$ents"
        else
          sign_one "$item" ${prefix[@]+"${prefix[@]}"}
          if [[ "$dir/$name" == Frameworks/libonnxruntime.dylib && ${WINGSUIT_PACKAGED:-} == 1 &&
                -n ${WINGSUIT_INTERIM_KEYCHAIN:-} && -n ${WINGSUIT_PREVIOUS_INTERIM_ZIP:-} ]]; then
            # Preserve an identical release library before signing the enclosing app.
            python3 -B "$here/../../scripts/reuse_interim_onnx.py" "$item"
            ws_guard /usr/bin/codesign --verify --strict \
              -R="identifier \"dev.wingsuit.app.libonnxruntime\" and certificate leaf = H\"$sha\"" "$item"
          fi
        fi
      fi
    done
  done
fi

extra=()
[[ -n "$ident" ]] && extra+=(--identifier "$ident")
[[ -n "$ents" ]] && extra+=(--entitlements "$ents")
sign_one "$target" ${extra[@]+"${extra[@]}"}
