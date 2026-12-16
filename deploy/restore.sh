#!/bin/sh
# Заменяет базу содержимым дампа. API на это время остановлен.
#   RESTORE_CONFIRM=yes ./deploy/restore.sh backups/voicechach-....sql
set -eu
cd "$(dirname "$0")"

if [ "${RESTORE_CONFIRM:-}" != "yes" ]; then
  echo "set RESTORE_CONFIRM=yes to replace the database" >&2
  exit 1
fi

dump=${1:?usage: restore.sh <dump.sql>}
if [ ! -f "$dump" ]; then
  echo "dump not found: $dump" >&2
  exit 1
fi

if [ -z "${ENV_FILE:-}" ]; then
  if [ -f .env ]; then
    ENV_FILE=.env
  else
    ENV_FILE=local.env
  fi
fi
case "$ENV_FILE" in
  /*) ;;
  *) ENV_FILE="./$ENV_FILE" ;;
esac

set -a
# shellcheck disable=SC1090
. "$ENV_FILE"
set +a

compose() {
  docker compose --env-file "$ENV_FILE" -f compose.yml "$@"
}

compose stop server
compose exec -T postgres \
  psql --no-password -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" \
  < "$dump"
compose up -d server
