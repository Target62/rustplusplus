#!/usr/bin/env bash
# T2.6 server-side end-to-end run: real csl-api binary + PostgreSQL 16 + moto S3 emulator.
#
#   e2e.sh            start PG + moto, build csl-api, run the e2e test, stop what it started
#   e2e.sh --strict   also fail on the open findings the run reproduces (CSL_QA_E2E_STRICT=1)
#
# Isolation: each run uses its own database csl_qa_e2e_<pid>_<epoch>_<rnd> and its own free moto
# port, so concurrent runs (e.g. two git worktrees) cannot interfere. Stale csl_qa_e2e_* databases
# older than 6 h whose owning pid is gone are pruned at start.
#
# Environment: CSL_QA_E2E_PORT (moto port; default: a free port, always started by this run; when
#              set, an already-running moto there is reused and left running),
#              CSL_QA_E2E_DB (database name; default unique per run, see above),
#              CSL_QA_VENV (venv with moto + botocore; default tools/.venv, or ~/.moto-venv when
#              that exists), CSL_QA_KEEP_DB=1 (keep the database for inspection), plus pg.sh's
#              PG* variables. Services this script did not start are left running.
set -euo pipefail
# shellcheck source=tools/qa/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

if [[ -z "${CSL_QA_VENV:-}" && ! -x "$VENV_DIR/bin/moto_server" && -x "$HOME/.moto-venv/bin/moto_server" ]]; then
  VENV_DIR="$HOME/.moto-venv"
fi
export CSL_QA_VENV="$VENV_DIR"

PORT="${CSL_QA_E2E_PORT:-}"
DB="${CSL_QA_E2E_DB:-}"
PORT_CLAIMED=0
STRICT=0
case "${1:-}" in
  "") ;;
  --strict) STRICT=1 ;;
  -h | --help) sed -n '2,16p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
  *) die "unknown argument: $1" 2 ;;
esac

PG_STARTED=0
MOTO_STARTED=0
DB_CREATED=0

cleanup() {
  local rc=$?
  set +e
  if [[ "$MOTO_STARTED" -eq 1 ]]; then
    "$QA_DIR/s3-emulator.sh" stop "$PORT"
  fi
  if [[ "$PORT_CLAIMED" -eq 1 ]]; then qa_release_port "$PORT"; fi
  if [[ "$DB_CREATED" -eq 1 && "${CSL_QA_KEEP_DB:-0}" != "1" ]]; then
    "$QA_DIR/pg.sh" drop "$DB" >/dev/null
    log "dropped database $DB"
  fi
  if [[ "$PG_STARTED" -eq 1 ]]; then
    log "stopping PostgreSQL ${PG_VERSION:-16}/${PG_CLUSTER:-main} (started by this run)"
    if [[ "$(id -u)" -eq 0 ]]; then
      pg_ctlcluster "${PG_VERSION:-16}" "${PG_CLUSTER:-main}" stop
    else
      sudo -n pg_ctlcluster "${PG_VERSION:-16}" "${PG_CLUSTER:-main}" stop
    fi
  fi
  exit "$rc"
}
trap cleanup EXIT INT TERM

# PostgreSQL
if ! pg_isready -q -h "${PGHOST:-127.0.0.1}" -p "${PGPORT:-5432}"; then
  PG_STARTED=1
fi
"$QA_DIR/pg.sh" up
"$QA_DIR/pg.sh" prune e2e 6 || true
[[ -n "$DB" ]] || DB="$(qa_unique_db e2e)"
DB_URL="$("$QA_DIR/pg.sh" reset "$DB")"
DB_CREATED=1

# moto S3 emulator on its own port and bucket
if [[ -z "$PORT" ]]; then
  PORT="$(qa_claim_port)" || die "no free port for moto"
  PORT_CLAIMED=1
  MOTO_STARTED=1
elif ! curl -fsS -o /dev/null --max-time 2 "http://127.0.0.1:$PORT/moto-api/" 2>/dev/null; then
  MOTO_STARTED=1
fi
S3_ENV="$(CSL_S3_TEST_BUCKET=csl-qa-e2e "$QA_DIR/s3-emulator.sh" start "$PORT")"
eval "$S3_ENV"

cd "$REPO_ROOT"
log "building csl-api"
cargo build -p csl-api --bin csl-api
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"

export CSL_QA_E2E=1
export CSL_QA_DATABASE_URL="$DB_URL"
export CSL_QA_API_BIN="$TARGET_DIR/debug/csl-api"
export CSL_SIGV4_PYTHON="$VENV_DIR/bin/python"
export CSL_QA_E2E_STRICT="$STRICT"
export CSL_REQUIRE_E2E=1
if [[ "$STRICT" -eq 1 ]]; then export CSL_REQUIRE_S3=1; fi

log "running e2e_server_pipeline (moto :$PORT, database $DB)"
cargo test -p csl-integration-tests --test e2e_server_pipeline -- --nocapture --test-threads=1
