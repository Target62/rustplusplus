#!/usr/bin/env bash
# PostgreSQL logical backups for the csl database.
#
#   backup-postgres.sh            take one backup now and prune old ones, then exit
#   backup-postgres.sh --loop     take one backup every day at BACKUP_HOUR_UTC (container mode)
#   backup-postgres.sh --verify   restore the newest backup into a scratch database and run sanity queries
#
# Environment: PGHOST PGUSER PGPASSWORD PGDATABASE (libpq), BACKUP_DIR (/backups),
#              BACKUP_KEEP_DAYS (14), BACKUP_HOUR_UTC (3), BACKUP_UPLOAD_CMD (optional shell command
#              run with the dump path as $1, e.g. `rclone copyto "$1" r2:csl-backups/$(basename "$1")`).
#
# Dumps are pg_dump custom format (-Fc): restore with `pg_restore --clean --if-exists -d <db> file`.
# Restore drills MUST be run regularly (see infra/deploy/README.md); an untested backup is a hope.
set -euo pipefail

BACKUP_DIR="${BACKUP_DIR:-/backups}"
KEEP_DAYS="${BACKUP_KEEP_DAYS:-14}"
HOUR="${BACKUP_HOUR_UTC:-3}"

take_backup() {
  mkdir -p "$BACKUP_DIR"
  local stamp file
  stamp="$(date -u +%Y%m%dT%H%M%SZ)"
  file="$BACKUP_DIR/${PGDATABASE:-csl}-$stamp.dump"
  pg_dump --format=custom --no-owner --file="$file.partial"
  mv "$file.partial" "$file"
  echo "backup written: $file ($(du -h "$file" | cut -f1))"
  if [ -n "${BACKUP_UPLOAD_CMD:-}" ]; then
    bash -c "$BACKUP_UPLOAD_CMD" _ "$file"
  fi
  find "$BACKUP_DIR" -name '*.dump' -mtime "+$KEEP_DAYS" -print -delete
}

verify_latest() {
  local latest scratch="csl_restore_check"
  latest="$(find "$BACKUP_DIR" -name '*.dump' -print | sort | tail -n1)"
  [ -n "$latest" ] || {
    echo "no backups found in $BACKUP_DIR" >&2
    exit 1
  }
  echo "verifying $latest"
  psql -X -v ON_ERROR_STOP=1 -d postgres -c "drop database if exists $scratch" -c "create database $scratch"
  pg_restore --no-owner --dbname="$scratch" "$latest"
  psql -X -v ON_ERROR_STOP=1 -d "$scratch" -tAc \
    "select 'tables=' || count(*) from information_schema.tables where table_schema = 'public'" \
    -c "select 'migrations=' || count(*) from _sqlx_migrations"
  psql -X -v ON_ERROR_STOP=1 -d postgres -c "drop database $scratch"
  echo "restore check passed"
}

seconds_until_next_run() {
  local now target
  now="$(date -u +%s)"
  target="$(date -u -d "today ${HOUR}:00:00" +%s)"
  if [ "$target" -le "$now" ]; then target=$((target + 86400)); fi
  echo $((target - now))
}

case "${1:-}" in
  --loop)
    while true; do
      sleep "$(seconds_until_next_run)"
      take_backup || echo "backup FAILED" >&2
    done
    ;;
  --verify) verify_latest ;;
  "") take_backup ;;
  *)
    echo "usage: backup-postgres.sh [--loop|--verify]" >&2
    exit 2
    ;;
esac
