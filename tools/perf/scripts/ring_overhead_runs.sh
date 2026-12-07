#!/bin/bash
# T2.81 (review T77-05): replay-ring resident memory / payload with the production
# PacketArena (T2.75) and, for comparison, the pre-T2.75 one-Vec-per-packet layout.
# Every profile runs RUNS times per mode, modes interleaved, each run in a fresh process.
# Linux, glibc malloc, synthetic packet sizes (see capture_bench.rs and BENCHMARKS.md T2.81).
#
# usage: OUT=<dir> [RUNS=3] [MALLOC_ENV=...] tools/perf/scripts/ring_overhead_runs.sh
# Needs: CARGO_TARGET_DIR=$PWD/target cargo build --release --manifest-path tools/perf/Cargo.toml
set -euo pipefail
OUT=${OUT:?set OUT to an output directory}
RUNS=${RUNS:-3}
B=${CARGO_TARGET_DIR:-$(cd "$(dirname "$0")/../../.." && pwd)/target}/release
mkdir -p "$OUT"
read -ra MENV <<< "${MALLOC_ENV:-}"   # e.g. MALLOC_MMAP_THRESHOLD_=131072 (allocator check)
la() { echo "# loadavg $(cut -d' ' -f1-3 /proc/loadavg) at $(date -u +%H:%M:%S) UTC ($1)"; }

# name fps mbps jitter. 150 s buffer, 330 s pushed (as T3.2).
# 1080p60 / 1440p144 / 4K60 use the desktop's CQP-20 estimate (replayEstimate.ts:
# 40 Mbps x pixels x fps / 1080p60), which is an estimate, not an encoder measurement.
PROFILES=(
  "t32-60fps-60M 60 60 0.3"
  "t32-144fps-60M 144 60 0.3"
  "t32-240fps-60M 240 60 0.3"
  "1080p60-40M 60 40 0.3"
  "1440p144-170.667M 144 170.667 0.3"
  "4K60-160M 60 160 0.3"
  "4K60-P-near-256KiB-102.4M 60 102.4 0.3"
  "synthetic-worst-P-233110B 60 118.42 0"
)

for r in $(seq 1 "$RUNS"); do
  for p in "${PROFILES[@]}"; do
    read -r name fps mbps jit <<< "$p"
    for mode in arena vec; do
      f="$OUT/${name}_${mode}_run$r.txt"
      {
        la "before"
        env "${MENV[@]}" nice -n -5 "$B/capture_bench" ring "$fps" "$mbps" 150 330 "$mode" "$jit"
        la "after"
      } > "$f" 2>&1
      echo "$name $mode run$r: $(grep '^RESULT' "$f")"
    done
  done
done
