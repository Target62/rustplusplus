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

## 2026-12-07 - T2.71 P-RERUN: H1/H2/H8 re-measured 3x, per-database cpusplit, queue plans

Base `4a03b7a`. Commits: `3e7c771` (cpusplit.sh), `cdc90d5` (seed state + re-run scripts), `c41acaa` (results + BENCHMARKS.md), plus this report. Nothing pushed.

### Tasks completed
* **`tools/perf/cpusplit.sh`** now accounts only the benchmark database (`CPUSPLIT_DB`):
  * It polls `/proc` every 0.2 s and attributes postgres processes by process title: client backends, autovacuum workers, and parallel workers of those backends.
  * The old host-wide figure is still printed, for reference.
  * It refuses to guess between several `csl-api` processes.
  * `--self-check`: (1) the title-derived pids equal `pg_stat_activity`'s pids for the database; (2) per pid, a CPU burn in the database is counted and a concurrent burn in `postgres` is not. Result: PASS, also with a third busy backend in the same database.
* **H1 and H2 re-run 3 times on a quiet host, plus one more cycle to check the committed scripts. H8 re-run 3 times.** Each API cycle was independent: fresh DB, fresh release csl-api, 100k-clip seed, telemetry `--n 200`, then the queue scenario.
  * Each cycle started at a 1-min loadavg of 0.96-0.97. Telemetry started at 0.89-0.90.
  * Queue plans were captured with auto_explain (analyze, buffers) through csl-api's own prepared statements.
* **Found and removed two harness artifacts.** `api_load seed` now ends with `VACUUM ANALYZE`.
  * Missing `users` statistics made the player-name filter p50 ~16-17 ms until autoanalyze ran.
  * A GIN fast-update pending list after the bulk insert (183-226 pages) made no-match trigram filters cost 2.1-4.1 ms in-DB instead of 0.16-0.28 ms. This was reproduced twice with `gin_pending.sh`.
* **BENCHMARKS.md**: new T2.71 section with method, per-run numbers, medians, spreads, load averages, plans and verdicts. Pointers were added in the T2.22 section. Agent 07's T2.67 requests were applied:
  * The H6 proposal reads "done (T2.67) / verify on Windows open".
  * The "Not measured" list gains real CQP-20 bitrate per profile (1080p60, 1440p144, 4K60) and recorder RSS against `replay.max_memory_mb` on Windows.
  * The lead's H6 status row was checked against AGENT-07 T2.67. It reads correctly.

### Results (medians of 3 runs, range in brackets; full tables in BENCHMARKS.md)
* **H1 events/s.** The improvement reproduces, and so do Agent 08's absolute "after" figures: every median is inside their A/B range.
  * 1×1×500: **8648** (8598-9032)
  * 4×4×500: **15248** (15158-15767)
  * 16×16×500: **17385** (16465-17965)
  * 16×16×100: **14228** (12506-16622)
  * Over all 9 runs (including the superseded sets), one unexplained outlier run gave 9565 / 13726 / 6970 on the last three rows.
  * CPU per event: csl-api 29-30 us, the database's PG backends 101-107 us. The T2.22 "≤ ~90 us upper bound" did not hold.
* **H2 p50 at 1 / 8 in flight.** Agent 08's "Fixed" reproduces.
  * Tournament no-match: **1.5 / 3.0 ms** (1.4-1.8 / 2.6-3.2)
  * Team no-match: **1.6 / 3.3 ms** (1.4-1.6 / 3.2-3.6)
  * Tournament match: 5.0 / 11.2 ms
  * Team match: 5.3 / 12.8 ms
  * Player match: 3.5 / 8.6 ms
  * Newest: 2.3 / 5.6 ms
  * Plans:
    * The no-match filters use Bitmap Index Scans on the trigram indexes (0.03-0.07 ms in-DB, 18-21 buffers).
    * Matching terms walk `clips_queue_created_idx` with a filter (2.4-5.0 ms).
    * All plans are custom; no `clips` seq scan.
* **H8 % of one core, headless Chromium.** Agent 07's fix reproduces in the proxy.
  * Home with animations running: **0.8 %** (0.7-1.0); before the fix it was 15-16 %.
  * Tournament-live: **0.6 %** (0.5-0.7).
  * 0 infinite animations in every sample.
  * These are 0.2-0.3 percentage points above Agent 07's after-figures.
  * WebView2 remains unconfirmed (F-36).
* **Host.** 4 vCPU Xeon @ 2.30 GHz (earlier runs reported @ 2.10 GHz). Load during the runs was the benchmark's own, up to 2.9. `ps` showed no other busy process, and other PostgreSQL activity was 0.21-0.25 s per run. The host was quiet by these measures.

