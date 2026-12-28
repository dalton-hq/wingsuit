#!/usr/bin/env bash
# Install Wingsuit from source or an extracted release. Safe to rerun: each step checks first
# and skips what is already done. Never uses admin rights: when a step would need them, it falls
# back to a user folder or prints what you can run yourself. Wingsuit asks for permissions
# in its Setup window the first time you open it.
#
#   ./install.sh                 build from source and install (asks once about Kev)
#   ./install.sh --prebuilt      verify and install Wingsuit.app next to this script, no build
#   ./install.sh --prebuilt --local   install the release and its local models (several GB)
#   ./install.sh --dry-run       print every step and what it would do; change nothing
#   ./install.sh --no-kev        skip Kev, the local model for Always listening
#   ./install.sh --with-kev      set up Kev without asking
#   ./install.sh --with-laya     also start Laya (quick questions) with docker compose
#   ./install.sh --local         set up everything a local-only Wingsuit needs, models included:
#                                Ollama (installed and started), its models, Kev, the speech
#                                models. Same as `wingsuit models install` (scripts/install-local.sh)
#   ./install.sh --pull-models   also `ollama pull` the configured local models (about 13 GB)
set -euo pipefail

ROOT="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
# shellcheck source=scripts/install-lib.sh
source "$ROOT/scripts/install-lib.sh"

CUA_VERSION="0.76.3"
CUA_INSTALL_URL="https://cua.ai/driver/install.sh"
RUSTUP_URL="https://sh.rustup.rs"
# Defaults of models.local_plan and models.local_deep (crates/core/src/config.rs).
DEFAULT_LOCAL_MODELS=("qwen3.5:9b" "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M")

dry=0
prebuilt=0
kev=ask
with_laya=0
pull_models=0
local=0
for arg in "$@"; do
  case "$arg" in
    --dry-run) dry=1 ;;
    --prebuilt) prebuilt=1 ;;
    --with-kev) kev=yes ;;
    --no-kev) kev=no ;;
    --with-laya) with_laya=1 ;;
    --pull-models) pull_models=1 ;;
    --local) local=1; kev=yes ;;
    -h|--help) sed -n '/^set -euo pipefail/q;2,$p' "$0"; exit 0 ;;
    *) echo "install.sh: unknown argument: $arg (try --help)" >&2; exit 2 ;;
  esac
done

# The PATH your own shell has, before this script adds to it: what `wingsuit` is found on.
USER_PATH="$PATH"
# Tools that earlier steps install land here. Prepend, so a rerun finds them.
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
export ORT_DYLIB_PATH="${ORT_DYLIB_PATH:-/opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib}"

WORK=""
cleanup() { if [[ -n "$WORK" ]]; then rm -rf "$WORK"; fi; }
trap cleanup EXIT
# Scratch space for downloads. Created on first use, so a dry run never makes one.
need_work() { if [[ -z "$WORK" ]]; then WORK="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-install.XXXXXX")"; fi; }

warned=()
step_number=0
step() {
  step_number=$((step_number + 1))
  printf '\n==> [%s/%s] %s\n' "$step_number" "$((9 - prebuilt))" "$1"
}
die() { say error "$1" >&2; exit 1; }

installer="./install.sh"
if [[ $prebuilt == 1 ]]; then installer+=" --prebuilt"; fi
retry="./install.sh${*:+ $*}"

# --- platform -------------------------------------------------------------
step "macOS 26+ on Apple silicon"
os_version="$(sw_vers -productVersion 2>/dev/null || echo unknown)"
arch="$(uname -m)"
os_major="${os_version%%.*}"
if [[ "$os_major" =~ ^[0-9]+$ && "$os_major" -ge 26 && "$arch" == arm64 ]]; then
  say ok "macOS $os_version, $arch"
else
  die "Wingsuit needs macOS 26 or later on Apple silicon; this is macOS $os_version on $arch."
fi

# Kev is asked about here, before the long work, so the rest runs on its own.
mem_gib=$(( $(sysctl -n hw.memsize 2>/dev/null || echo 0) / 1073741824 ))
if [[ $mem_gib -ge 32 ]]; then
  kev_model="${KEV_MODEL:-jaredpalmer/kev-4b}"; kev_size="about 11 GB"
else
  kev_model="${KEV_MODEL:-jaredpalmer/kev-0.8b}"; kev_size="about 3 GB"
