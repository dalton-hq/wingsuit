#!/usr/bin/env bash
# Set up everything a local-only Wingsuit needs, in one go: Ollama (installed and started if
# needed), the language models it serves, Kev (the picker) and the speech models. Safe to
# rerun: each step checks first and skips what is already done. Never uses sudo, opens no
# window and steals no focus. Docker is not needed (Laya, which uses it, is opt-in).
#
#   scripts/install-local.sh                 do it           (also: wingsuit models install)
#   scripts/install-local.sh --dry-run       say what would happen; change nothing
#   scripts/install-local.sh --no-kev        skip the picker
#   scripts/install-local.sh --no-speech     skip the speech models (Silero, Smart Turn, Voxtral)
#   scripts/install-local.sh --no-voxtral    skip only Voxtral (about 9 GB)
#   scripts/install-local.sh --with-laya     also start Laya (quick questions) with docker compose
#
# What you get depends on this Mac's memory. 32 GB or more: qwen3.5:9b for writing and plans,
# Kev 4B, Voxtral Realtime for speech (about 28 GB of downloads). Less: qwen3.5:4b, Kev 0.8B
# and Apple's own speech-to-text (about 14 GB). Both add the 9B vision model for deep think.
# The models named in your config (wingsuit config get models.local_compose, ...) are the ones
# installed, and a model you picked yourself is never replaced.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
dry=0
kev=1
speech=1
voxtral=1
laya=0
for arg in "$@"; do
  case "$arg" in
    --dry-run) dry=1 ;;
    --no-kev) kev=0 ;;
    --no-speech) speech=0 ;;
    --no-voxtral) voxtral=0 ;;
    --with-laya) laya=1 ;;
    -h|--help) sed -n '2,18p' "$0"; exit 0 ;;
    *) echo "install-local.sh: unknown argument: $arg (try --help)" >&2; exit 2 ;;
  esac
done

# Where Homebrew and the Ollama app put their tools. WINGSUIT_EXTRA_PATH replaces the default.
extra="${WINGSUIT_EXTRA_PATH-/opt/homebrew/bin:/usr/local/bin}"
PATH="$HOME/.local/bin${extra:+:$extra}:$PATH"
export PATH

say() { printf '    %-8s %s\n' "$1" "$2"; }
step() { printf '\n==> [%s/5] %s\n' "$1" "$2"; }
warned=()

mem_gib="${WINGSUIT_MEM_GIB:-$(( $(sysctl -n hw.memsize 2>/dev/null || echo 0) / 1073741824 ))}"
big=0
if [[ $mem_gib -ge 32 ]]; then big=1; fi
if [[ $big == 1 ]]; then
  writer="qwen3.5:9b"; kev_default="jaredpalmer/kev-4b"
else
  writer="qwen3.5:4b"; kev_default="jaredpalmer/kev-0.8b"
fi
STOCK_WRITER="qwen3.5:9b"   # the stock models.local_compose and models.local_plan
STOCK_DEEP="hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"

# The wingsuit that called this (WINGSUIT_CLI), else the one on PATH, else a release build here.
find_cli() {
  if [[ -n "${WINGSUIT_CLI:-}" && -x "$WINGSUIT_CLI" ]]; then echo "$WINGSUIT_CLI"
  elif command -v wingsuit >/dev/null 2>&1; then command -v wingsuit
  elif [[ -x "$ROOT/target/release/wingsuit" ]]; then echo "$ROOT/target/release/wingsuit"
  fi
}
cli="$(find_cli || true)"
# What the config says for a key; empty when there is no wingsuit or the key is unknown.
setting() {
  if [[ -n "$cli" ]]; then "$cli" config get "$1" 2>/dev/null | head -1 || true; fi
}

# The models to install are the ones the config names. On a Mac that cannot carry the stock 9B
# writer, the stock value (and only the stock value) is moved to the 4B model.
compose="$(setting models.local_compose)"; compose="${compose:-$writer}"
plan="$(setting models.local_plan)"; plan="${plan:-$writer}"
deep="$(setting models.local_deep)"; deep="${deep:-$STOCK_DEEP}"
set_compose=0; set_plan=0
if [[ $big == 0 ]]; then
  if [[ "$compose" == "$STOCK_WRITER" ]]; then compose="$writer"; set_compose=1; fi
  if [[ "$plan" == "$STOCK_WRITER" ]]; then plan="$writer"; set_plan=1; fi
