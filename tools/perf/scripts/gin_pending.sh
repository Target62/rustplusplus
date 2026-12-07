#!/bin/bash
# Admin-queue no-match trigram filters with and without a GIN fast-update pending list (T2.71).
# Fresh database, migrations via a short csl-api start, autovacuum off on `clips`, a 100k-clip
# seed WITHOUT the final VACUUM (`api_load seed --no-vacuum`), then EXPLAIN (ANALYZE, BUFFERS)
# 5x per query before and after gin_clean_pending_list(). Drops the database at the end.
#
# usage: OUT=<dir> tools/perf/scripts/gin_pending.sh <tournament.sql> <team.sql>
#   The SQL files hold the queue statement text as auto_explain logged it ("Query Text"), with
#   $n placeholders: the LIMIT placeholder becomes 51, the others '%zzznomatch%'.
# env: DB (default csl_perf_gin), PORT (default 18772), PGURL_BASE, CARGO_TARGET_DIR.
set -euo pipefail
OUT=${OUT:?set OUT to an output directory}
TQ=${1:?tournament query file}
MQ=${2:?team query file}
WT=$(cd "$(dirname "$0")/../../.." && pwd)
B=${CARGO_TARGET_DIR:-$WT/target}/release
DB=${DB:-csl_perf_gin}
PORT=${PORT:-18772}
BASE=${PGURL_BASE:-postgres://postgres:postgres@localhost:5432}
URL=$BASE/$DB
P() { psql "$URL" -X "$@"; }

psql "$BASE/postgres" -qc "DROP DATABASE IF EXISTS $DB" -c "CREATE DATABASE $DB"
env CSL_DATABASE_URL="$URL" CSL_PUBLIC_BASE_URL="http://127.0.0.1:$PORT" CSL_BIND_ADDR="127.0.0.1:$PORT" \
  CSL_SECRET_KEY="$(openssl rand -hex 32)" CSL_MAINT_SHA256_INTERVAL_S=0 \
  CSL_R2_ENDPOINT=http://127.0.0.1:9 CSL_R2_BUCKET=perf-dummy \
  CSL_R2_ACCESS_KEY_ID=perf-dummy CSL_R2_SECRET_ACCESS_KEY=perf-dummy \
  "$B/csl-api" > "$OUT/api_gin.log" 2>&1 &
API=$!
until curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; do
  kill -0 "$API"
  sleep 0.5
done
kill "$API"
wait "$API" || true
P -qc "ALTER TABLE clips SET (autovacuum_enabled = false)" -c "CREATE EXTENSION IF NOT EXISTS pgstattuple"
"$B/api_load" seed --db "$URL" --out "$OUT/seed_gin.json" --clips 100000 --no-vacuum

ginstate() {
  P -Atc "select '$1', i, (pgstatginindex(i)).pending_pages, (pgstatginindex(i)).pending_tuples
          from unnest(array['clips_tournament_name_trgm_idx', 'clips_team_names_trgm_idx']) i"
}
explain() {
  local f=$1 label=$2 sql i
  sql=$(sed "s/LIMIT \$[0-9]/LIMIT 51/; s/\$[12]/'%zzznomatch%'/g" "$f")
  for i in 1 2 3 4 5; do
    P -Atc "EXPLAIN (ANALYZE, BUFFERS) $sql" > "$OUT/gin_${label}_$i.txt"
    printf '%s run %d: %s | %s\n' "$label" "$i" \
      "$(grep -m1 -o 'Buffers: .*' "$OUT/gin_${label}_$i.txt")" \
      "$(grep -o 'Execution Time: .*' "$OUT/gin_${label}_$i.txt")"
  done
}
ginstate before
explain "$TQ" tourn_before
explain "$MQ" team_before
P -Atc "select gin_clean_pending_list('clips_tournament_name_trgm_idx'), gin_clean_pending_list('clips_team_names_trgm_idx')"
ginstate after
explain "$TQ" tourn_after
explain "$MQ" team_after
psql "$BASE/postgres" -qc "DROP DATABASE $DB"