fi
if [[ $kev == ask ]]; then
  if [[ -d "${KEV_HOME:-$HOME/Library/Application Support/Wingsuit/kev}/.git" ]]; then
    kev=yes   # already set up on this Mac: nothing to ask
  else
    say note "Kev helps Always listening decide when you are talking to Wingsuit."
    say note "Hold and tap work without it. Kev runs on your Mac and uses $kev_size of disk."
    if ask_yes "Set up Kev?" "--no-kev skips it"; then kev=yes; else kev=no; fi
  fi
fi

# Verify the release before installing any dependencies, even in a dry run.
if [[ $prebuilt == 1 ]]; then
  step "Verify the prebuilt Wingsuit.app"
  app_src="$ROOT/Wingsuit.app"
  for exe in Wingsuit wingsuit-core; do
    path="$app_src/Contents/MacOS/$exe"
    [[ -f "$path" && -x "$path" ]] \
      || die "Wingsuit.app is missing or incomplete. Extract the entire release ZIP and try again."
  done
  /usr/bin/codesign --verify --deep --strict "$app_src" \
    || die "Wingsuit.app failed its integrity check. Download a fresh release ZIP and extract it again."
  say ok "Verified the integrity of $app_src"
else
  app_src="$ROOT/shell/build/Wingsuit.app"
  step "Rust toolchain (the core builds with the version pinned in rust-toolchain.toml)"
  pinned="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$ROOT/rust-toolchain.toml")"
  # Never run `cargo` here before the pinned toolchain is known to be installed: through the
  # rustup shim, even `cargo --version` downloads and installs it, which a dry run must not do.
  # awk reads the whole list (no early exit), so pipefail never sees a SIGPIPE.
  has_pinned() {
    rustup toolchain list 2>/dev/null | awk -v p="$pinned-" 'index($0, p) == 1 { f = 1 } END { exit !f }'
  }
  if command -v rustup >/dev/null 2>&1 && [[ -n "$pinned" ]] && has_pinned; then
    say ok "Rust $pinned (pinned in rust-toolchain.toml)"
  elif ! command -v rustup >/dev/null 2>&1 && command -v cargo >/dev/null 2>&1; then
    # A cargo without rustup (Homebrew, for example) is not a shim, so asking it is safe.
    say ok "$(cargo --version) (no rustup, so the pinned $pinned is not enforced)"
  elif command -v rustup >/dev/null 2>&1; then
    if [[ $dry == 1 ]]; then
      say would "run: rustup toolchain install   (the pinned toolchain from rust-toolchain.toml)"
    else
      say run "rustup toolchain install"
      (cd "$ROOT" && rustup toolchain install) || die "rustup could not install the pinned toolchain."
    fi
  else
    if [[ $dry == 1 ]]; then
      say would "download $RUSTUP_URL and run it with: -y --no-modify-path --profile minimal --default-toolchain none"
      say would "run: rustup toolchain install   (the pinned toolchain from rust-toolchain.toml)"
    else
      need_work
      say run "download $RUSTUP_URL, then install rustup into ~/.cargo (your shell profile is not edited)"
      curl --proto '=https' --tlsv1.2 -fsSL "$RUSTUP_URL" -o "$WORK/rustup-init.sh" || die "could not download rustup."
      sh "$WORK/rustup-init.sh" -y --no-modify-path --profile minimal --default-toolchain none \
        || die "the rustup installer failed."
      say run "rustup toolchain install"
      (cd "$ROOT" && "$HOME/.cargo/bin/rustup" toolchain install) || die "rustup could not install the pinned toolchain."
    fi
  fi
fi

# --- ONNX Runtime ---------------------------------------------------------
step "ONNX Runtime (the speech models run on it)"
if [[ -e "$ORT_DYLIB_PATH" ]]; then
  say ok "already installed: $ORT_DYLIB_PATH"
elif [[ $dry == 1 ]]; then
  say would "run: brew install onnxruntime"
elif ! command -v brew >/dev/null 2>&1; then
  die "Homebrew is missing. Install it from https://brew.sh, then run $retry again."
else
  say run "brew install onnxruntime"
  brew install onnxruntime || die "brew could not install onnxruntime."
  [[ -f "$ORT_DYLIB_PATH" ]] || die "Homebrew finished but ONNX Runtime is missing at $ORT_DYLIB_PATH."
fi

