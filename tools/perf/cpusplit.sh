#!/bin/bash
# usage: cpusplit.sh <command...>
# Runs the command and prints the CPU seconds consumed meanwhile by the csl-api process and by all
# postgres processes (utime+stime from /proc, 100 ticks/s), plus wall time. Run on the same host.
api=$(pgrep -x csl-api | head -1)
ticks() { awk '{print $14+$15}' "/proc/$1/stat" 2>/dev/null; }
pgsum() { local t=0 v p; for p in $(pgrep -u postgres); do v=$(ticks "$p"); t=$((t + ${v:-0})); done; echo "$t"; }
a0=$(ticks "$api"); p0=$(pgsum); w0=$(date +%s.%N)
"$@"
a1=$(ticks "$api"); p1=$(pgsum); w1=$(date +%s.%N)
printf '# CPU during run: csl-api %.2f s, postgres (all processes) %.2f s, wall %.2f s\n' \
  "$(echo "($a1-$a0)/100" | bc -l)" "$(echo "($p1-$p0)/100" | bc -l)" "$(echo "$w1-$w0" | bc -l)"
