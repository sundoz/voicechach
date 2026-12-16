#!/bin/sh
# Full backups are restored only into fresh PostgreSQL and Garage volumes.
set -eu

if [ "${RESTORE_CONFIRM:-}" != yes ]; then
  echo "set RESTORE_CONFIRM=yes to restore a backup" >&2
  exit 1
fi
[ "$#" -eq 1 ] || { echo "usage: restore.sh <backup-dir|dump.sql>" >&2; exit 2; }
input=$1
# Prefer paths relative to the caller; retain old deploy-relative paths as a fallback.
if [ -e "$input" ]; then
  case "$input" in /*) ;; *) input="$(pwd)/$input" ;; esac
fi
cd "$(dirname "$0")"
case "$input" in /*) ;; *) input="$(pwd)/$input" ;; esac

full=no
if [ -d "$input" ]; then
  full=yes
  dump="$input/db.sql"
  archive="$input/garage.tar"
  (cd "$input"; sha256sum db.sql garage.tar garage-config.sha256 | cmp -s - SHA256SUMS) || {
    echo "Backup checksum mismatch or missing component." >&2; exit 1;
  }
  [ -s "$archive" ] || { echo "empty Garage archive" >&2; exit 1; }
  tar -tf "$archive" >/dev/null
else
  dump=$input
fi
[ -f "$dump" ] && [ -r "$dump" ] && [ -s "$dump" ] || {
  echo "dump missing, empty, or unreadable: $dump" >&2
  exit 1
}

if [ -z "${ENV_FILE:-}" ]; then
  if [ -f .env ]; then ENV_FILE=.env; else ENV_FILE=local.env; fi
fi
case "$ENV_FILE" in /*) ;; *) ENV_FILE="./$ENV_FILE" ;; esac
set -a
# shellcheck disable=SC1090
. "$ENV_FILE"
set +a

compose() { docker compose --env-file "$ENV_FILE" -f compose.yml "$@"; }
psql() {
  compose exec -T postgres psql --no-password -X -v ON_ERROR_STOP=1 \
    -U "$POSTGRES_USER" -d "$POSTGRES_DB" "$@"
}

if [ "$full" = yes ]; then
  config=$(printf '%s\n' "$GARAGE_ACCESS_KEY" "$GARAGE_SECRET_KEY" "${GARAGE_BUCKET:-voicechach}" | sha256sum)
  [ "$config" = "$(cat "$input/garage-config.sha256")" ] || {
    echo "Full restore needs the original Garage S3 key, secret and bucket in ENV_FILE." >&2
    exit 1
  }
  running=$(compose ps --status running --services garage server)
  [ -z "$running" ] || {
    echo "Stop Garage and API first. Full restore requires a fresh stack." >&2
    exit 1
  }
  # A fresh Compose stack should start only postgres before this call.
  [ "$(psql -Atc "SELECT count(*) FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON c.relnamespace=n.oid WHERE n.nspname='public'")" = 0 ] || {
    echo "Full restore requires an empty PostgreSQL database; do not wipe an existing stack." >&2
    exit 1
  }
  compose run --rm -T --no-deps garage-volume '
    [ -z "$(ls -A /garage)" ] || { echo "Full restore requires an empty Garage volume." >&2; exit 1; }
    tar -C /garage -xf -
  ' < "$archive"
else
  # Legacy SQL dump, intentionally leaves object storage alone.
  psql -Atc "SELECT 1" >/dev/null
  compose stop server >&2
fi
# Avoid leaving a partially restored database if a statement fails.
psql --single-transaction --file=- < "$dump"
if [ "$full" = yes ]; then
  compose up -d --wait garage server edge
else
  compose up -d server
fi