if [[ $prebuilt == 0 ]]; then
  step "Build and sign Wingsuit (make: the Rust core, then Wingsuit.app signed as \"Wingsuit Dev\")"
  ident="$ROOT/shell/scripts/make-dev-identity.sh"
  if ! command -v swiftc >/dev/null 2>&1; then
    if [[ $dry == 1 ]]; then
      say todo "swiftc is missing. Run: xcode-select --install   (the Command Line Tools are enough)"
    else
      die "swiftc is missing. Run: xcode-select --install   (the Command Line Tools are enough), then ./install.sh again."
    fi
  fi
  if [[ $dry == 1 ]]; then
    if out="$("$ident" --check 2>&1)"; then
      say ok "signing identity: $(grep '^identity SHA-1' <<<"$out" || echo present)"
    else
      say would "run: shell/scripts/make-dev-identity.sh   (creates the identity in its own keychain; no prompts)"
    fi
    say would "run: make   (builds the core in release mode, then shell/build/Wingsuit.app, signed through shell/scripts/sign.sh)"
  else
    say run "shell/scripts/make-dev-identity.sh"
    "$ident" 2>&1 | sed 's/^/    /' || die "could not set up the signing identity."
    say run "make   (only what changed is rebuilt)"
    make -C "$ROOT" || die "make failed. See the output above."
  fi
fi

# --- install the app ------------------------------------------------------
step "Install Wingsuit.app (/Applications, or ~/Applications when /Applications is not writable)"
if [[ -w /Applications ]]; then app_dir="/Applications"; else app_dir="$HOME/Applications"; fi
app_dest="$app_dir/Wingsuit.app"
if [[ $app_dir != /Applications ]]; then
  say note "/Applications is not writable by you, so the app goes to $app_dir"
fi
if [[ $dry == 1 ]]; then
  say would "copy $app_src to $app_dest with ditto (keeps the signature); a running Wingsuit must be quit first"
elif [[ ! -d "$app_src" ]]; then
  die "$app_src is missing. Check the files and try again."
elif [[ -d "$app_dest" ]] && diff -rq "$app_src" "$app_dest" >/dev/null 2>&1; then
  say ok "$app_dest is already up to date"
else
  if pgrep -x Wingsuit >/dev/null 2>&1; then
    die "Wingsuit is running. Quit it from its menu-bar icon, then run $retry again."
  fi
  mkdir -p "$app_dir"
  rm -rf "$app_dest.new"
  ditto "$app_src" "$app_dest.new" || die "could not copy the app to $app_dir."
  if ! { rm -rf "$app_dest" && mv "$app_dest.new" "$app_dest"; }; then
    die "could not replace $app_dest. Remove it yourself, then run $retry again."
  fi
  say done "installed $app_dest"
fi
# The CLI, as ~/.local/bin/wingsuit: the app's own core, or else the built binary.
cli="$app_dest/Contents/MacOS/wingsuit-core"
if [[ $dry == 1 ]]; then
  say would "link ~/.local/bin/wingsuit to $cli, unless something else has that name"
else
  if [[ $prebuilt == 1 ]]; then
    # Fail before downloading models if macOS won't run the bundled core.
    "$cli" --version || die "Could not run $cli. Check the macOS message above before retrying."
  elif [[ ! -x "$cli" ]]; then
    cli="$ROOT/target/release/wingsuit"
  fi
  if link_cli "$cli" "$ROOT"; then cli="$HOME/.local/bin/wingsuit"; fi
fi
if ! local_bin_on_path "$USER_PATH"; then path_note; fi

# --- cua-driver -----------------------------------------------------------
step "cua-driver $CUA_VERSION (how agents click and type in other apps without taking your cursor)"
# The installer symlinks ~/.local/bin/cua-driver to the binary in CuaDriver.app.
find_cua() {
  local candidate
  for candidate in "$(command -v cua-driver 2>/dev/null || true)" \
    "$HOME/.local/bin/cua-driver" /Applications/CuaDriver.app/Contents/MacOS/cua-driver; do
    if [[ -n "$candidate" && -x "$candidate" ]]; then printf '%s\n' "$candidate"; return 0; fi
  done
  return 1
}
cua_is_pinned() {   # the cua-driver we can find reports exactly the pinned version
  local bin
  bin="$(find_cua)" || return 1
  "$bin" --version 2>/dev/null | grep -Eq "(^|[^0-9.])${CUA_VERSION//./\\.}($|[^0-9.])"
}
# The app already carries the macOS click fix and needs no second driver.
if [[ -x "$app_dest/Contents/Helpers/wingsuit-cua-driver" ]]; then
  say ok "Using the driver bundled with Wingsuit"
# Source installs can reuse the pinned standalone driver.
elif cua_is_pinned; then
  say ok "already installed: $("$(find_cua)" --version 2>/dev/null | head -1)"
