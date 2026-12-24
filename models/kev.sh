#!/usr/bin/env bash
# Start Kev (github.com/jaredpalmer/kev, Apache-2.0) as Wingsuit's local /v1/systemone picker.
#
#   models/kev.sh [PORT]          clone or update Kev, uv sync, start the server in the background (default port 8080)
#   models/kev.sh stop [PORT]     stop the server this script started on PORT
#   models/kev.sh --foreground [PORT]   same as start, but run in the foreground (for a supervisor)
#
# Idempotent: if a Kev server already answers on PORT it is left alone and the script exits 0.
# Environment:
#   KEV_MODEL   checkpoint to serve (default jaredpalmer/kev-0.8b; jaredpalmer/kev-4b on 32 GB Macs; NAME@REV pins a Hub revision)
#   KEV_REF     git branch or tag of Kev to check out (default main)
#   KEV_HOME    checkout directory (default ~/Library/Application Support/Wingsuit/kev)
#   KEV_UPDATE  0 to skip `git pull` when the checkout exists (default 1)
#   KEV_API_KEY, KEV_TEMPERATURE, KEV_DTYPE, ...  passed through to kev.serve (see Kev's README)
#   WINGSUIT_KEV_SPEECH  0 to use unmodified upstream serving on Kev 0.8B
# The default 0.8B Mac launcher adds the Wingsuit speech filter on the same MLX model.
set -euo pipefail

FOREGROUND=0
ACTION=start
while [ $# -gt 0 ]; do
  case "$1" in
    stop) ACTION=stop; shift ;;
    --foreground) FOREGROUND=1; shift ;;
    -h|--help) sed -n '2,17p' "$0"; exit 0 ;;
    *) break ;;
  esac
done
PORT="${1:-8080}"
case "$PORT" in ''|*[!0-9]*) echo "kev.sh: port must be a number, got '$PORT'" >&2; exit 2 ;; esac

SUPPORT="$HOME/Library/Application Support/Wingsuit"
KEV_HOME="${KEV_HOME:-$SUPPORT/kev}"
KEV_REF="${KEV_REF:-main}"
KEV_MODEL="${KEV_MODEL:-jaredpalmer/kev-0.8b}"
RUN_DIR="$SUPPORT/run"
LOG_DIR="$SUPPORT/logs"
PID_FILE="$RUN_DIR/kev-$PORT.pid"
LOG_FILE="$LOG_DIR/kev-$PORT.log"
URL="http://127.0.0.1:$PORT"

auth_header=()
[ -n "${KEV_API_KEY:-}" ] && auth_header=(-H "Authorization: Bearer $KEV_API_KEY")

is_kev_up() {   # a Kev server answers /v1/models on PORT
  curl -sf --max-time 3 "${auth_header[@]+"${auth_header[@]}"}" "$URL/v1/models" 2>/dev/null | grep -q '"kev-latest"'
}

