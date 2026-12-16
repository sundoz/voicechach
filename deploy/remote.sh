#!/bin/sh
# Копирует файлы стенда на сервер и поднимает образы из GHCR.
# Секреты приложения остаются в $DEPLOY_PATH/.env, workflow их не создаёт.
set -eu
cd "$(CDPATH= cd -- "$(dirname "$0")" && pwd)/.."

: "${DEPLOY_HOST:?set the DEPLOY_HOST secret}"
: "${DEPLOY_USER:?set the DEPLOY_USER secret}"
: "${DEPLOY_SSH_KEY:?set the DEPLOY_SSH_KEY secret}"
: "${DEPLOY_KNOWN_HOSTS:?set the DEPLOY_KNOWN_HOSTS secret}"
DEPLOY_PATH=${DEPLOY_PATH:-/opt/voicechach}
IMAGE_TAG=${IMAGE_TAG:-main}

case "$DEPLOY_HOST" in
  *[!A-Za-z0-9.-]*) echo "DEPLOY_HOST has unexpected characters" >&2; exit 1 ;;
esac
case "$DEPLOY_USER" in
  *[!A-Za-z0-9._-]*) echo "DEPLOY_USER has unexpected characters" >&2; exit 1 ;;
esac
case "$DEPLOY_PATH" in
  /*) ;;
  *) echo "DEPLOY_PATH must be absolute" >&2; exit 1 ;;
esac
case "$DEPLOY_PATH" in
  *[!A-Za-z0-9._/-]*) echo "DEPLOY_PATH has unexpected characters" >&2; exit 1 ;;
esac
if [ "$IMAGE_TAG" != "main" ] && ! printf '%s' "$IMAGE_TAG" | grep -Eq '^[0-9a-f]{40}$'; then
  echo "image tag must be main or a 40-character SHA" >&2
  exit 1
fi

if [ -z "${GITHUB_REPOSITORY_OWNER:-}" ]; then
  echo "GITHUB_REPOSITORY_OWNER is empty" >&2
  exit 1
fi
owner=$(printf '%s' "$GITHUB_REPOSITORY_OWNER" | tr '[:upper:]' '[:lower:]')
server_image="ghcr.io/$owner/voicechach-server:$IMAGE_TAG"
edge_image="ghcr.io/$owner/voicechach-edge:$IMAGE_TAG"

install -d -m 700 "$HOME/.ssh"
printf '%s\n' "$DEPLOY_SSH_KEY" > "$HOME/.ssh/deploy_key"
chmod 600 "$HOME/.ssh/deploy_key"
printf '%s\n' "$DEPLOY_KNOWN_HOSTS" > "$HOME/.ssh/known_hosts"
chmod 600 "$HOME/.ssh/known_hosts"
trap 'rm -f "$HOME/.ssh/deploy_key"' EXIT

ssh_cmd() {
  ssh -i "$HOME/.ssh/deploy_key" -o IdentitiesOnly=yes "$DEPLOY_USER@$DEPLOY_HOST" "$@"
}

ssh_cmd "mkdir -p '$DEPLOY_PATH'"
ssh_cmd "test -f '$DEPLOY_PATH/.env'" || {
  echo "create $DEPLOY_PATH/.env on the server before deploying" >&2
  exit 1
}

scp -i "$HOME/.ssh/deploy_key" -o IdentitiesOnly=yes \
  deploy/compose.yml deploy/Caddyfile deploy/site.caddy \
  deploy/tls.public.caddy deploy/tls.local.caddy deploy/garage.stack.toml \
  deploy/backup.sh deploy/restore.sh deploy/init-env.sh \
  "$DEPLOY_USER@$DEPLOY_HOST:$DEPLOY_PATH/"

ssh_cmd "cd '$DEPLOY_PATH' && SERVER_IMAGE='$server_image' EDGE_IMAGE='$edge_image' docker compose --env-file .env -f compose.yml pull server edge && SERVER_IMAGE='$server_image' EDGE_IMAGE='$edge_image' docker compose --env-file .env -f compose.yml up -d --no-build --remove-orphans"