elif [[ $dry == 1 ]]; then
  say would "download $CUA_INSTALL_URL to install.sh, then run:"
  say "" "CUA_DRIVER_RS_VERSION=$CUA_VERSION CUA_DRIVER_RS_TELEMETRY_ENABLED=0 /bin/bash install.sh --no-connect --no-modify-path --no-test"
else
  need_work
  say run "download $CUA_INSTALL_URL"
  curl -fsSL "$CUA_INSTALL_URL" -o "$WORK/cua-install.sh" || die "could not download the cua-driver installer."
  say run "CUA_DRIVER_RS_VERSION=$CUA_VERSION CUA_DRIVER_RS_TELEMETRY_ENABLED=0 /bin/bash install.sh --no-connect --no-modify-path --no-test"
  CUA_DRIVER_RS_VERSION="$CUA_VERSION" CUA_DRIVER_RS_TELEMETRY_ENABLED=0 \
    /bin/bash "$WORK/cua-install.sh" --no-connect --no-modify-path --no-test \
    || die "the cua-driver installer failed. See its output above."
  cua_is_pinned || die "cua-driver is installed but does not report $CUA_VERSION."
fi
say note "Nothing to grant to cua-driver: Wingsuit runs it embedded, so Wingsuit.app's grants cover it."

# --- model servers --------------------------------------------------------
step "Model servers (Kev, the picker; Laya and Ollama models are optional)"
if [[ $local == 1 ]]; then
  # One script owns the whole local setup, including speech models.
  local_args=()
  if [[ $with_laya == 1 ]]; then local_args+=(--with-laya); fi
  if [[ $dry == 1 ]]; then
    say would "run: scripts/install-local.sh ${local_args[*]:-}   (Ollama, its models, Kev, the speech models)"
    bash "$ROOT/scripts/install-local.sh" --dry-run ${local_args[@]+"${local_args[@]}"} 2>&1 | sed 's/^/    /'
  else
    say run "scripts/install-local.sh ${local_args[*]:-}"
    WINGSUIT_CLI="$cli" bash "$ROOT/scripts/install-local.sh" ${local_args[@]+"${local_args[@]}"} || warned+=("local models")
  fi
  with_laya=0; pull_models=0
elif [[ $kev == no ]]; then
  say skipped "Kev for Always listening. Hold and tap still work. To add Kev, run $installer --with-kev"
elif [[ $dry == 1 ]]; then
  command -v uv >/dev/null 2>&1 || say would "run: brew install uv"
  say would "run: KEV_MODEL=$kev_model models/kev.sh   (clones Kev, uv sync, starts it on 127.0.0.1:8080; $kev_size the first time)"
else
  if ! command -v uv >/dev/null 2>&1 && [[ ! -x "$HOME/.local/bin/uv" ]]; then
    if command -v brew >/dev/null 2>&1; then
      say run "brew install uv"
      brew install uv || warned+=("uv for Kev")
    else
      say error "uv is missing and Homebrew is not available. See https://docs.astral.sh/uv/"
      warned+=("uv for Kev")
    fi
  fi
  if command -v uv >/dev/null 2>&1 || [[ -x "$HOME/.local/bin/uv" ]]; then
    say run "KEV_MODEL=$kev_model models/kev.sh   (the first run downloads the model; this can take minutes)"
    KEV_MODEL="$kev_model" bash "$ROOT/models/kev.sh" 2>&1 | sed 's/^/    /' || warned+=("Kev")
    # Only Always listening asks Kev, and Wingsuit starts it for that mode.
    if [[ "$("$cli" config get general.listen_mode 2>/dev/null || true)" != always ]]; then
      bash "$ROOT/models/kev.sh" stop 2>&1 | sed 's/^/    /'
    fi
  fi
fi
if [[ $with_laya == 0 && $pull_models == 0 && $local == 0 ]]; then
  say skipped "Laya and the Ollama models are optional: --with-laya, --pull-models"
fi

if [[ $with_laya == 1 ]]; then
  if [[ $dry == 1 ]]; then
    say would "run: docker compose -f models/compose.yaml up -d laya   (pulls the Verdict image; serves 127.0.0.1:8081)"
  elif curl -sf --max-time 3 http://127.0.0.1:8081/health >/dev/null 2>&1; then
    say ok "Laya already answers on 127.0.0.1:8081"
  elif ! command -v docker >/dev/null 2>&1 || ! docker info >/dev/null 2>&1; then
    say error "Docker is not running. Start Docker Desktop, then run: docker compose -f models/compose.yaml up -d laya"
    warned+=("Laya")
  else
    say run "docker compose -f models/compose.yaml up -d laya"
    docker compose -f "$ROOT/models/compose.yaml" up -d laya || warned+=("Laya")
  fi
