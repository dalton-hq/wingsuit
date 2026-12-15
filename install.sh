#!/usr/bin/env bash
# Build Wingsuit from source on this Mac and install it. Safe to rerun: each step checks first
# and skips what is already done. Never uses admin rights: when a step would need them, it falls
# back to a user folder or prints what you can run yourself. Opens no windows and raises no
# macOS prompts. The one-time permission grants happen later, in Wingsuit.app's Setup window
# (docs/onboarding.md, docs/permissions.md).
#
#   ./install.sh                 do it
#   ./install.sh --dry-run       print every step and what it would do; change nothing
#   ./install.sh --with-kev      also set up Kev (the local picker) with uv and start it
#   ./install.sh --with-laya     also start Laya (quick questions) with docker compose
#   ./install.sh --pull-models   also `ollama pull` the configured local models (about 13 GB)
#
# Steps: 1 check macOS 26+ on Apple silicon; 2 Rust toolchain; 3 ONNX Runtime; 4 build and sign
# (make); 5 install Wingsuit.app; 6 cua-driver 0.76.3; 7 optional model servers; 8 speech models;
# 9 wingsuit doctor.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"

CUA_VERSION="0.76.3"
CUA_INSTALL_URL="https://cua.ai/driver/install.sh"
RUSTUP_URL="https://sh.rustup.rs"
# Defaults of models.local_compose, models.local_plan and models.local_deep (crates/core/src/config.rs).
DEFAULT_LOCAL_MODELS=("qwen3.5:9b" "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M")

dry=0
with_kev=0
with_laya=0
pull_models=0
for arg in "$@"; do
  case "$arg" in
    --dry-run) dry=1 ;;
    --with-kev) with_kev=1 ;;
    --with-laya) with_laya=1 ;;
    --pull-models) pull_models=1 ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
    *) echo "install.sh: unknown argument: $arg (try --help)" >&2; exit 2 ;;
  esac
done

# Tools that earlier steps install land here. Prepend, so a rerun finds them.
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
export ORT_DYLIB_PATH="${ORT_DYLIB_PATH:-/opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib}"

WORK=""
cleanup() { if [[ -n "$WORK" ]]; then rm -rf "$WORK"; fi; }
trap cleanup EXIT
# Scratch space for downloads. Created on first use, so a dry run never makes one.
need_work() { if [[ -z "$WORK" ]]; then WORK="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-install.XXXXXX")"; fi; }

warned=()
step() { printf '\n==> [%s/9] %s\n' "$1" "$2"; }
say() { printf '    %-8s %s\n' "$1" "$2"; }
die() { say error "$1" >&2; exit 1; }

# --- 1. platform -------------------------------------------------------------
step 1 "macOS 26+ on Apple silicon"
os_version="$(sw_vers -productVersion 2>/dev/null || echo unknown)"
arch="$(uname -m)"
os_major="${os_version%%.*}"
if [[ "$os_major" =~ ^[0-9]+$ && "$os_major" -ge 26 && "$arch" == arm64 ]]; then
  say ok "macOS $os_version, $arch"
else
  die "Wingsuit needs macOS 26 or later on Apple silicon; this is macOS $os_version on $arch."
fi

# --- 2. Rust -----------------------------------------------------------------
step 2 "Rust toolchain (the core builds with the version pinned in rust-toolchain.toml)"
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

# --- 3. ONNX Runtime ---------------------------------------------------------
step 3 "ONNX Runtime (the speech models run on it)"
if [[ -e "$ORT_DYLIB_PATH" ]]; then
  say ok "already installed: $ORT_DYLIB_PATH"
elif [[ $dry == 1 ]]; then
  say would "run: brew install onnxruntime"
elif ! command -v brew >/dev/null 2>&1; then
  die "Homebrew is missing. Install it from https://brew.sh, then run ./install.sh again."
else
  say run "brew install onnxruntime"
  brew install onnxruntime || die "brew could not install onnxruntime."
fi

# --- 4. build and sign -------------------------------------------------------
step 4 "Build and sign Wingsuit (make: the Rust core, then Wingsuit.app signed as \"Wingsuit Dev\")"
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

# --- 5. install the app ------------------------------------------------------
step 5 "Install Wingsuit.app (/Applications, or ~/Applications when /Applications is not writable)"
app_src="$ROOT/shell/build/Wingsuit.app"
if [[ -w /Applications ]]; then app_dir="/Applications"; else app_dir="$HOME/Applications"; fi
app_dest="$app_dir/Wingsuit.app"
if [[ $app_dir != /Applications ]]; then
  say note "/Applications is not writable by you, so the app goes to $app_dir"
fi
if [[ $dry == 1 ]]; then
  say would "copy $app_src to $app_dest with ditto (keeps the signature); a running Wingsuit must be quit first"
elif [[ ! -d "$app_src" ]]; then
  die "$app_src is missing. Step 4 should have built it."
elif [[ -d "$app_dest" ]] && diff -rq "$app_src" "$app_dest" >/dev/null 2>&1; then
  say ok "$app_dest is already up to date"
