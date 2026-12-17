#!/usr/bin/env bash
# Run from the repository root against a test database and local Redis.
set -euo pipefail
: "${DATABASE_URL:?Set DATABASE_URL to a local test database}"
compose=(docker compose -p "voice-livekit-test-$$" -f docker-compose.yml -f compose.voice.yml)
cleanup() {
  if [[ -n ${pid:-} ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" || true
  fi
  "${compose[@]}" down
}
trap cleanup EXIT
"${compose[@]}" up -d livekit
export APP__SERVER__HOST=127.0.0.1 APP__DATABASE__URL="$DATABASE_URL"
export APP__VOICE__URL=ws://127.0.0.1:7880 APP__VOICE__CONTROL_URL=http://127.0.0.1:7880
export APP__VOICE__API_KEY=localkey APP__VOICE__API_SECRET=local-voice-only-change-me-0123456789abcdef
target/debug/server &
pid=$!
for attempt in {1..30}; do
  kill -0 "$pid"
  if curl -fs http://127.0.0.1:8080/health/ready >/dev/null && curl -fs http://127.0.0.1:7880/ >/dev/null; then
    python load/livekit_revoke.py
    exit 0
  fi
  sleep 1
done
echo "LiveKit or API not ready" >&2
exit 1