fi

if [[ $pull_models == 1 ]]; then
  if [[ $dry == 1 ]]; then
    say would "run: ollama pull <each of models.local_plan, models.local_reason, models.local_deep>"
    say "" "defaults: ${DEFAULT_LOCAL_MODELS[*]}"
  elif ! command -v ollama >/dev/null 2>&1; then
    say error "ollama is missing. Install it from https://ollama.com/download, then run $installer --pull-models again."
    warned+=("Ollama models")
  elif ! installed="$(ollama list 2>/dev/null)"; then
    say error "Ollama is not running. Open the Ollama app, then run $installer --pull-models again."
    warned+=("Ollama models")
  else
    # Use the configured models when the built CLI can say what they are, else the defaults.
    models=()
    # An empty Think setting follows Fast and needs no separate pull.
    for key in models.local_plan models.local_reason models.local_deep; do
      value=""
      if [[ -x "$cli" ]]; then value="$("$cli" config get "$key" 2>/dev/null | head -1 || true)"; fi
      [[ "$value" =~ ^[A-Za-z0-9._:/-]+$ ]] && models+=("$value")
    done
    if [[ ${#models[@]} -eq 0 ]]; then models=("${DEFAULT_LOCAL_MODELS[@]}"); fi
    seen=" "
    for m in "${models[@]}"; do
      [[ "$seen" == *" $m "* ]] && continue
      seen="$seen$m "
      if grep -Fq "$m" <<<"$installed"; then
        say ok "$m is already pulled"
      else
        say run "ollama pull $m   (about 6.5 GB)"
        ollama pull "$m" || warned+=("ollama pull $m")
      fi
    done
  fi
fi

# --- speech models --------------------------------------------------------
step "Speech models (Silero VAD and Smart Turn, about 10 MB)"
models_dir="${WINGSUIT_MODELS_DIR:-$HOME/Library/Caches/Wingsuit/models}"
if [[ -f "$models_dir/silero_vad.onnx" && -f "$models_dir/smart-turn-v3.2-cpu.onnx" ]]; then
  say ok "already in $models_dir"
elif [[ $dry == 1 ]]; then
  say would "run: scripts/fetch-models.sh   (downloads into $models_dir and checks SHA-256)"
else
  say run "scripts/fetch-models.sh"
  bash "$ROOT/scripts/fetch-models.sh" 2>&1 | sed 's/^/    /' || die "could not fetch the speech models."
fi

# --- doctor ---------------------------------------------------------------
step "wingsuit doctor (checks cua-driver, permissions, model servers, ONNX files and credentials)"
if [[ $dry == 1 ]]; then
  say would "run: wingsuit doctor"
elif [[ -x "$cli" ]]; then
  say run "$cli doctor"
  # Doctor reports what is still missing, such as permissions, which you grant after the
  # first launch. That is not an install failure. It runs with your own PATH, so the
  # commands in its fix lines are ones you can paste.
  if PATH="$USER_PATH" "$cli" doctor; then
    say ok "doctor passed"
  else
    doctor_status=$?
    if [[ $prebuilt == 1 && $doctor_status -gt 1 ]]; then
      die "Could not run wingsuit doctor. See the error above."
    fi
    say note "Review the checks above. Wingsuit asks for permissions when you first open it."
  fi
elif [[ $prebuilt == 1 ]]; then
  die "Could not find the installed command-line tool at $cli."
else
  say note "$cli is not built yet. Run it later with: cargo run -p wingsuit -- doctor"
fi

if [[ ${#warned[@]} -gt 0 ]]; then
  echo "these parts did not install: ${warned[*]}. Fix what they say above, then run $retry again." >&2
  exit 1
fi
echo
if [[ $dry == 1 ]]; then
  echo "dry run: nothing was changed."
else
  run="wingsuit"
  local_bin_on_path "$USER_PATH" || run="$cli"
  cat <<EOF
install done. Next:
  1. Open Wingsuit from $app_dir. Its Setup window asks for four permissions, once.
  2. Check it any time: $run doctor
  3. Kev runs only while Always listening is on. Wingsuit starts and stops it for you.
EOF
  if ! local_bin_on_path "$USER_PATH"; then path_note; fi
fi
