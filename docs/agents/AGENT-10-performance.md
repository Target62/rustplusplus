# AGENT-10 - Performance Optimization

## 2026-12-07 - T3.2 Linux benchmarks and Windows benchmark plan

### Tasks completed
* Built `tools/perf`, a standalone cargo workspace of reproducible benchmarks and load generators (not part of the product workspace).
* Measured and recorded in `BENCHMARKS.md` (section "2026-12-07 - T3.2"): csl-capture ring push/evict at 60/144/240 fps and memory, save-clip latency for 30/60/150 s at 60 Mbit/s, `remux_without_roles` throughput; csl-audio chain and resampler/mixer RTF, drift convergence, 4 h sim runtime; recorder soak (dev-synthetic, 144 fps, 10 min); csl-highlights throughput, latency and memory per live match; csl-api against PostgreSQL 16 (telemetry ingest, presign-parts, admin queue with 100k clips, EXPLAIN plans); desktop UI bundle size, cold-start parse time and idle CPU animations on/off (headless Chromium proxy, labelled as such).
* Wrote `docs/perf/windows-benchmark-plan.md` (plan only; every command marked untested; no Windows/GPU/FPS number claimed anywhere).
* Merged T2.9 (cedd244) before the API benchmarks and ran with `CSL_MAINT_SHA256_INTERVAL_S=0`; merged 8b3d55c afterwards.

### Files created / modified
* Created: `tools/perf/Cargo.toml`, `tools/perf/Cargo.lock`, `tools/perf/README.md`, `tools/perf/cpusplit.sh`, `tools/perf/ui_bench.mjs`, `tools/perf/src/lib.rs`, `tools/perf/src/bin/{capture_bench,audio_bench,highlights_bench,recorder_run,api_load}.rs`, `docs/perf/windows-benchmark-plan.md`, this report.
* Modified: `BENCHMARKS.md` (appended a dated section only).
* No product source was modified.

### Tests performed and results
Headline numbers (full tables, machine, method and sample counts are in BENCHMARKS.md; host was a shared 4 vCPU Xeon at loadavg 10-22, runs under `nice -n -5`):
* Ring: video P push p50 ~30-40 ns, p99 ~2 us, p99.9 6-100 us; RSS 1.06-1.09x payload at 150 s / 60 Mbit/s.
* Save 150 s clip (1147 MB): p50 2.1 s to file; `remux_without_roles` 0.56-0.65 GB/s.
* Audio chain, 3 sources 48 kHz: RTF 0.0095, tick p99 162 us; drift < 5 ppm after 31-35 s; 4 h sim 164.56 s.
* Recorder soak 600 s at 144 fps: CPU p50 0.8 %, RSS flat 136 MiB, 0 dropped frames, no leak signal (zero-copy caveat in BENCHMARKS.md).
* Highlights 8v8: 210 k events/s, ingest p99 18.3 us, 16-64 KiB RSS per live match.
* API: presign-parts p95 2.9 ms (1 in flight) / 3.0 ms (8); admin queue 100k clips p95 ~3-7 ms indexed; telemetry 500-event batches 2.2-3.3 k events/s, p50 200 ms on one server.
* UI proxy: JS 372 KiB raw / 112 KiB gzip; DCL p50 114 ms; idle CPU home 15.0 % animated vs 0.0 % paused.

Verification commands (this worktree, after merging 8b3d55c):
```
cargo fmt --all --check                                   -> exit 0
cargo clippy --workspace --all-targets -- -D warnings     -> Finished, exit 0
cargo test --workspace                                    -> see the final summary lines below
```
`tools/perf` itself is separately fmt/clippy clean (`cargo clippy --manifest-path tools/perf/Cargo.toml --all-targets -- -D warnings`).

Test run summary: the first `cargo test --workspace` stopped at one failure, `csl-capture engine::tests::audio_pipeline_end_to_end_alignment` ("Mix": end 3.007 vs video 2.966667; a wall-clock-sensitive test, host loadavg ~16). It passed when re-run alone (`1 passed`). The re-run `cargo test --workspace --no-fail-fast` finished with `test exit 0` and 54 `test result: ok` lines, 0 failures. Flag for Agent 02/12: that test is flaky under heavy CPU load.

### Outstanding issues (hotspots, with owners; details and numbers in BENCHMARKS.md)
* H1 (Agent 08): telemetry persistence is row-by-row SQL, ~6 statements per event, 500-event batch p50 200 ms; propose a set-based persist.
* H2 (Agent 08, Agent 09): admin queue tournament/team ILIKE filters seq-scan `clips` (78-565 ms); propose pg_trgm GIN indexes or prefix match.
* H3 (Agent 08): auth runs a 3-table join per request; optional short-TTL cache. Low priority.
* H4 (Agent 02): add a per-frame encode latency histogram to `RecorderStatus`.
* H5 (Agent 04): confirm ended-match state is pruned (63 KiB retained at 50 rounds).
* H6 (Agent 07 / Agent 02): the replay cap needs sizing guidance for 1440p144 and 4K60.
* H8 (Agent 07): three infinite CSS animations on the home screen cost 15 % of a core in software-GL Chromium; confirm the motion gate in WebView2 (F-36).
* Not measured: sha256 verifier throughput vs moto (optional item, no time); AAC encode cost; real-network upload throughput; any Windows/GPU/NVENC/AMF/QSV behaviour.
* Observation outside my scope: the admin queue does not filter quarantined clips (Agent 08).
* Measurements ran on a loaded shared host; tails (p99.9, max) contain scheduler pre-emption. Re-run on a quiet machine before quoting tails externally.

### Dependencies on other agents
* Agent 02: per-frame encoder latency histogram in `RecorderStatus` (needed by the Windows plan question on encoder latency).
* Agent 07: confirm the U5 covered-window state and the motion gate in the real Tauri/WebView2 window (F-36); replay-cap sizing UI.
* Agent 08: H1, H2, H3. Agent 09: filter semantics for H2. Agent 04: H5.
* Someone with Windows hardware (NVIDIA, AMD, Intel) to run the plan.

### Recommended next steps
1. Run `docs/perf/windows-benchmark-plan.md` on the hardware matrix; this is the only way to get FPS-impact, GPU and encoder-latency numbers.
2. Land H1 and H2, then re-run `api_load` (`tools/perf/README.md`) and compare against the recorded numbers.
3. Measure the sha256 verifier throughput against a local S3 emulator (emulator-only entry).
4. Re-run the suite on a quiet host and replace the tail figures.
