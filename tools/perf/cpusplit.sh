#!/bin/bash
# cpusplit.sh - CPU seconds used by csl-api and by ONE database's PostgreSQL backends while a
# command runs. Linux only; run on the same host as csl-api and PostgreSQL.
#
# usage:
#   CPUSPLIT_DB=<datname> tools/perf/cpusplit.sh <command...>
#   CPUSPLIT_DB=<datname> CPUSPLIT_PGURL=<url of that database> tools/perf/cpusplit.sh --self-check
#
# Optional: CPUSPLIT_API_PID (default: the only `csl-api` process; refuses to guess if several),
#           CPUSPLIT_INTERVAL (poll period in s, default 0.2),
#           CPUSPLIT_DECOY_URL (self-check only; default CPUSPLIT_PGURL with the database
#           replaced by `postgres`).
#
# Method. PostgreSQL has no per-database CPU counter, so this polls /proc. A process counts as
# the database's when its process title (update_process_title, on by default on Linux) is a
# client backend or autovacuum worker of CPUSPLIT_DB, or a parallel worker whose leader is one.
# Each poll records utime+stime (/proc/<pid>/stat fields 14+15). Per pid, CPU = last seen -
# value at the start (0 for pids first seen after the start). Not counted: checkpointer, WAL
# writer, background writer and other shared server processes (printed separately as part of
# "all postgres"), and the CPU a backend uses after its last poll if it exits during the run
# (the count of such backends is printed; csl-api's pool keeps its connections, so this is
# normally 0). "all postgres" is every process of user postgres, i.e. the old, host-wide figure.
set -euo pipefail

die() {
  echo "cpusplit: $*" >&2
  exit 2
}

db=${CPUSPLIT_DB:-}
[[ -n $db ]] || die "set CPUSPLIT_DB to the benchmark database name"
interval=${CPUSPLIT_INTERVAL:-0.2}
hz=$(getconf CLK_TCK)

