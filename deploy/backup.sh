#!/bin/sh
# Дамп Postgres в deploy/backups/. Печатает путь к файлу.
set -eu
cd "$(dirname "$0")"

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

stamp=$(date -u +%Y%m%dT%H%M%SZ)
mkdir -p backups
out="backups/voicechach-$stamp.sql"
umask 077

if ! docker compose --env-file "$ENV_FILE" -f compose.yml exec -T postgres \
  pg_dump --no-password -U "$POSTGRES_USER" -d "$POSTGRES_DB" \
  --clean --if-exists --no-owner --no-privileges > "$out"
then
  rm -f "$out"
  exit 1
fi

printf '%s\n' "$(pwd)/$out"
