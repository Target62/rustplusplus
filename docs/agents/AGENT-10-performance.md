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

## 2026-12-07 - T2.22 record H1/H2/H5/H8, re-measure H1 and H5

Base `bd37e77`. Commits: `56bbbad` (harness compile fix), `6dbf8ce` (BENCHMARKS.md), `1adac0e` (tools/perf README). Nothing pushed.

### Tasks completed
* Recorded the 2026-12-07 measurements from other agents in BENCHMARKS.md (new section "T2.22"). Each keeps its method, load average and noise caveats, and is labelled "self-reported":
  * H1 telemetry ingest and H2 admin queue (AGENT-08a, T2.15).
  * H5 highlights state bounds (AGENT-04, T2.18).
  * H8 desktop idle animation CPU (AGENT-07, T2.13c).
* Re-measured H1 and H5 once on this branch with release builds and the `tools/perf` harness. Both runs are recorded side by side with Agent 04's and Agent 08's figures, including dates and load averages.
* Stated in BENCHMARKS.md, at the top of the section and in the status table, that the Windows FPS-impact target (< 3-5 % FPS loss, P-WIN) is **still unmeasured**, pending GPU hardware.
* Fixed `tools/perf/src/bin/capture_bench.rs`. It stopped compiling after 6bb60f1 added `EncodedPacket.sources`; synthetic packets now carry `SourceSet::EMPTY`. A one-run smoke test of `capture_bench save` ran end to end (n = 1; not recorded as a measurement).
* Withdrew my wrong T3.2 remark that quarantined clips reached the admin queue (Agent 08 showed otherwise).

### P-H items, for the lead to close in TASKS.md
| Item | Proposed status | Basis |
|---|---|---|
| P-H1 | Close. Improvement independently reproduced | My run: 5.6-12.0 k ev/s, 2.6-3.9× T3.2 pre-H1, csl-api CPU ~26 us/event (was ~129) |
| P-H2 | Close as self-reported | Not re-measured (out of scope). No "after" EXPLAIN in the report |
| P-H5 | Close. Reproduced | Snapshot sizes byte-identical, RSS within 0.2 KiB, throughput inside Agent 04's spread |
| P-H8 | Close for the Chromium proxy | WebView2 confirmation stays under F-36 |
| P-WIN | Stays ⛔ | No FPS, GPU or encoder number exists |

### Did the numbers reproduce?
* **H5: yes.**
  * `state_bounds` sizes are deterministic and byte-identical: 2,875 / 2,992 / 2,992 B and so on; scrim 638,262 B; unended match 2,597 B.
  * `highlights_bench mem`: 0.2 KiB/match after the end. RSS 17.3 / 28.0 / 64.8 KiB against Agent 04's 17.1 / 27.9 / 64.7.
  * 8v8 throughput: 226,993 / 188,080 / 179,555 ev/s against Agent 04's 177,685-246,540.
  * Load average was 8.2-9.0.
* **H1: the improvement reproduces; the absolute numbers do not, within Agent 08's range.**
  * My single run is 14-26 % below the lower of Agent 08's two "after" runs on every row: 1×1×500 5607 against 7591 ev/s; 4×4 9804 against 11343; 16×16×500 11956 against 14542; 16×16×100 10702 against 13405.
  * 1×1 p50 is 68.2 ms against 41-54.5 ms.
  * My load average was 9.9-12.2 against their 5-9. That is the likely cause, but this run does not prove it.
  * BENCHMARKS.md says to quote "~5.6-12 k ev/s, about 3× pre-H1", not the 20 k figure.

### Files created / modified
* Modified: `BENCHMARKS.md` (appended the T2.22 section; one-line withdrawal note on the T3.2 quarantine remark), `tools/perf/src/bin/capture_bench.rs`, `tools/perf/README.md` (explicit csl-api start command, cpusplit caveats), this report.

### Tests performed and results
* `cargo build --release --manifest-path tools/perf/Cargo.toml`: Finished. `cargo clippy --release --manifest-path tools/perf/Cargo.toml --all-targets -- -D warnings`: Finished, 0 warnings. `cargo fmt --manifest-path tools/perf/Cargo.toml --check`: clean. `cargo fmt --all --check`: clean.
* `cargo test -p csl-highlights --release --test state_bounds -- --ignored --nocapture`: `test result: ok. 2 passed; 0 failed`. `--test throughput -- --ignored`: `test result: ok. 1 passed` (×3).
* `api_load run --scenario telemetry --n 200`: 320 000 of 320 000 events accepted, every status 200.
* Not run: the workspace-wide clippy and test commands. No product code changed, and `tools/perf` is not a workspace member. Apps were not touched.
* Cleanup: the database `csl_perf_a10_t222` was dropped, my csl-api process was stopped, and `target/` was deleted.

### Outstanding issues
* H1 absolute throughput differs from Agent 08's. A re-run on a quiet host (loadavg < 2), with at least 3 runs per row, would settle it.
* H2 and H8 are self-reported only.
* `cpusplit.sh` sums every postgres process on the host, so the postgres CPU per event (≤ ~90 us) is an upper bound. It also takes the first `csl-api` process it finds (documented in the README).
* Ownership mismatch: AGENTS.md lists Agent 10's path as `tools/bench`, but the harness lives in `tools/perf` and the task brief names `tools/perf` and `docs/perf`. The lead may want to update AGENTS.md.
* P-WIN: no FPS-impact number exists.

### Dependencies on other agents
* Lead: close P-H1, P-H2, P-H5 and P-H8 in TASKS.md as proposed above. Keep P-WIN blocked. Fix the AGENTS.md path for Agent 10 (`tools/perf`, `docs/perf`).
* Agent 08 (optional): give n per row, timestamps and load average for future `api_load` runs, so their numbers can be compared within noise.
* Human with Windows hardware: run `docs/perf/windows-benchmark-plan.md` (P-WIN, F-36 / Q7).

### Recommended next steps
1. Re-run `api_load --scenario telemetry` and `--scenario queue` on a quiet host, at least 3 runs, with `auto_explain` on for queue, to replace the noisy H1 and H2 numbers.
2. Re-run `ui_bench.mjs idle` independently to confirm H8 in the proxy.
3. Make `cpusplit.sh` take the postgres backend PIDs of one database only (`pg_stat_activity` by `datname`).
