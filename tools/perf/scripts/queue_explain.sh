#!/bin/bash
# EXPLAIN (ANALYZE, BUFFERS) of the admin-queue filters as csl-api really runs them (prepared
# statements, real parameters), via auto_explain enabled on the benchmark database only.
# 8 sequential requests per filter, so a switch to a generic plan after the 5th execution would
# show. Needs the seeded database and seed file left by api_cycle.sh.
#
# usage: OUT=<dir> tools/perf/scripts/queue_explain.sh <seed-run-number>
# env:   DB, PORT, PGURL_BASE, CARGO_TARGET_DIR as api_cycle.sh; PGLOG (default the Ubuntu PG 16 log).
# Output: $OUT/explain_raw.log (every plan of this database), summarise with queue_plans.py.
set -euo pipefail
OUT=${OUT:?set OUT to an output directory}
WT=$(cd "$(dirname "$0")/../../.." && pwd)
B=${CARGO_TARGET_DIR:-$WT/target}/release
DB=${DB:-csl_perf_rerun}
PORT=${PORT:-18771}
BASE=${PGURL_BASE:-postgres://postgres:postgres@localhost:5432}
URL=$BASE/$DB
LOGF=${PGLOG:-/var/log/postgresql/postgresql-16-main.log}
SEED=$OUT/seed${1:-3}.json
ADMIN=$(python3 -I -c "import json,sys;print(json.load(open(sys.argv[1]))['admin_token'])" "$SEED")

psql "$URL" -qc "ALTER DATABASE $DB SET session_preload_libraries = 'auto_explain'" \
  -c "ALTER DATABASE $DB SET auto_explain.log_min_duration = 0" \
  -c "ALTER DATABASE $DB SET auto_explain.log_analyze = on" \
  -c "ALTER DATABASE $DB SET auto_explain.log_buffers = on"
off=$(stat -c %s "$LOGF")
env CSL_DATABASE_URL="$URL" CSL_PUBLIC_BASE_URL="http://127.0.0.1:$PORT" CSL_BIND_ADDR="127.0.0.1:$PORT" \
  CSL_SECRET_KEY="$(openssl rand -hex 32)" CSL_MAINT_SHA256_INTERVAL_S=0 \
  CSL_R2_ENDPOINT=http://127.0.0.1:9 CSL_R2_BUCKET=perf-dummy \
  CSL_R2_ACCESS_KEY_ID=perf-dummy CSL_R2_SECRET_ACCESS_KEY=perf-dummy \
  "$B/csl-api" > "$OUT/api_explain.log" 2>&1 &
API=$!
until curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; do
  kill -0 "$API"
  sleep 0.5
done
for v in "newest|sort=newest&limit=50" \
  "tournament-match|tournament=Cup%2012&limit=50" \
  "tournament-nomatch|tournament=zzznomatch&limit=50" \
  "team-match|team=Team%207&limit=50" \
  "team-nomatch|team=zzznomatch&limit=50" \
  "player-match|player=Owner%2017&limit=50" \
  "player-nomatch|player=zzznomatch&limit=50"; do
  name=${v%%|*}
  qs=${v#*|}
  psql "$URL" -qAtc "select 'MARK $name'" >/dev/null
  for i in 1 2 3 4 5 6 7 8; do
    curl -fsS -o /dev/null -w "$name $i %{http_code} %{time_total}s\n" -H "Authorization: Bearer $ADMIN" \
      "http://127.0.0.1:$PORT/v1/admin/highlights?$qs"
  done
done
kill "$API"
wait "$API" || true
psql "$BASE/postgres" -qc "ALTER DATABASE $DB RESET ALL"
sleep 1
tail -c +"$((off + 1))" "$LOGF" | awk -v db="@$DB " '
  index($0, db) && /LOG:  duration: .* plan:/ { keep = 1; print; next }
  /^\t/ && keep { print; next }
  { keep = 0 }' > "$OUT/explain_raw.log"
echo "plan blocks: $(grep -c 'plan:' "$OUT/explain_raw.log")"
