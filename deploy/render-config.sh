#!/bin/sh
# Проверяет, что compose подставляется. Значения примерные, стенд не запускается.
set -eu
cd "$(CDPATH= cd -- "$(dirname "$0")" && pwd)/.."
umask 077
env_file=$(mktemp)
trap 'rm -f "$env_file"' EXIT
cat > "$env_file" <<'EOF'
COMPOSE_PROJECT_NAME=voicechach-ci
SITE_ADDRESS=localhost
PUBLIC_URL=https://localhost:8443
HTTP_PORT=9080
HTTPS_PORT=8443
TLS_SNIPPET=./tls.local.caddy
ACME_EMAIL=voicechach@example.com
SERVER_IMAGE=voicechach-server:local
EDGE_IMAGE=voicechach-edge:local
POSTGRES_USER=voicechach
POSTGRES_PASSWORD=voicechach
POSTGRES_DB=voicechach
DATABASE_URL=postgres://voicechach:voicechach@postgres:5432/voicechach
REDIS_PASSWORD=voicechach
REDIS_URL=redis://:voicechach@redis:6379
JWT_SECRET=ci-example-jwt-secret-0123456789abcdef
GARAGE_BUCKET=voicechach
GARAGE_ACCESS_KEY=ciexampleaccesskey
GARAGE_SECRET_KEY=ci-example-garage-secret-key
GARAGE_RPC_SECRET=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
GARAGE_ADMIN_TOKEN=ci-example-admin-token
EOF
docker compose --env-file "$env_file" -f deploy/compose.yml config >/dev/null