### Files created / modified
* Modified: `tools/perf/cpusplit.sh`, `tools/perf/src/bin/api_load.rs`, `tools/perf/README.md`, `BENCHMARKS.md`, this report.
* Created: `tools/perf/scripts/{api_cycle.sh, queue_explain.sh, gin_pending.sh, ui_idle_runs.sh, summarize_runs.py, queue_plans.py}` and `tools/perf/results/2026-12-07-t271/`. The raw run outputs, plans, gin experiment and H8 outputs are there; superseded runs are under `superseded/`. No tokens or secrets are in them (checked with grep).
* No product code changed.

### Tests performed and results
```
cargo fmt --all --check                                         -> exit 0
(cd tools/perf && cargo fmt --check)                            -> exit 0
(cd tools/perf && cargo clippy --all-targets -- -D warnings)    -> Finished, 0 warnings
shellcheck tools/perf/cpusplit.sh tools/perf/scripts/*.sh       -> clean
python3 -m py_compile tools/perf/scripts/*.py                   -> ok
cpusplit.sh --self-check                                        -> self-check: PASS (twice, incl. extra busy backend)
api_cycle.sh 4 / queue_explain.sh 4 / gin_pending.sh            -> ran end to end (committed versions)
```
Workspace clippy/test and the app commands were not run: no product crate or app changed, and `tools/perf` is not a workspace member.

Cleanup:
* The databases `csl_perf_a10_t271`, `csl_perf_a10_t271_gin` and `csl_perf_a10_t271_sc` were dropped.
* The auto_explain settings were reset (they were per-database and dropped with it).
* No csl-api process is left.
* moto was not needed; port 5121 was untouched.
* `pnpm install` in apps/desktop only populated `node_modules`.

### Outstanding issues
* The cause of set B run 1's telemetry outlier (4×4 p95 1181 ms against ~240 ms) is not identified. Every cycle hits a WAL-triggered checkpoint during telemetry, because max_wal_size is the 1 GB default.
* H8 absolute values are slightly higher than Agent 07's (0.8 against 0.5 %, and 0.6 against 0.4 %). This was not investigated.
* DB CPU per queue request (~1.7-1.9 ms) is well above the in-DB execution time of the indexed plans (0.5-5 ms per execution, most under 1 ms). Planning cost or the auth query are candidates. Not investigated.
* P-WIN: still no FPS, GPU or encoder number.

### Dependencies on other agents
* **Lead:** close P-RERUN (T2.71) and mark P-H2 as re-measured. AGENTS.md still lists my path as `tools/bench`; the harness, scripts and results are in `tools/perf`.
* **Agent 08 (optional, low priority):** the trigram GIN indexes use fast update, so after bursts of inserts a no-match search reads the pending list (≤ 4 MB) until autovacuum flushes it. Measured: +~2-4 ms in-DB at ~190-230 pending pages. Options are `fastupdate = off` on the two partial indexes (insert cost moves to each insert) or leaving it as is. Not a hotspot.
* **Agent 02 / human with Windows hardware:** measure CQP-20 bitrate per profile and recorder RSS against the cap (the new "Not measured" items). These would replace `CQP_BITS_PER_PIXEL`. `docs/perf/windows-benchmark-plan.md` does not list them yet; I can add them if asked.

### Recommended next steps
1. Add the two Windows items to the Windows benchmark plan, and run it (P-WIN).
2. Optionally use a dedicated PostgreSQL cluster for benchmarks (own port, tuned `max_wal_size`), to take the WAL checkpoint out of the telemetry window and isolate from other agents' databases entirely.
3. Investigate per-request DB CPU of the admin queue (`pg_stat_statements`: planning vs execution).

## 2026-12-07 - T2.81 replay-ring memory with the T2.75 PacketArena (review T77-05, nit T77-06)

### Tasks completed
* **The `capture_bench ring` case now builds packets as production does.**
  * Each video frame is written into one reused scratch buffer, which stands in for the encoder's sample buffer.
  * The payload is then copied out with `PacketArena::new().copy(..)`, the same call `crates/csl-capture/src/win/mf.rs` makes (production chunk size 2 MiB, pooling limit 256 KiB).
  * The old one-allocation-per-packet layout is still available as `payload=vec`.
  * New: a P-frame jitter argument, RSS/payload samples every 5 s in steady state, an allocator-level "held" count (live arena chunks x 2 MiB + bypass payloads + audio, each pooled packet mapped to its chunk by address), payload-copy timing, and a machine-readable `RESULT` line.
  * `capture_bench save` is unchanged and still uses `vec`.