api_pid() {
  if [[ -n ${CPUSPLIT_API_PID:-} ]]; then
    echo "$CPUSPLIT_API_PID"
    return
  fi
  local pids
  mapfile -t pids < <(pgrep -x csl-api || true)
  ((${#pids[@]} <= 1)) || die "several csl-api processes (${pids[*]}); set CPUSPLIT_API_PID"
  echo "${pids[0]:-}"
}

ticks() { [[ -n $1 ]] && awk '{print $14+$15}' "/proc/$1/stat" 2>/dev/null || echo 0; }

# One poll: "<pid> <ticks> <1 if the pid belongs to $db else 0>" for every postgres process.
poll() {
  local mine pids
  mine=" $(ps -u postgres -o pid=,args= | awk -v db="$db" '
    {
      pid = $1
      if ($2 != "postgres:") next
      i = 3
      if ($i ~ /:$/) i++                        # cluster_name prefix, e.g. "16/main:"
      if ($i == "autovacuum" && $(i + 1) == "worker") { if ($(i + 2) == db) print pid; next }
      if ($i == "parallel" && $(i + 1) == "worker") { lead[pid] = $(i + 4); next }
      if ($(i + 1) == db) { print pid; own[pid] = 1 }
    }
    END { for (p in lead) if (lead[p] in own) print p }' | tr '\n' ' ')"
  mapfile -t pids < <(pgrep -u postgres || true)
  ((${#pids[@]})) || return 0
  for p in "${pids[@]}"; do cat "/proc/$p/stat" 2>/dev/null || true; done |
    awk -v mine="$mine" '{ print $1, $14 + $15, (index(mine, " " $1 " ") ? 1 : 0) }'
}

# Sets: r_api r_db r_all r_wall (seconds), r_seen r_exited (backend counts), and r_samples (the
# raw poll file) when CPUSPLIT_KEEP_SAMPLES is set.
measure() {
  local api a0 a1 w0 w1 samples poller rc
  api=$(api_pid)
  samples=$(mktemp)
  a0=$(ticks "$api")
  { echo "S"; poll; } > "$samples"
  w0=$(date +%s.%N)
  (while sleep "$interval"; do { echo "P"; poll; } >> "$samples"; done) &
  poller=$!
  rc=0
  "$@" || rc=$?
  kill "$poller" 2>/dev/null || true
  wait "$poller" 2>/dev/null || true
  { echo "P"; poll; } >> "$samples"
  w1=$(date +%s.%N)
  a1=$(ticks "$api")
  read -r r_db r_all r_seen r_exited < <(awk -v hz="$hz" '
    $1 == "S" { phase = "S"; next }
    $1 == "P" { phase = "P"; n++; next }
    {
      if (phase == "S") start[$1] = $2
      last[$1] = $2; lastpoll[$1] = n
      if ($3 == 1) db[$1] = 1
    }
    END {
      for (p in last) {
        d = last[p] - ((p in start) ? start[p] : 0)
        if (d < 0) d = 0                        # pid reused by a newer process
        all += d
        if (p in db) { dbt += d; seen++; if (lastpoll[p] < n) gone++ }
      }
      printf "%.2f %.2f %d %d\n", dbt / hz, all / hz, seen, gone
    }' "$samples")
  if [[ -n ${CPUSPLIT_KEEP_SAMPLES:-} ]]; then r_samples=$samples; else rm -f "$samples"; fi
  r_api=$(echo "(${a1:-0}-${a0:-0})/$hz" | bc -l)
  r_wall=$(echo "$w1-$w0" | bc -l)
  printf '# CPU during run: csl-api %.2f s (pid %s), postgres backends of db %s %.2f s (%d backends, %d exited mid-run), all postgres processes %.2f s, wall %.2f s\n' \
    "$r_api" "${api:-none}" "$db" "$r_db" "$r_seen" "$r_exited" "$r_all" "$r_wall"
  return "$rc"
}

self_check() {
  local url=${CPUSPLIT_PGURL:-} decoy title_pids sql_pids sleeper burn
  [[ -n $url ]] || die "--self-check needs CPUSPLIT_PGURL (a URL of database $db)"
  decoy=${CPUSPLIT_DECOY_URL:-${url%/*}/postgres}
  [[ $(psql "$url" -Atc 'select current_database()') == "$db" ]] ||
    die "CPUSPLIT_PGURL does not point at database $db"
  burn="set max_parallel_workers_per_gather = 0; select sum(x) from generate_series(1, 40000000) x"
  local fail=0

  # 1. The pids found from process titles are the pids pg_stat_activity lists for the database
  #    (compared twice at most: an autovacuum worker may start or stop between the two reads).
  psql "$url" -Atqc 'select pg_sleep(5)' >/dev/null &
  sleeper=$!
  sleep 1
  for attempt in 1 2; do
    title_pids=$(poll | awk '$3 == 1 {print $1}' | sort -n | tr '\n' ' ')
    sql_pids=$(psql "$decoy" -Atc "select pid from pg_stat_activity where datname = '$db' order by pid" | tr '\n' ' ')
    [[ $title_pids == "$sql_pids" ]] && break
    ((attempt == 2)) || sleep 1
  done
  wait "$sleeper"
  echo "self-check 1: title pids [${title_pids% }] vs pg_stat_activity pids [${sql_pids% }]"
  if [[ $title_pids != "$sql_pids" || -z $title_pids ]]; then
    echo "self-check 1: FAIL"
    fail=1
  else
    echo "self-check 1: ok"
  fi

  # 2. A CPU burn in $db is counted as $db's; a concurrent burn in another database is not.
  #    Checked per backend pid, so other activity in $db (e.g. autovacuum) does not matter.
  local tout dout tpid dpid decoy_job
  tout=$(mktemp)
  dout=$(mktemp)
  psql "$decoy" -Atq -c 'select pg_backend_pid()' -c "$burn" > "$dout" &
  decoy_job=$!
  CPUSPLIT_KEEP_SAMPLES=1 measure psql "$url" -Atq -c 'select pg_backend_pid()' -c "$burn" > "$tout"
  wait "$decoy_job"
  tpid=$(head -1 "$tout")
  dpid=$(head -1 "$dout")
  grep '^# CPU' "$tout" || true
  local per
  per=$(awk -v hz="$hz" -v t="$tpid" -v d="$dpid" '
    $1 == "S" { phase = "S"; next }
    $1 == "P" { phase = "P"; next }
    {
      if (phase == "S") start[$1] = $2
      last[$1] = $2
      if ($3 == 1) db[$1] = 1
    }
    END {
      printf "%.2f %d %.2f %d\n", (last[t] - start[t]) / hz, (t in db), (last[d] - start[d]) / hz, (d in db)
    }' "$r_samples")
  rm -f "$tout" "$dout" "$r_samples"
  local tcpu tin dcpu din
  read -r tcpu tin dcpu din <<< "$per"
  echo "self-check 2: target backend $tpid ${tcpu} s, counted as $db: $tin (expect 1); decoy backend $dpid ${dcpu} s, counted: $din (expect 0); db total $r_db s, all postgres $r_all s"
  if (($(echo "$tcpu >= 0.5 && $dcpu >= 0.5" | bc -l))) && ((tin == 1 && din == 0)); then
    echo "self-check 2: ok"
  else
    echo "self-check 2: FAIL"
    fail=1
  fi
  if ((fail != 0)); then
    echo "self-check: FAIL"
    exit 1
  fi
  echo "self-check: PASS"
}

[[ $# -gt 0 ]] || die "usage: CPUSPLIT_DB=<datname> $0 <command...> | --self-check"
if [[ $1 == "--self-check" ]]; then
  self_check
else
  measure "$@"
fi
