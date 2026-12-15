#!/usr/bin/env bash
# One-shot developer setup for Wingsuit (`make setup`). Safe to rerun: each
# step checks first and skips what is already done. Runs no command as root and
# opens no windows. The one-time macOS permissions are printed as a checklist
# at the end. docs/onboarding.md explains each one.
#
#   scripts/setup.sh            do it
#   scripts/setup.sh --dry-run  say what would happen; change nothing (make setup-check)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
dry=0
case "${1:-}" in
  "") ;;
  --dry-run) dry=1 ;;
  -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
  *) echo "unknown argument: $1" >&2; exit 2 ;;
esac

failed=()
step() { printf '\n==> [%s/5] %s\n' "$1" "$2"; }
say() { printf '    %-8s %s\n' "$1" "$2"; }

# --- 1. ONNX Runtime ---------------------------------------------------------
step 1 "ONNX Runtime (the speech models run on it)"
ort="${ORT_DYLIB_PATH:-/opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib}"
if [[ -e "$ort" ]]; then
  say ok "already installed: $ort"
elif [[ $dry == 1 ]]; then
  say would "run: brew install onnxruntime"
elif ! command -v brew >/dev/null 2>&1; then
  say error "Homebrew is missing. Install it from https://brew.sh, then run make setup again."
  failed+=("ONNX Runtime")
else
  say run "brew install onnxruntime"
  brew install onnxruntime || failed+=("ONNX Runtime")
fi

# --- 2. signing identity -----------------------------------------------------
step 2 "Signing identity (rebuilds keep macOS permission grants)"
ident="$ROOT/shell/scripts/make-dev-identity.sh"
if [[ $dry == 1 ]]; then
  if out="$("$ident" --check 2>&1)"; then
    say ok "$(grep '^identity SHA-1' <<<"$out")"
  else
    say would "run: shell/scripts/make-dev-identity.sh ($(head -1 <<<"$out" | sed 's/^missing *//'))"
  fi
else
  "$ident" 2>&1 | sed 's/^/    /' || failed+=("signing identity")
fi

# --- 3. speech models --------------------------------------------------------
step 3 "Speech models (Silero VAD and Smart Turn, about 10 MB)"
fetch="$ROOT/scripts/fetch-models.sh"
models="${WINGSUIT_MODELS_DIR:-$HOME/Library/Caches/Wingsuit/models}"
if [[ ! -f "$fetch" ]]; then
  say skip "scripts/fetch-models.sh is not in this checkout yet"
elif [[ $dry == 1 ]]; then
  if [[ -f "$models/silero_vad.onnx" && -f "$models/smart-turn-v3.2-cpu.onnx" ]]; then
    say ok "already in $models"
  else
    say would "run: scripts/fetch-models.sh (downloads into $models)"
  fi
else
  bash "$fetch" 2>&1 | sed 's/^/    /' || failed+=("speech models")
fi

# --- 4. test folder ----------------------------------------------------------
step 4 "Test folder (~/WingsuitTests, where make e2e writes its files)"
if [[ -d "$HOME/WingsuitTests" ]]; then
  say ok "already exists"
elif [[ $dry == 1 ]]; then
  say would "create $HOME/WingsuitTests"
else
  mkdir -p "$HOME/WingsuitTests"
  say created "$HOME/WingsuitTests"
fi

# --- 5. checklist ------------------------------------------------------------
step 5 "Permissions checklist (one sitting, once; details in docs/onboarding.md)"
pane() { printf 'open "x-apple.systempreferences:com.apple.preference.security?%s"' "$1"; }
cat <<EOF
    Wingsuit.app needs four grants. Its Setup window asks for them in one go
    on first launch, then reopens Wingsuit once. Every rebuild is signed by
    the same "Wingsuit Dev" identity, so macOS keeps them. To jump to a pane:

    [ ] Microphone                       $(pane Privacy_Microphone)
    [ ] Accessibility                    $(pane Privacy_Accessibility)
    [ ] Input Monitoring                 $(pane Privacy_ListenEvent)
    [ ] Screen & System Audio Recording  $(pane Privacy_ScreenCapture)

    Speech Recognition is not needed: Apple's on-device transcriber works without it.

EOF
if command -v cua-driver >/dev/null 2>&1 || [[ -d /Applications/CuaDriver.app ]]; then
  say ok "cua-driver is installed. Wingsuit runs it embedded, so it uses Wingsuit.app's grants; nothing to grant to Cua Driver."
else
  say todo "cua-driver is missing. Install it with the command in docs/onboarding.md, step 3."
fi
if [[ -n "${ANTHROPIC_API_KEY:-}" ]]; then
  say ok "Claude: ANTHROPIC_API_KEY is set. Wingsuit still asks once before using it."
elif command -v ant >/dev/null 2>&1; then
  say optional "Claude: run 'ant auth login' to use Claude for hard steps. Private mode works without it."
else
  say optional "Claude: install the ant CLI and run 'ant auth login', or set ANTHROPIC_API_KEY. Private mode works without it."
fi
config="${WINGSUIT_HOME:-$HOME/Library/Application Support/Wingsuit}/config.toml"
if [[ -f "$config" ]] && grep -Eq '^[[:space:]]*mail_test_address[[:space:]]*=[[:space:]]*"[^"]+"' "$config"; then
  say ok "evals.mail_test_address is set"
else
  say optional "for make e2e/eval: wingsuit config set evals.mail_test_address you@example.com"
fi
say optional "an earlier setup may have left a \"Wingsuit Local Dev\" identity in your login keychain; see docs/onboarding.md, step 6."

echo
if [[ ${#failed[@]} -gt 0 ]]; then
  echo "setup finished with problems in: ${failed[*]}" >&2
  exit 1
fi
if [[ $dry == 1 ]]; then echo "dry run: nothing was changed."; else echo "setup done."; fi
