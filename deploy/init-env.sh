#!/bin/sh
# Пишет env-файл со случайными секретами. Существующий файл не перезаписывает.
#   ./deploy/init-env.sh deploy/local.env local
#   OWNER=sundoz ./deploy/init-env.sh /opt/voicechach/.env production
set -eu

out=${1:?usage: init-env.sh <file> <local|staging|production>}
mode=${2:?usage: init-env.sh <file> <local|staging|production>}

if [ -e "$out" ]; then
  echo "$out already exists" >&2
  exit 1
fi

hex() {
  openssl rand -hex "$1"
}

jwt=$(hex 32)
pg=$(hex 24)
redis=$(hex 24)
access=$(hex 16)
secret=$(hex 32)
rpc=$(hex 32)
admin=$(hex 24)

case "$mode" in
  local)
    project=voicechach-local
    site=localhost
    public=https://localhost:8443
    https=8443
    http=9080
    tls=./tls.local.caddy
    acme=voicechach@example.com
    server_image=voicechach-server:local
    edge_image=voicechach-edge:local
    ;;
  staging|production)
    owner=${OWNER:-}
    if [ -z "$owner" ]; then
      url=$(git remote get-url origin 2>/dev/null || true)
      owner=$(printf '%s' "$url" | sed -n 's#.*github.com[:/]\([^/]*\)/.*#\1#p' | tr '[:upper:]' '[:lower:]')
    fi
    if [ -z "$owner" ]; then
      echo "set OWNER to the GitHub user or organization" >&2
      exit 1
    fi
    if [ "$mode" = "staging" ]; then
      project=voicechach-staging
      site=staging.example.com
    else
      project=voicechach-prod
      site=chat.example.com
    fi
    public=https://$site
    https=443
    http=80
    tls=./tls.public.caddy
    acme=replace-me@$site
    server_image=ghcr.io/$owner/voicechach-server:main
    edge_image=ghcr.io/$owner/voicechach-edge:main
    ;;
  *)
    echo "mode must be local, staging, or production" >&2
    exit 1
    ;;
esac

umask 077
cat > "$out" <<EOF
# Сгенерировано deploy/init-env.sh. Не коммитьте этот файл.
# Пароли в URL только из цифр и a-f: другой символ сломает строку подключения.
COMPOSE_PROJECT_NAME=$project
SITE_ADDRESS=$site
PUBLIC_URL=$public
HTTP_PORT=$http
HTTPS_PORT=$https
TLS_SNIPPET=$tls
ACME_EMAIL=$acme
SERVER_IMAGE=$server_image
EDGE_IMAGE=$edge_image
POSTGRES_USER=voicechach
POSTGRES_PASSWORD=$pg
POSTGRES_DB=voicechach
DATABASE_URL=postgres://voicechach:${pg}@postgres:5432/voicechach
REDIS_PASSWORD=$redis
REDIS_URL=redis://:${redis}@redis:6379
JWT_SECRET=$jwt
GARAGE_BUCKET=voicechach
GARAGE_ACCESS_KEY=$access
GARAGE_SECRET_KEY=$secret
GARAGE_RPC_SECRET=$rpc
GARAGE_ADMIN_TOKEN=$admin
EOF

echo "wrote $out" >&2
if [ "$mode" != "local" ]; then
  echo "replace SITE_ADDRESS, PUBLIC_URL, and ACME_EMAIL before the first start" >&2
  echo "Garage stores the S3 key on first boot; changing GARAGE_ACCESS_KEY later does not rotate it" >&2
fi