fi
kev_model="${KEV_MODEL:-$(setting models.picker_model)}"; kev_model="${kev_model:-$kev_default}"
stt="$(setting models.stt)"

echo "Local Wingsuit install for a Mac with $mem_gib GB of memory: $compose for writing and plans, Kev $kev_model."

# --- 1. Ollama ---------------------------------------------------------------
step 1 "Ollama (runs the language models on this Mac)"
api="http://127.0.0.1:11434/api/tags"
ollama_up() { curl -sf --max-time 3 "$api" >/dev/null 2>&1; }
ollama_ready=0
if ! command -v ollama >/dev/null 2>&1; then
  if [[ $dry == 1 ]]; then
    say would "run: brew install ollama"
  elif command -v brew >/dev/null 2>&1; then
    say run "brew install ollama"
    brew install ollama || warned+=("Ollama")
  else
    say error "Ollama is missing and Homebrew is not available. Install Ollama from https://ollama.com/download, then run this again."
    warned+=("Ollama")
  fi
else
  say ok "installed: $(command -v ollama)"
fi

if [[ $dry == 1 ]]; then
  say would "start the Ollama server if it is not answering on 127.0.0.1:11434"
elif command -v ollama >/dev/null 2>&1; then
  if ollama_up; then
    say ok "the server answers on 127.0.0.1:11434"
  else
    path="$(command -v ollama)"
    resolved="$(readlink "$path" 2>/dev/null || echo "$path")"
    if [[ "$resolved" == *Ollama.app* ]]; then
      say run "open -g -a Ollama   (in the background, so no window takes focus)"
      open -g -a Ollama || true
    elif command -v brew >/dev/null 2>&1; then
      say run "brew services start ollama"
      brew services start ollama || true
    fi
    for _ in 1 2 3 4 5 6 7 8 9 10; do ollama_up && break; sleep 1; done
    if ! ollama_up; then
      # Neither the app nor Homebrew started it: run the server ourselves, in the background.
      logs="${WINGSUIT_HOME:-$HOME/Library/Application Support/Wingsuit}/logs"
      mkdir -p "$logs"
      say run "ollama serve   (in the background, log: $logs/ollama.log)"
      nohup ollama serve >"$logs/ollama.log" 2>&1 &
      for _ in $(seq 1 30); do ollama_up && break; sleep 1; done
    fi
    if ollama_up; then
      say ok "the server is up"
    else
      say error "Ollama does not answer on 127.0.0.1:11434. Open the Ollama app or run: ollama serve"
      warned+=("Ollama server")
    fi
  fi
  if ollama_up; then ollama_ready=1; fi
fi

# --- 2. language models ------------------------------------------------------
step 2 "Language models (about 4 GB for a 4B writer, 6.5 GB for the vision model)"
# Writing and plans often share one model: pull each name once.
models=("$compose")
if [[ "$plan" != "$compose" ]]; then models+=("$plan"); fi
if [[ "$deep" != "$compose" && "$deep" != "$plan" ]]; then models+=("$deep"); fi
# `llama3.1` and `llama3.1:latest` are the same pull.
is_pulled() {
  grep -Fxq "$1" <<<"$have" && return 0
  [[ "${1##*/}" != *:* ]] && grep -Fxq "$1:latest" <<<"$have"
}
have=""
if [[ $dry == 1 ]]; then
  for m in "${models[@]}"; do say would "run: ollama pull $m   (skipped when already pulled)"; done
elif [[ $ollama_ready == 1 ]]; then
  have="$(ollama list 2>/dev/null | awk 'NR > 1 { print $1 }')"
  for m in "${models[@]}"; do
    if is_pulled "$m"; then
      say ok "$m is already pulled"
    else
      say run "ollama pull $m"
      ollama pull "$m" || warned+=("ollama pull $m")
    fi
  done
else
  say skipped "no running Ollama, so no models were pulled"
fi

# Point writing and plans at the model that fits, but never over a choice the user made.
for key in compose plan; do
  flag="set_$key"
  [[ "${!flag}" == 1 ]] || continue
  if [[ $dry == 1 ]]; then
    say would "wingsuit config set models.local_$key $writer"
  elif [[ -n "$cli" ]]; then
    say run "wingsuit config set models.local_$key $writer"
    "$cli" config set "models.local_$key" "$writer" >/dev/null || warned+=("config models.local_$key")
  fi
