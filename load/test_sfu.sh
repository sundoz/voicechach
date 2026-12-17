#!/usr/bin/env bash
# Run from the repository root with a test database, Redis and built binaries.
set -euo pipefail
export SFU_DIR
SFU_DIR=$(mktemp -d)
export SFU_UID SFU_GID LOCAL_TURN_SECRET
SFU_UID=$(id -u)
SFU_GID=$(id -g)
LOCAL_TURN_SECRET=$(openssl rand -hex 32)
export APP__SFU_SOCKET="$SFU_DIR/control.sock"
export APP__SERVER__HOST=127.0.0.1
export APP__SFU_TURN__SECRET="$LOCAL_TURN_SECRET"
export APP__SFU_TURN__RELAY_ONLY=true
export APP__SFU_TURN__URLS='turn:127.0.0.1:3478?transport=udp,turn:127.0.0.1:3478?transport=tcp'
export PYTHONDONTWRITEBYTECODE=1
compose=(docker compose -p "voice-test-$$" -f compose.sfu.yml)

cleanup() {
  if [[ -n ${web_pid:-} ]]; then kill "$web_pid" 2>/dev/null || true; fi
  if [[ -n ${api_pid:-} ]]; then kill "$api_pid" 2>/dev/null || true; fi
  "${compose[@]}" down
  rmdir "$SFU_DIR"
}
trap cleanup EXIT
"${compose[@]}" up -d
target/debug/server &
api_pid=$!
(cd web && VITE_VOICE_BACKEND=str0m exec node node_modules/vite/bin/vite.js --host 127.0.0.1 --port 5173 --strictPort) &
web_pid=$!
for attempt in {1..30}; do
  if [[ -S "$APP__SFU_SOCKET" ]] && curl -fs http://127.0.0.1:8080/health/ready >/dev/null && curl -fs http://127.0.0.1:5173 >/dev/null; then
    break
  fi
  sleep 1
done
kill -0 "$api_pid" "$web_pid"
python load/voice_sfu.py --turn udp --check-nat
python load/voice_sfu.py --turn tcp
python load/voice_browser.py
python load/chat_browser.py