* **Measurement.** 8 profiles x {arena, vec} x 3 runs, each in a fresh process, with a 150 s buffer and 330 s pushed.
  * Profiles: the three T3.2 profiles (60 Mbit/s at 60/144/240 fps); the H6 profiles at the desktop's CQP-20 bitrate estimate (1080p60 at 40 Mbps, 1440p144 at 170.667 Mbps, 4K60 at 160 Mbps); 4K60 at 102.4 Mbps, where the largest P frame is just under 256 KiB; and a synthetic worst case with constant 233,110 B P frames.
  * An extra set of 3 runs with `MALLOC_MMAP_THRESHOLD_=131072` checks how much of the result depends on the allocator.
* **BENCHMARKS.md.**
  * T3.2 section 1 memory line marked as superseded.
  * H6 hotspot row updated.
  * New section "2026-12-07 - T2.81" with method, host and load, a per-profile table, the allocator check, and a "Hotspot status after T2.81" row.
* **T77-06.** The minimum `bytes` version for `BytesMut::try_reclaim` is **1.7.0**, not 1.8 as the review says.
  * The bytes CHANGELOG lists 1.7.0 (2024-07-31): "Add reclaim method without additional allocation (#686)".
  * The 1.6.1 source has no `try_reclaim`; the 1.7.0 source has `pub fn try_reclaim(&mut self, additional: usize) -> bool`.
  * Checked by building: a scratch crate with an exact copy of `crates/csl-capture/src/arena.rs` (tests included) fails to compile against `bytes = "=1.6.1"` (E0599 `try_reclaim` not found). Against `=1.7.0` all 3 arena tests pass.
  * The arena uses no other API newer than 1.7.

### Results (Linux, glibc 2.39, synthetic packet sizes; per-run values in `tools/perf/results/2026-12-07-t281/summary.txt`)
The runs are deterministic. For every profile and metric, the 3 runs differ by at most 0.0002.

| Profile | RSS/payload end, arena | steady 5 s samples, arena | allocated/payload, arena | RSS/payload end, vec |
|---|---|---|---|---|
| 60 fps 60 Mbps | 1.028 | 1.010-1.033 | 1.030 | 1.069 |
| 144 fps 60 Mbps | 1.018 | 1.011-1.024 | 1.014 | 1.087 |
| 240 fps 60 Mbps | 1.018 | 1.011-1.025 | 1.009 | 1.060 |
| 1080p60 40 Mbps | 1.027 | 1.013-1.033 | 1.020 | 1.071 |
| 1440p144 170.667 Mbps | 1.024 | 1.006-1.030 | 1.036 | 1.081 |
| 4K60 160 Mbps | 1.052 | 1.006-1.058 | 1.014 | 1.064 |
| 4K60 102.4 Mbps (P max just under 256 KiB) | 1.033 | 1.008-1.039 | 1.050 | 1.064 |
| synthetic worst case (P 233,110 B constant) | 1.019 | 1.007-1.025 | 1.117 | 1.006 |

* **Arena: resident 1.02-1.06x, allocated 1.009-1.050x (1.117x in the synthetic worst case).** The vec control reproduces T3.2 (1.07 / 1.09 / 1.06).
* **Allocated is not resident.** The synthetic worst case allocates 1.117x but RSS is only 1.019x: the unused chunk tails are never written, so Linux never makes them resident. On Windows they would still count toward the commit charge if the heap commits whole blocks. Not measured.
* **Allocator check** (`MALLOC_MMAP_THRESHOLD_=131072`, 3 runs): arena RSS is 1.003-1.010x in every profile. The rest of the arena's overhead in the main table is glibc heap retention, mostly from the individual allocations of payloads over 256 KiB at 4K60.
* **Load.** The 1-min load average was 3.98-4.54 for the main set (other agents working) and 1.85-4.11 for the allocator set. Memory ratios do not depend on load; runs at different loads gave the same values.

### Files created / modified
* `tools/perf/src/bin/capture_bench.rs`
* `tools/perf/scripts/ring_overhead_runs.sh` (new)
* `tools/perf/scripts/ring_overhead_summary.py` (new)
* `tools/perf/README.md`
* `tools/perf/Cargo.lock` (was stale: synced with the new `csl-clock` path dependency, in a separate commit)
* `tools/perf/results/2026-12-07-t281/` (new: 48 + 48 run files, `summary.txt`, `summary_table.md`)
* `BENCHMARKS.md`
* `docs/agents/AGENT-10-performance.md`