done
if [[ $big == 0 && -z "$cli" ]]; then
  say note "wingsuit is not built yet. Once it is: wingsuit config set models.local_compose $writer (and models.local_plan)"
fi

# --- 3. Kev ------------------------------------------------------------------
step 3 "Kev (the picker: chooses what to click for each request)"
if [[ $kev == 0 ]]; then
  say skipped "Kev (--no-kev)"
elif [[ $dry == 1 ]]; then
  command -v uv >/dev/null 2>&1 || say would "run: brew install uv"
  say would "run: KEV_MODEL=$kev_model models/kev.sh   (clones Kev, starts it on 127.0.0.1:8080)"
else
  if ! command -v uv >/dev/null 2>&1; then
    if command -v brew >/dev/null 2>&1; then
      say run "brew install uv"
      brew install uv || warned+=("uv for Kev")
    else
      say error "uv is missing and Homebrew is not available. See https://docs.astral.sh/uv/"
      warned+=("uv for Kev")
    fi
  fi
  if command -v uv >/dev/null 2>&1; then
    say run "KEV_MODEL=$kev_model models/kev.sh   (the first run downloads the model; this can take minutes)"
    KEV_MODEL="$kev_model" bash "$ROOT/models/kev.sh" 2>&1 | sed 's/^/    /' || warned+=("Kev")
  fi
fi

# --- 4. speech models --------------------------------------------------------
step 4 "Speech models (Silero VAD and Smart Turn, about 10 MB; Voxtral, about 9 GB, on 32 GB Macs)"
# Voxtral comes with a Mac that can carry it, or when the config asks for it.
want_voxtral=0
if [[ $voxtral == 1 && ( $big == 1 || "$stt" == "voxtral" ) ]]; then want_voxtral=1; fi
if [[ $speech == 0 ]]; then
  say skipped "speech models (--no-speech)"
  want_voxtral=0
elif [[ $dry == 1 ]]; then
  say would "run: scripts/fetch-models.sh   (checks SHA-256)"
  if [[ $want_voxtral == 1 ]]; then say would "run: scripts/fetch-voxtral.sh"; fi
else
  say run "scripts/fetch-models.sh"
  bash "$ROOT/scripts/fetch-models.sh" 2>&1 | sed 's/^/    /' || warned+=("speech models")
  if [[ $want_voxtral == 1 ]]; then
    say run "scripts/fetch-voxtral.sh   (about 9 GB)"
    bash "$ROOT/scripts/fetch-voxtral.sh" 2>&1 | sed 's/^/    /' || warned+=("Voxtral")
  fi
fi
if [[ $want_voxtral == 1 ]]; then
  # Never change the user's speech setting for them: say how.
  now="$(setting models.stt)"
  if [[ -n "$now" && "$now" != "voxtral" ]]; then
    say note "Wingsuit is set to $now speech. To use Voxtral: wingsuit config set models.stt voxtral"
  fi
fi

# --- 5. Laya -----------------------------------------------------------------
step 5 "Laya (optional quick-question model; the only part that needs Docker)"
if [[ $laya == 0 ]]; then
  say skipped "Laya is slow under Rosetta and Kev answers those questions. Add it with --with-laya"
elif [[ $dry == 1 ]]; then
  say would "run: docker compose -f models/compose.yaml up -d laya   (serves 127.0.0.1:8081; skipped when it already answers)"
elif curl -sf --max-time 3 "http://127.0.0.1:8081/health" >/dev/null 2>&1; then
  say ok "Laya already answers on 127.0.0.1:8081"
elif ! command -v docker >/dev/null 2>&1 || ! docker info >/dev/null 2>&1; then
  say error "Docker is not running. Start Docker Desktop, then run: docker compose -f models/compose.yaml up -d laya"
  warned+=("Laya")
else
  say run "docker compose -f models/compose.yaml up -d laya"
  docker compose -f "$ROOT/models/compose.yaml" up -d laya || warned+=("Laya")
fi

echo
if [[ $dry == 1 ]]; then
  echo "dry run: nothing was changed."
  exit 0
fi
if [[ ${#warned[@]} -gt 0 ]]; then
  echo "these parts did not install: ${warned[*]}. Fix what they say above, then run this again." >&2
  exit 1
fi
echo "local install done. Check it any time with: wingsuit models status"