if [ "$ACTION" = stop ]; then
  if [ -f "$PID_FILE" ] && kill -0 "$(cat "$PID_FILE")" 2>/dev/null; then
    pid="$(cat "$PID_FILE")"
    kill "$pid"
    for _ in $(seq 1 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.2; done
    kill -0 "$pid" 2>/dev/null && kill -9 "$pid"
    rm -f "$PID_FILE"
    echo "kev.sh: stopped Kev (pid $pid) on port $PORT"
  else
    rm -f "$PID_FILE"
    echo "kev.sh: no Kev started by this script on port $PORT"
  fi
  exit 0
fi

if is_kev_up; then
  echo "kev.sh: Kev already serving on $URL ($(curl -s "${auth_header[@]+"${auth_header[@]}"}" "$URL/v1/models" | sed -n 's/.*"run": *"\([^"]*\)".*/\1/p' | head -1))"
  exit 0
fi
if lsof -nP -iTCP:"$PORT" -sTCP:LISTEN >/dev/null 2>&1; then
  echo "kev.sh: port $PORT is taken by something that is not Kev:" >&2
  lsof -nP -iTCP:"$PORT" -sTCP:LISTEN >&2 || true
  exit 1
fi

command -v git >/dev/null || { echo "kev.sh: git is required" >&2; exit 1; }
# Only the app installer opts in to installing uv through Homebrew when both lookup paths fail.
if [ "${WINGSUIT_INSTALL_UV:-0}" = 1 ] && ! command -v uv >/dev/null && [ ! -x "$HOME/.local/bin/uv" ]; then
  brew install uv
fi
UV="$(command -v uv || true)"
[ -z "$UV" ] && [ -x "$HOME/.local/bin/uv" ] && UV="$HOME/.local/bin/uv"
[ -z "$UV" ] && { echo "kev.sh: uv is required (https://docs.astral.sh/uv/)" >&2; exit 1; }

mkdir -p "$SUPPORT" "$RUN_DIR" "$LOG_DIR"
if [ ! -d "$KEV_HOME/.git" ]; then
  echo "kev.sh: cloning Kev ($KEV_REF) into $KEV_HOME"
  git clone --depth 1 --branch "$KEV_REF" https://github.com/jaredpalmer/kev.git "$KEV_HOME"
elif [ "${KEV_UPDATE:-1}" = 1 ]; then
  echo "kev.sh: updating $KEV_HOME to $KEV_REF"
  if ! (git -C "$KEV_HOME" fetch --depth 1 origin "$KEV_REF" && git -C "$KEV_HOME" merge --ff-only FETCH_HEAD); then
    echo "kev.sh: warning: could not fast-forward $KEV_HOME; serving the checkout as it is" >&2
  fi
fi

echo "kev.sh: uv sync --extra serve"
(cd "$KEV_HOME" && "$UV" sync --extra serve --quiet)

SPEECH_DIR="$(cd "$(dirname "$0")" && pwd -P)/speech"
cd "$KEV_HOME"
# Python and macOS otherwise hold on to memory the server freed: about 100 MB after loading.
export PYTHONMALLOC=malloc MallocSpaceEfficient=1
CMD=(.venv/bin/python -m kev.serve --run "$KEV_MODEL" --port "$PORT")
# Serve custom checkpoints, backend overrides and 4B exactly as upstream.
if [[ "$KEV_MODEL" == jaredpalmer/kev-0.8b && ${WINGSUIT_KEV_SPEECH:-1} == 1 &&
      ${KEV_BACKEND:-mlx} == mlx && -z ${KEV_DTYPE:-} && -z ${KEV_TEMPERATURE:-} &&
      -z ${KEV_LORA_SCALE:-} && -z ${KEV_MERGE:-} &&
      $(uname -sm) == "Darwin arm64" ]]; then
  export PYTHONPATH="$PWD"
  CMD=(.venv/bin/python -B "$SPEECH_DIR/speech_server.py" --port "$PORT")
fi
if [ "$FOREGROUND" = 1 ]; then
  echo "kev.sh: exec ${CMD[*]}"
  exec "${CMD[@]}"
fi

echo "kev.sh: starting ${CMD[*]} (log: $LOG_FILE)"
nohup "${CMD[@]}" >>"$LOG_FILE" 2>&1 &
pid=$!
echo "$pid" >"$PID_FILE"
started=$(date +%s)
# the first run downloads the adapter and the base model (~2 GB), so allow up to 15 minutes
until is_kev_up; do
  if ! kill -0 "$pid" 2>/dev/null; then
    rm -f "$PID_FILE"
    echo "kev.sh: Kev exited during startup; last log lines:" >&2
    tail -n 20 "$LOG_FILE" >&2
    exit 1
  fi
  if [ $(( $(date +%s) - started )) -gt 900 ]; then
    echo "kev.sh: Kev did not answer on $URL within 900 s (pid $pid still running; see $LOG_FILE)" >&2
    exit 1
  fi
  sleep 1
done
echo "kev.sh: Kev serving $KEV_MODEL on $URL (pid $pid, ready after $(( $(date +%s) - started )) s)"
