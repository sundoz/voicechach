#!/bin/sh
# Creates a matched PostgreSQL and Garage backup for this single-node stack.
set -eu
cd "$(dirname "$0")"

usage() { echo "usage: backup.sh [--sql-only]" >&2; exit 2; }
case "${1:-}" in
  ""|--sql-only) [ "$#" -le 1 ] || usage ;;
  *) usage ;;
esac

if [ -z "${ENV_FILE:-}" ]; then
  if [ -f .env ]; then ENV_FILE=.env; else ENV_FILE=local.env; fi
fi
case "$ENV_FILE" in /*) ;; *) ENV_FILE="./$ENV_FILE" ;; esac
set -a
# shellcheck disable=SC1090
. "$ENV_FILE"
set +a

compose() { docker compose --env-file "$ENV_FILE" -f compose.yml "$@"; }
dump_sql() {
  compose exec -T postgres pg_dump --no-password -U "$POSTGRES_USER" -d "$POSTGRES_DB" \
    --clean --if-exists --no-owner --no-privileges
}

umask 077
mkdir -p backups
stamp=$(date -u +%Y%m%dT%H%M%SZ)
tmp=$(mktemp -d "backups/.voicechach-$stamp.XXXXXX")
stop_attempted=no
cleanup() {
  rc=$?
  trap - EXIT
  if [ "$stop_attempted" = yes ]; then
    if ! compose start garage server >&2; then
      echo "Backup: could not restart Garage/API; check the stack." >&2
      rc=1
    fi
  fi
  rm -rf -- "$tmp"
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

if [ "${1:-}" = --sql-only ]; then
  out="backups/${tmp##*/.}.sql"
  dump_sql > "$tmp/db.sql"
  mv "$tmp/db.sql" "$out"
else
  # Never archive an active Garage SQLite database. Refuse a partially down stack
  # so cleanup only starts services that were running at entry.
  running=$(compose ps --status running --services garage server)
  for service in garage server; do
    if ! printf '%s\n' "$running" | grep -Fxq "$service"; then
      echo "Backup requires Garage and API running." >&2
      exit 1
    fi
  done
  stop_attempted=yes
  compose stop server >&2
  compose stop garage >&2
  dump_sql > "$tmp/db.sql"
  compose run --rm -T --no-deps garage-volume 'tar -C /garage -cf - .' > "$tmp/garage.tar"
  # Garage already stores the S3 credentials in its volume. Check that the
  # recovery env agrees without putting the clear-text secret in the backup.
  printf '%s\n' "$GARAGE_ACCESS_KEY" "$GARAGE_SECRET_KEY" "${GARAGE_BUCKET:-voicechach}" | sha256sum > "$tmp/garage-config.sha256"
  (cd "$tmp"; sha256sum db.sql garage.tar garage-config.sha256 > SHA256SUMS)
  compose start garage server >&2
  stop_attempted=no
  out="backups/${tmp##*/.}"
  mv "$tmp" "$out"
fi
printf '%s\n' "$(pwd)/$out"
