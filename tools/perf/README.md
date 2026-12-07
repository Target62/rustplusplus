# tools/perf

Standalone cargo workspace (not a member of the product workspace, so `cargo test --workspace` never builds it).
Linux-only load generators and benchmarks. Results and method: `BENCHMARKS.md` (2026-12-07 section).
Windows/GPU plan: `docs/perf/windows-benchmark-plan.md`.

```bash
export CARGO_TARGET_DIR=$PWD/target
cargo build --release --manifest-path tools/perf/Cargo.toml
B=$CARGO_TARGET_DIR/release
```

Run under `nice -n -5` on a quiet machine and record `uptime`; every tool prints host, loadavg and build profile.

## csl-capture
```bash
$B/capture_bench ring 60 60 150 330      # fps, Mbit/s, buffer_s, push_s (also 144, 240)
$B/capture_bench ring 60 60 150 330 vec  # 6th arg: arena (default, PacketArena as win/mf.rs) | vec (pre-T2.75)
$B/capture_bench ring 60 118.42 150 330 arena 0   # 7th arg: P-frame jitter (default 0.3 = +-30 %)
$B/capture_bench save 60 60 11           # fps, Mbit/s, runs (30/60/150 s clips; vec payloads)
OUT=/tmp/t281 tools/perf/scripts/ring_overhead_runs.sh   # T2.81: 8 profiles x {arena, vec} x 3 runs
python3 -I tools/perf/scripts/ring_overhead_summary.py /tmp/t281   # summary.txt + summary_table.md
```

## csl-audio
```bash
$B/audio_bench chain 120 5               # seconds, runs
$B/audio_bench parts 120
$B/audio_bench drift
cargo test --release -p csl-audio --lib four_hours -- --include-ignored   # 4 h sim, from the repo root
```

## csl-highlights
```bash
$B/highlights_bench 1500                 # matches per format
$B/highlights_bench mem 8v8 3            # one case per fresh process: format, rounds_to_win
```

## Recorder soak (dev-synthetic)
```bash
cargo build --release -p csl-capture --features dev-synthetic --bin csl-recorder
ffmpeg -f lavfi -i testsrc2=size=1920x1080:rate=144 -t 10 -c:v libx264 -b:v 52M -maxrate 52M -bufsize 52M \
  -bf 0 -g 288 -an -f h264 v144.h264
ffmpeg -f lavfi -i sine=frequency=440 -t 10 -c:a aac -b:a 160k -f adts a.aac
$B/recorder_run target/release/csl-recorder v144.h264 a.aac 144 600 5 150 2048
```

## csl-api (PostgreSQL 16)
```bash
pg_ctlcluster 16 main start
createdb csl_perf
cargo build --release -p csl-api --bin csl-api   # from the repo root, same CARGO_TARGET_DIR
# Start the server first: it applies the migrations at start (CSL_AUTO_MIGRATE defaults to true).
# Dummy R2 values only (nothing is uploaded; presign is local SigV4). The key is a throwaway.
env CSL_DATABASE_URL=postgres://postgres:postgres@localhost:5432/csl_perf \
    CSL_PUBLIC_BASE_URL=http://localhost:18722 CSL_BIND_ADDR=127.0.0.1:18722 \
    CSL_SECRET_KEY=$(openssl rand -hex 32) CSL_MAINT_SHA256_INTERVAL_S=0 \
    CSL_R2_ENDPOINT=http://127.0.0.1:9 CSL_R2_BUCKET=perf-dummy \
    CSL_R2_ACCESS_KEY_ID=perf-dummy CSL_R2_SECRET_ACCESS_KEY=perf-dummy \
    CSL_RL_PRESIGN_USER_PER_MIN=1000000 \
    nice -n -5 $B/csl-api > api.log 2>&1 &
# Telemetry only (T2.22 and T2.71 used --n 200, as T3.2 did):
#   CPUSPLIT_DB=csl_perf tools/perf/cpusplit.sh $B/api_load run --base http://127.0.0.1:18722 --seed seed.json --scenario telemetry --n 200
# seed ends with VACUUM ANALYZE (--no-vacuum: ANALYZE only, GIN pending lists left in place)
$B/api_load seed --db postgres://postgres:postgres@localhost:5432/csl_perf --out seed.json --clips 100000
$B/api_load run --base http://127.0.0.1:<port> --seed seed.json --scenario all
CPUSPLIT_DB=csl_perf tools/perf/cpusplit.sh <command>   # csl-api vs this DB's postgres backends, CPU s
CPUSPLIT_DB=csl_perf CPUSPLIT_PGURL=postgres://postgres:postgres@localhost:5432/csl_perf \
  tools/perf/cpusplit.sh --self-check                   # attribution check, prints PASS/FAIL
# cpusplit counts only backends (and autovacuum/parallel workers) of CPUSPLIT_DB, found by process
# title; shared server processes are not included ("all postgres" is printed for reference). It
# refuses to guess between several csl-api processes: set CPUSPLIT_API_PID.
```

Repeated runs (T2.71 P-RERUN; method and results in BENCHMARKS.md, raw outputs in
`tools/perf/results/2026-12-07-t271/`):
```bash
export PGPASSWORD=postgres OUT=<dir> DB=csl_perf_rerun
tools/perf/scripts/api_cycle.sh <n>        # fresh DB + csl-api + seed, telemetry and queue under cpusplit
tools/perf/scripts/queue_explain.sh <n>    # auto_explain (analyze, buffers) of the queue filters
python3 -I tools/perf/scripts/summarize_runs.py $OUT          # per-run, median, range
python3 -I tools/perf/scripts/queue_plans.py $OUT/explain_raw.log $OUT/queue_plans.txt
tools/perf/scripts/gin_pending.sh <tournament.sql> <team.sql> # no-match filters with/without GIN pending list
tools/perf/scripts/ui_idle_runs.sh         # H8: ui_bench idle 4 20, three runs
```
EXPLAIN plans: `ALTER DATABASE csl_perf SET session_preload_libraries='auto_explain'`, set
`auto_explain.log_min_duration=0`, `auto_explain.log_analyze=on`, run the scenarios, read the PG log;
undo with `ALTER DATABASE csl_perf RESET ALL`. Drop `csl_perf` afterwards.

## Desktop UI (headless Chromium proxy, not WebView2)
```bash
(cd apps/desktop && pnpm install && pnpm build)
NODE_PATH=/opt/node-tools/node_modules node tools/perf/ui_bench.mjs bundle
NODE_PATH=/opt/node-tools/node_modules node tools/perf/ui_bench.mjs coldstart 15
NODE_PATH=/opt/node-tools/node_modules node tools/perf/ui_bench.mjs idle 4 20   # needs the Vite dev server in fixture mode
```