else
  if pgrep -x Wingsuit >/dev/null 2>&1; then
    die "Wingsuit is running. Quit it from its menu-bar icon, then run ./install.sh again."
  fi
  mkdir -p "$app_dir"
  rm -rf "$app_dest.new"
  ditto "$app_src" "$app_dest.new" || die "could not copy the app to $app_dir."
  if ! { rm -rf "$app_dest" && mv "$app_dest.new" "$app_dest"; }; then
    die "could not replace $app_dest. Remove it yourself, then run ./install.sh again."
  fi
  say done "installed $app_dest"
fi

# --- 6. cua-driver -----------------------------------------------------------
step 6 "cua-driver $CUA_VERSION (how agents click and type in other apps without taking your cursor)"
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
cua_ok=0
if cua_is_pinned; then cua_ok=1; fi
if [[ $cua_ok == 1 ]]; then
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

# --- 7. optional model servers -----------------------------------------------
step 7 "Optional model servers (Kev, Laya, Ollama models)"
if [[ $with_kev == 0 && $with_laya == 0 && $pull_models == 0 ]]; then
  say skipped "pass --with-kev, --with-laya or --pull-models to set these up (later: wingsuit models up)"
fi

if [[ $with_kev == 1 ]]; then
  mem_gib=$(( $(sysctl -n hw.memsize 2>/dev/null || echo 0) / 1073741824 ))
  if [[ $mem_gib -ge 32 ]]; then kev_default="jaredpalmer/kev-4b"; else kev_default="jaredpalmer/kev-0.8b"; fi
  kev_model="${KEV_MODEL:-$kev_default}"
  if [[ $dry == 1 ]]; then
    command -v uv >/dev/null 2>&1 || say would "run: brew install uv"
    say would "run: KEV_MODEL=$kev_model models/kev.sh   (clones Kev, uv sync, starts it on 127.0.0.1:8080; the first run downloads about 2 GB)"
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
      say run "KEV_MODEL=$kev_model models/kev.sh   (the first run downloads about 2 GB; this can take minutes)"
      KEV_MODEL="$kev_model" bash "$ROOT/models/kev.sh" 2>&1 | sed 's/^/    /' || warned+=("Kev")
    fi
  fi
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
    say would "run: ollama pull <each of models.local_compose, models.local_plan, models.local_deep>"
    say "" "defaults: ${DEFAULT_LOCAL_MODELS[*]}"
  elif ! command -v ollama >/dev/null 2>&1; then
    say error "ollama is missing. Install it from https://ollama.com/download, then run ./install.sh --pull-models again."
    warned+=("Ollama models")
  elif ! installed="$(ollama list 2>/dev/null)"; then
    say error "Ollama is not running. Open the Ollama app, then run ./install.sh --pull-models again."
    warned+=("Ollama models")
  else
    # Use the configured models when the built CLI can say what they are, else the defaults.
    models=()
    ws="$ROOT/target/release/wingsuit"
    for key in models.local_compose models.local_plan models.local_deep; do
      value=""
      if [[ -x "$ws" ]]; then value="$("$ws" config get "$key" 2>/dev/null | head -1 || true)"; fi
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

# --- 8. speech models --------------------------------------------------------
step 8 "Speech models (Silero VAD and Smart Turn, about 10 MB)"
models_dir="${WINGSUIT_MODELS_DIR:-$HOME/Library/Caches/Wingsuit/models}"
if [[ -f "$models_dir/silero_vad.onnx" && -f "$models_dir/smart-turn-v3.2-cpu.onnx" ]]; then
  say ok "already in $models_dir"
elif [[ $dry == 1 ]]; then
  say would "run: scripts/fetch-models.sh   (downloads into $models_dir and checks SHA-256)"
else
  say run "scripts/fetch-models.sh"
  bash "$ROOT/scripts/fetch-models.sh" 2>&1 | sed 's/^/    /' || die "could not fetch the speech models."
fi

# --- 9. doctor ---------------------------------------------------------------
step 9 "wingsuit doctor (checks cua-driver, permissions, model servers, ONNX files and credentials)"
ws="$ROOT/target/release/wingsuit"
if [[ $dry == 1 ]]; then
  say would "run: $ws doctor"
elif [[ -x "$ws" ]]; then
  say run "$ws doctor"
  # Doctor reports what is still missing, such as permissions, which you grant after the
  # first launch. That is not an install failure.
  if "$ws" doctor; then
    say ok "doctor passed"
  else
    say note "doctor listed things to fix. Permissions come after the first launch: see docs/onboarding.md."
  fi
else
  say note "$ws is not built yet. Run it later with: cargo run -p wingsuit -- doctor"
fi

echo
if [[ ${#warned[@]} -gt 0 ]]; then
  echo "install finished, but these optional parts did not: ${warned[*]}" >&2
  exit 1
fi
if [[ $dry == 1 ]]; then
  echo "dry run: nothing was changed."
else
  cat <<EOF
install done. Next:
  1. Open Wingsuit from $app_dir. Its Setup window asks for four permissions, once.
     Why each one, and how: docs/permissions.md and docs/onboarding.md.
  2. Run: wingsuit doctor   (also under target/release/wingsuit)
EOF
fi
