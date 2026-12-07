#!/usr/bin/env bash
# Local PostgreSQL helper for QA. Only ever touches databases named csl_qa_*.
#
#   pg.sh up              ensure the local cluster is running and reachable
#   pg.sh reset <db>      drop (if present) and recreate csl_qa_* database <db>, print its URL
#   pg.sh drop <db>       drop csl_qa_* database <db> if present
#   pg.sh url <db>        print the connection URL for <db> (no side effects)
#   pg.sh list            list csl_qa_* databases
#   pg.sh prune <prefix> [hours]  drop stale csl_qa_<prefix>_<pid>_<epoch>_<rnd> databases older than
#                         [hours] (default 6) whose owning pid is gone; live runs are never touched
#
# Environment: PGHOST (127.0.0.1) PGPORT (5432) PGUSER (postgres) PGPASSWORD (postgres)
#              PG_VERSION (16) PG_CLUSTER (main)
set -euo pipefail
# shellcheck source=tools/qa/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

PGHOST="${PGHOST:-127.0.0.1}"
PGPORT="${PGPORT:-5432}"
PGUSER="${PGUSER:-postgres}"
PGPASSWORD="${PGPASSWORD:-postgres}"
PG_VERSION="${PG_VERSION:-16}"
PG_CLUSTER="${PG_CLUSTER:-main}"
export PGHOST PGPORT PGUSER PGPASSWORD

usage() {
  sed -n '2,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit "${1:-2}"
}

check_db_name() {
  [[ "${1:-}" =~ ^csl_qa_[a-z0-9_]{1,50}$ ]] \
    || die "database name must match ^csl_qa_[a-z0-9_]+\$ (got '${1:-}')"
}

ready() { pg_isready -q -h "$PGHOST" -p "$PGPORT"; }

psql_admin() { psql -X -q -v ON_ERROR_STOP=1 -d postgres "$@"; }

cmd_up() {
  have psql || die "psql not found"
  if ! ready; then
    log "starting PostgreSQL $PG_VERSION/$PG_CLUSTER"
    have pg_ctlcluster || die "PostgreSQL is not running and pg_ctlcluster is unavailable"
    if [[ "$(id -u)" -eq 0 ]]; then
      pg_ctlcluster "$PG_VERSION" "$PG_CLUSTER" start || true
    else
      sudo -n pg_ctlcluster "$PG_VERSION" "$PG_CLUSTER" start || true
    fi
    for _ in $(seq 1 60); do
      ready && break
      sleep 0.5
    done
  fi
  ready || die "PostgreSQL did not become ready on $PGHOST:$PGPORT"
  psql_admin -tAc 'select 1' >/dev/null || die "cannot log in as $PGUSER (set PGPASSWORD?)"
  log "postgres ready: $(psql_admin -tAc 'show server_version')"
}

cmd_drop() {
  check_db_name "${1:-}"
  cmd_up
  psql_admin -c "select pg_terminate_backend(pid) from pg_stat_activity where datname = '$1' and pid <> pg_backend_pid()" >/dev/null
  psql_admin -c "drop database if exists \"$1\""
}

cmd_reset() {
  check_db_name "${1:-}"
  cmd_drop "$1"
  psql_admin -c "create database \"$1\" template template0 encoding 'UTF8'"
  log "database $1 recreated"
  cmd_url "$1"
}

cmd_url() {
  check_db_name "${1:-}"
  printf 'postgres://%s:%s@%s:%s/%s\n' "$PGUSER" "$PGPASSWORD" "$PGHOST" "$PGPORT" "$1"
}

cmd_list() {
  cmd_up
  psql_admin -tAc "select datname from pg_database where datname like 'csl\_qa\_%' order by 1"
}

cmd_prune() {
  local prefix="${1:-}" hours="${2:-6}" now name pid epoch
  [[ "$prefix" =~ ^[a-z0-9]{1,20}$ ]] || die "prune: prefix must match ^[a-z0-9]+\$"
  now="$(date +%s)"
  cmd_up
  while IFS= read -r name; do
    [[ "$name" =~ ^csl_qa_${prefix}_([0-9]+)_([0-9]+)_[a-z0-9]+$ ]] || continue
    pid="${BASH_REMATCH[1]}"
    epoch="${BASH_REMATCH[2]}"
    (( now - epoch > hours * 3600 )) || continue
    if kill -0 "$pid" 2>/dev/null; then continue; fi
    log "pruning stale database $name (owner pid $pid gone)"
    cmd_drop "$name" || true
  done < <(psql_admin -tAc "select datname from pg_database where datname like 'csl\\_qa\\_${prefix}\\_%'")
}

case "${1:-}" in
  up) cmd_up ;;
  reset) cmd_reset "${2:-}" ;;
  drop) cmd_drop "${2:-}" ;;
  url) cmd_url "${2:-}" ;;
  list) cmd_list ;;
  prune) cmd_prune "${2:-}" "${3:-6}" ;;
  -h | --help | help) usage 0 ;;
  *) usage 2 ;;
esac
