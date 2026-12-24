#!/usr/bin/env bash
# Hermetic tests for models/kev.sh: no clone, no uv, no model. Only loopback HTTP from python3's http.server.
#
#   models/test-kev.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
KEV_SH="$ROOT/models/kev.sh"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/wingsuit-kev-test.XXXXXX")"
SERVER_PID=""
cleanup() { [ -n "$SERVER_PID" ] && kill "$SERVER_PID" 2>/dev/null; rm -rf "$WORK"; }
trap cleanup EXIT

pass=0
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
ok() { pass=$((pass + 1)); echo "ok   $*"; }

free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
serve_dir() {   # serve directory $1 on port $2 until killed; waits until it listens
  (cd "$1" && exec python3 -m http.server "$2" --bind 127.0.0.1 >/dev/null 2>&1) &
  SERVER_PID=$!
  for _ in $(seq 1 50); do curl -s -o /dev/null "http://127.0.0.1:$2/" && return 0; sleep 0.1; done
  fail "fake server did not start on $2"
}
stop_server() { kill "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; SERVER_PID=""; }

export HOME="$WORK/home"; mkdir -p "$HOME"
export KEV_HOME="$WORK/kev-checkout"

# --- a port that is not a number is refused -----------------------------------
set +e; out="$("$KEV_SH" abc 2>&1)"; rc=$?; set -e
[ "$rc" = 2 ] || fail "non-numeric port: exit $rc, want 2"
case "$out" in *"port must be a number"*) ;; *) fail "non-numeric port: message was: $out" ;; esac
ok "rejects a non-numeric port"

# --- stop with nothing started is a no-op -------------------------------------
out="$("$KEV_SH" stop "$(free_port)" 2>&1)" || fail "stop without a pid file failed"
case "$out" in *"no Kev started by this script"*) ;; *) fail "stop message was: $out" ;; esac
ok "stop without a running server exits 0"

# --- an existing Kev on the port is left alone (idempotent start) -------------
port="$(free_port)"
mkdir -p "$WORK/fake-kev/v1"
printf '{"models": [{"name": "kev-latest", "run": "fake/kev-test"}]}' >"$WORK/fake-kev/v1/models"
serve_dir "$WORK/fake-kev" "$port"
out="$("$KEV_SH" "$port" 2>&1)" || fail "start against a running Kev failed: $out"
case "$out" in *"already serving"*"fake/kev-test"*) ;; *) fail "idempotent start message was: $out" ;; esac
[ ! -e "$KEV_HOME" ] || fail "idempotent start touched the checkout"
[ ! -e "$HOME/Library" ] || fail "idempotent start created Application Support dirs"
stop_server
ok "start is a no-op when Kev already answers on the port"

# --- a port held by something else is an error --------------------------------
port="$(free_port)"
mkdir -p "$WORK/not-kev"
serve_dir "$WORK/not-kev" "$port"
set +e; out="$("$KEV_SH" "$port" 2>&1)"; rc=$?; set -e
[ "$rc" = 1 ] || fail "foreign listener: exit $rc, want 1 ($out)"
case "$out" in *"is taken by something that is not Kev"*) ;; *) fail "foreign listener message was: $out" ;; esac
[ ! -e "$KEV_HOME" ] || fail "foreign listener: the checkout was touched"
stop_server
ok "refuses a port held by another server"

# Exercise both launchers with an existing checkout and no network or model.
mkdir -p "$KEV_HOME/.git" "$KEV_HOME/.venv/bin" "$WORK/bin"
printf '#!/bin/bash\nexit 0\n' > "$WORK/bin/uv"
printf '#!/bin/bash\necho Darwin arm64\n' > "$WORK/bin/uname"
cat > "$KEV_HOME/.venv/bin/python" <<'EOF'
#!/bin/bash
printf '%s\n' "$@" "allocators: $PYTHONMALLOC $MallocSpaceEfficient"
EOF
chmod +x "$WORK/bin/uv" "$WORK/bin/uname" "$KEV_HOME/.venv/bin/python"
unset KEV_BACKEND KEV_DTYPE KEV_TEMPERATURE KEV_LORA_SCALE KEV_MERGE
export PATH="$WORK/bin:$PATH" KEV_UPDATE=0
port="$(free_port)"
out="$(KEV_MODEL=jaredpalmer/kev-0.8b WINGSUIT_KEV_SPEECH=1 "$KEV_SH" --foreground "$port")"
grep -Fxq "$ROOT/models/speech/speech_server.py" <<<"$out" || fail "missing speech server"
grep -Fxq "$port" <<<"$out" || fail "missing port"
grep -Fxq "allocators: malloc 1" <<<"$out" || fail "freed memory is not handed back"
ok "uses the trained speech guard with local Kev 0.8B"
for model in jaredpalmer/kev-4b custom/checkpoint; do
  out="$(KEV_MODEL="$model" "$KEV_SH" --foreground "$port")"
  grep -Fxq kev.serve <<<"$out" && grep -Fxq "$model" <<<"$out" || fail "changed $model"
done
out="$(KEV_MODEL=jaredpalmer/kev-0.8b WINGSUIT_KEV_SPEECH=0 "$KEV_SH" --foreground "$port")"
grep -Fxq kev.serve <<<"$out" || fail "missing original server"
ok "keeps 4B, custom checkpoints and explicit opt-outs on upstream Kev"

for override in KEV_BACKEND=torch KEV_DTYPE=float32 KEV_TEMPERATURE=2 KEV_LORA_SCALE=0.5 KEV_MERGE=0; do
  out="$(env KEV_MODEL=jaredpalmer/kev-0.8b WINGSUIT_KEV_SPEECH=1 "$override" "$KEV_SH" --foreground "$port")"
  grep -Fxq kev.serve <<<"$out" || fail "ignored $override"
done
ok "preserves Kev model and inference overrides"

echo "$pass passed"
