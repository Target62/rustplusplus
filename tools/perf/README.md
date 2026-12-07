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
$B/capture_bench save 60 60 11           # fps, Mbit/s, runs (30/60/150 s clips)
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
createdb csl_perf                          # then start csl-api against it with the migrations applied,
                                           # CSL_MAINT_SHA256_INTERVAL_S=0, raised rate limits, dummy R2 endpoint
$B/api_load seed --db postgres://postgres:postgres@localhost:5432/csl_perf --out seed.json --clips 100000
$B/api_load run --base http://127.0.0.1:<port> --seed seed.json --scenario all
tools/perf/cpusplit.sh <command>           # csl-api vs postgres CPU seconds during a command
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
