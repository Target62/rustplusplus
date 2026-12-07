#!/bin/bash
# H8 re-run (T2.71): `ui_bench.mjs idle 4 20` three times, each started once the 1-min load
# average is below 1.0, with load averages logged. Headless Chromium proxy, not WebView2.
#
# usage: OUT=<dir> tools/perf/scripts/ui_idle_runs.sh
# Needs: (cd apps/desktop && pnpm install), Playwright + Chromium under /opt/node-tools.
set -euo pipefail
OUT=${OUT:?set OUT to an output directory}
WT=$(cd "$(dirname "$0")/../../.." && pwd)
la() { echo "# loadavg $(cut -d' ' -f1-3 /proc/loadavg) at $(date -u +%H:%M:%S) UTC ($1)"; }
for r in 1 2 3; do
  until awk '{exit !($1 < 1.0)}' /proc/loadavg; do sleep 5; done
  {
    la "before H8 run $r"
    (cd "$WT" && NODE_PATH=/opt/node-tools/node_modules nice -n -5 node tools/perf/ui_bench.mjs idle 4 20)
    la "after H8 run $r"
  } > "$OUT/h8_run$r.txt" 2>&1
done
