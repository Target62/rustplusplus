#!/bin/bash
# One independent csl-api benchmark cycle (T2.71 P-RERUN): fresh database, fresh csl-api,
# `api_load seed` (100k clips, ends with VACUUM ANALYZE), then the telemetry scenario (H1) and the
# queue scenario (H2), each under cpusplit.sh for this database only. Load averages are logged.
#
# usage: OUT=<dir> tools/perf/scripts/api_cycle.sh <run-number>
# env:   DB (default csl_perf_rerun; dropped and re-created), PORT (default 18771),
#        PGURL_BASE (default postgres://postgres:postgres@localhost:5432, the dev container's
#        PostgreSQL 16), CARGO_TARGET_DIR (release binaries csl-api and api_load).
# Build first: cargo build --release -p csl-api --bin csl-api
#              cargo build --release --manifest-path tools/perf/Cargo.toml
set -euo pipefail
R=${1:?run number}
OUT=${OUT:?set OUT to an output directory}
WT=$(cd "$(dirname "$0")/../../.." && pwd)
B=${CARGO_TARGET_DIR:-$WT/target}/release
DB=${DB:-csl_perf_rerun}
PORT=${PORT:-18771}
BASE=${PGURL_BASE:-postgres://postgres:postgres@localhost:5432}
URL=$BASE/$DB
log() { echo "[$(date -u +%H:%M:%S)] $*"; }
la() { echo "# loadavg $(cut -d' ' -f1-3 /proc/loadavg) at $(date -u +%H:%M:%S) UTC ($1)"; }

{
  log "run $R start"
  la "cycle start"
  psql "$BASE/postgres" -qc "DROP DATABASE IF EXISTS $DB" -c "CREATE DATABASE $DB"
  # Dummy R2 values: presign is local SigV4 and nothing is uploaded. The key is a throwaway.
  env CSL_DATABASE_URL="$URL" CSL_PUBLIC_BASE_URL="http://127.0.0.1:$PORT" CSL_BIND_ADDR="127.0.0.1:$PORT" \
    CSL_SECRET_KEY="$(openssl rand -hex 32)" CSL_MAINT_SHA256_INTERVAL_S=0 \
    CSL_R2_ENDPOINT=http://127.0.0.1:9 CSL_R2_BUCKET=perf-dummy \
    CSL_R2_ACCESS_KEY_ID=perf-dummy CSL_R2_SECRET_ACCESS_KEY=perf-dummy \
    CSL_RL_PRESIGN_USER_PER_MIN=1000000 \
    nice -n -5 "$B/csl-api" > "$OUT/api_run$R.log" 2>&1 &
  API=$!
  until curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; do
    kill -0 "$API"
    sleep 0.5
  done
  log "csl-api pid $API up"
  "$B/api_load" seed --db "$URL" --out "$OUT/seed$R.json" --clips 100000
  sleep 5
  la "before telemetry"
  CPUSPLIT_DB=$DB CPUSPLIT_API_PID=$API nice -n -5 "$WT/tools/perf/cpusplit.sh" \
    "$B/api_load" run --base "http://127.0.0.1:$PORT" --seed "$OUT/seed$R.json" --scenario telemetry --n 200
  la "after telemetry"
  sleep 5
  la "before queue"
  CPUSPLIT_DB=$DB CPUSPLIT_API_PID=$API nice -n -5 "$WT/tools/perf/cpusplit.sh" \
    "$B/api_load" run --base "http://127.0.0.1:$PORT" --seed "$OUT/seed$R.json" --scenario queue
  la "after queue"
  kill "$API"
  wait "$API" || true
  log "run $R end"
} 2>&1 | tee "$OUT/run$R.txt"