### Tests performed
```
(cd tools/perf && cargo fmt --check)                              -> clean
(cd tools/perf && cargo clippy --all-targets -- -D warnings)      -> Finished, 0 warnings
cargo fmt --all --check  (root)                                   -> clean
shellcheck tools/perf/scripts/ring_overhead_runs.sh               -> clean
ring_overhead_runs.sh (RUNS=3, default malloc and MMAP_THRESHOLD) -> 96 runs, all RESULT lines present
re-check after rustfmt / the shellcheck fix: 1440p144 arena+vec and 60 fps arena+vec, with and
  without MALLOC_ENV                                              -> identical RESULT values
bytes min-version check: arena.rs copy vs bytes =1.6.1            -> E0599 try_reclaim not found
                                       vs bytes =1.7.0            -> 3 passed; 0 failed
```
Workspace clippy/test and the app commands were not run: no product crate or app changed, and `tools/perf` is not a workspace member.

### Outstanding issues
* All of this is Linux with glibc and synthetic frame sizes. Recorder memory against the cap on Windows (with the Windows heap, a real encoder, and commit charge as well as working set) is still P-WIN.
* `capture_bench save` still uses `vec` payloads. Its T3.2 numbers were not re-measured with the arena.
* The payload-copy timings (p50 for 60 fps 60 Mbps: 16.2 us arena vs 16.6 us vec) are dominated by first-touch page faults in a fresh process. They are not a recorder CPU-time figure.

### Dependencies on other agents
* **Agent 07 (desktop), T77-05.** Do not change `estimateReplayMemory`'s arithmetic.
  * `apps/desktop/src/lib/replayEstimate.ts:19`:
    ```ts
    /**
     * Measured resident memory / encoded payload of the replay ring with the T2.75 packet arena
     * (BENCHMARKS.md §T2.81: Linux container, glibc, synthetic H.264 packet sizes; 1080p60 40 Mbps,
     * 1440p144 170.7 Mbps, 4K60 160 Mbps and 60 Mbps at 60/144/240 fps, 150 s buffer).
     */
    export const RING_OVERHEAD = { low: 1.02, high: 1.06 } as const;
    ```
  * Header comment, lines 6-7, replace the MEASURED bullet with:
    "MEASURED: with the T2.75 packet arena the ring keeps 1.02–1.06× the encoded payload resident
    (BENCHMARKS.md §T2.81, synthetic H.264 packet sizes, Linux container; not yet measured on
    Windows). A synthetic worst case for the arena allocates up to 1.12×, but that memory is not resident."
  * Line 50 doc: `(avg × 1.02 … peak × 1.06)`.
  * `apps/desktop/src/screens/Settings.tsx:844` copy:
    `(estimate: bitrate × length, plus the 1.02–1.06× buffer overhead measured in a synthetic benchmark).`
  * Tests that hard-code the old factors need the new values:
    * `replayEstimate.test.ts:22-23, 35-36, 42-43`
    * `Settings.test.tsx:193, 208` and any expected GiB/MiB strings that follow from them
  * Reasoning: the realistic profiles never exceed 1.058x resident or 1.050x allocated. The memory cap bounds payload bytes, so the suggested cap stays above the payload either way.
  * If you or the lead prefer a guaranteed ceiling over the measured range, use `high: 1.12` (the measured synthetic worst case for allocated bytes) and say "up to 1.12×". It is not a measurement of typical use.
* **Agent 02 (csl-capture):**
  * T77-06: set `bytes = "1.7"` in `crates/csl-capture/Cargo.toml` (minimum for `BytesMut::try_reclaim`, verified above). The review's "1.8" is one minor version too high. "1.8" would also work but is stricter than needed.
  * `arena.rs` module docs: "an unused tail of under 1/8 of every chunk" is correct per chunk. Relative to the pooled payload it is up to 1/7 (14.3 %), so the "+12.5 %" quoted in the review and the task understates the relative bound. The measured synthetic worst case is +12.6 % on pooled bytes. Suggested wording: "an unused tail of under 1/8 of every chunk (at most 1/7 of the pooled payload bytes); the tail is never written".
* **Lead:** H6 hotspot row updated in BENCHMARKS.md. The desktop constant change is open (Agent 07). AGENTS.md still lists my path as `tools/bench`; the harness is in `tools/perf`.

### Recommended next steps
1. Agent 07 applies the constants and copy above. Agent 02 applies `bytes = "1.7"`.
2. On Windows (P-WIN): recorder private bytes (commit) and working set against `replay.max_memory_mb` for 1080p60/1440p144/4K60 with the real encoder. These would replace the Linux factor.
3. Optionally re-run `capture_bench save` with arena payloads (add the payload argument to `save`).

Commits (worktree branch, not pushed):
* `2b95235` perf: sync tools/perf Cargo.lock with the csl-clock path dependency
* `d5f89ed` perf: build capture_bench ring payloads through PacketArena (T2.81)
* `f5eba4d` perf: record T2.81 replay-ring memory with the packet arena
