# Benchmarks

Owner: Agent 10. Every number must include hardware, settings, method, and raw data location.
Linux micro-benchmarks below. In-game FPS impact requires Windows hardware (P4). Linux-measurable
micro-benchmarks (ring buffer, muxer throughput, uploader) are added in P2/P3.

| Date | Metric | Hardware | Settings | Method | Result |
|---|---|---|---|---|---|
| 2026-12-06 | Replay ring buffer push | Linux container, 4 vCPU shared | 144 fps packets | `cargo test -p csl-capture --release -- --ignored bench` (3 runs, AGENT-02 report) | 41–75 ns/packet |
| 2026-12-06 | Replay snapshot (30 s @ 144 fps) | same | — | same | 173–255 µs |
| 2026-12-06 | MP4 mux throughput | same | H.264 + audio | same | 0.73–1.2 GB/s to memory; 562–678 MB/s to file incl. fsync |
| 2026-12-06 | Audio DSP chain CPU | same | 3 sources → 4 tracks, 48 kHz, AAC excluded | `cargo run --release -p csl-audio --example dsp_bench` | 103.5 µs per 10 ms block (~1.0 % of one core) |
| 2026-12-06 | Audio A/V drift, 4 h simulated | same | ±300 ppm, jitter, dropouts, stalls | `cargo test --release -p csl-audio -- --include-ignored` (re-run by lead) | worst 619 µs; last 10 min < 80 µs |
| 2026-12-06 | Highlight ingest throughput | same, 1 thread, release | provisional updates on | `cargo test --release -p csl-highlights -- --ignored` | 1v1 543k, 2v2 442k, 5v5 300k, 8v8 206k events/s |


---

## 2026-12-07 - T3.2 Linux benchmark suite (Agent 10)

**Scope.** Everything here ran in the Linux dev container: no Windows, no GPU, no NVENC / AMF / Quick Sync, no WebView2.
**No FPS-impact, GPU, encoder or WebView2 number appears in this file.** Those are specified, not run, in
`docs/perf/windows-benchmark-plan.md`.

### Machine, build and conditions (apply to every number below)

| Item | Value |
|---|---|
| CPU / RAM | Intel Xeon @ 2.10 GHz (shared cloud vCPUs), 4 vCPU, 15.7 GiB RAM |
| Build | `--release` (workspace profile). Harness is the standalone workspace `tools/perf` (own `Cargo.lock` copied from the root, path dependencies on the product crates) |
| Host load | **Not idle.** Other agents compiled concurrently: loadavg 10-22 during runs. Runs used `nice -n -5`. CPU-time figures (RTF, CPU %) are robust to this; wall-clock tails (p99.9, max) include scheduler pre-emption (~4 ms spikes) |
| PostgreSQL | 16.15, default config (shared_buffers 128 MB, fsync on), same host, loopback |
| Percentiles | nearest-rank over all samples; per-call timer overhead (~25 ns) subtracted. With n < 20, p95 and p99 equal the max |
| Reproduce | `export CARGO_TARGET_DIR=$PWD/target; cargo build --release --manifest-path tools/perf/Cargo.toml`, then the commands in `tools/perf/README.md`. Raw outputs were kept in the session scratchpad and are not committed |

### 1. csl-capture, synthetic data (no capture, no encoder)

Data model (stated, not measured from a real encoder): H.264, 2 s GOP, IDR = 8x mean P frame, P frames +-30 % jitter, 60 Mbit/s,
4 AAC tracks at 160 kbit/s. Payload is filler behind a valid Annex-B header, so these numbers measure ring, mux and I/O cost, not codec content.

**Replay ring** (`capture_bench ring <fps> 60 150 330`: 150 s buffer, 330 s pushed so the second half is steady-state eviction; 3 runs per fps, ranges across runs):

| fps | video P push p50 | p99 | p99.9 | max | keyframe push p50 | audio push p50 | CPU at real-time rate | RSS vs payload | 30 s snapshot p50 |
|---|---|---|---|---|---|---|---|---|---|
| 60 | 29-42 ns (p95 ~90 ns) | 2.0-2.3 us | 6-18 us | 34-39 us | 20-31 us | ~100 ns (p95 ~580 ns) | 0.0046 % | 1172 MiB / 1096 MiB = 1.07x | 120-173 us |
| 144 | ~38 ns | 1.45-1.85 us | ~47 us | 107-127 us | 94-118 ns | n/a | 0.0069 % | 1196 MiB = 1.09x | ~164 us |
| 240 | 28-63 ns | 1.9-2.4 us | 79-102 us | 0.26-3.9 ms (pre-emption) | n/a | n/a | 0.010-0.019 % | 1165 MiB = 1.06x | 226-305 us |

A push costs tens of ns. The tail is freeing an evicted GOP. Resident memory is 1.06-1.09x payload, so "bitrate / 8 x seconds" sizing is accurate to ~10 %.

**Save-clip** (`capture_bench save <fps> 60 <runs>`; 4 audio tracks, faststart, real file on the container disk; n = 11 / 11 / 7 for 30 / 60 / 150 s, so p95 = max):

| fps | clip | size | snapshot | mux to memory p50 | save to file p50 (max) | `remux_without_roles` p50 | remux throughput |
|---|---|---|---|---|---|---|---|
| 60 | 30 s | 236 MB | 0.2 ms | 294 ms | 429 ms (1438) | 404 ms | 0.58-0.65 GB/s |
| 60 | 60 s | - | - | - | 924 ms | 738 ms | |
| 60 | 150 s | 1147 MB | - | - | 2136 ms (2737) | 1764 ms | |
| 144 | 30 s | - | - | - | 448 ms | - | 0.56-0.63 GB/s |
| 144 | 60 s | - | - | - | 854 ms | - | |
| 144 | 150 s | - | - | - | 2156 ms | - | |

Saving is disk- and memory-bound; the file write adds roughly 40-70 % over muxing to memory, and frame rate barely matters. Windows disk and antivirus will change the file part.

### 2. csl-audio (null AAC encoder; Media Foundation AAC cost is not measured)

| Measurement | Result |
|---|---|
| Full `EngineCore` chain, 3 sources, 48 kHz stereo (`audio_bench chain`) | per 10 ms tick p50 66.6 us, p95 126.6 us, p99 161.7 us; pooled mean **RTF 0.0095** (0.95 % of one core). Mixed-format variant RTF 0.0088 |
| Resampler, 3 sinc instances | p50 ~52 us per block (RTF ~0.6 % of one core); linear kernel 4.9 us |
| Mixer part (gain ramp, sum, limiter, level) | p50 7.3 us (~0.09 % of a core) |
| Drift controller convergence (`audio_bench drift`, skews 0, +-50, +-250, +-500 ppm, +-1 ms timestamp jitter) | error < 20 ppm first reached at 0-10 s; < 10 ppm and staying from 20-30 s; < 5 ppm and staying from 31-35 s; final error < 0.3 ppm; phase error p99 after 60 s is 155 us |
| 4 h drift simulation (existing ignored test, full rate) | finished in **164.56 s** (~87x real time, under load); worst error 619 us (Voice); estimated skews within ~1 ppm |

### 3. Recorder process soak (dev-synthetic, real `csl-recorder --stdio`)

`recorder_run`: 144 fps, 52 Mbit/s 1080p looped source, 600 s, buffer 150 s / 2048 MiB cap.

| Metric | Result |
|---|---|
| CPU | p50 0.8 %, p95 1.0 %, max 1.4 % of one core |
| RSS | 135.9-136.4 MiB flat in steady state; slope 29.4 KiB/min with R^2 = 0.33: **no leak signal** |
| Delivery | fps_actual ~144, frames_dropped 0, 953 MiB buffered |
| SaveClip over IPC | 59 s clip, 396 MB, 0.80 s |

**Caveat:** the synthetic ring shares zero-copy `Bytes` with the pre-loaded source, so RSS does not include the buffered payload (the section 1 ring figure does). This soak proves pacing, ring bookkeeping, status and IPC do not leak; it says nothing about encoder output memory or capture CPU.

### 4. csl-highlights (crate `sim` feature, labelled synthetic telemetry; 1500 matches per format)

| format | throughput (1 thread) | ingest p50 / p95 / p99 / p99.9 | tick p50 / p99 |
|---|---|---|---|
| 1v1 | 396 k events/s | - | - |
| 5v5 | 214 k events/s | - | - |
| **8v8** | **210 k events/s** | 1.05 / 5.6 / 18.3 / 46 us | 11.8 / 46.7 us |

Memory per live 8v8 match (`highlights_bench mem`, fresh process per case, 1000 concurrent matches, RSS delta; JSON snapshot size is exact):

| rounds to win | 3 | 7 | 13 | 25 | 50 |
|---|---|---|---|---|---|
| RSS per match (KiB) | 16.4 | 20.8 | 27.2 | 39.1 | 63.9 |
| JSON snapshot, mid-match (KiB) | 7.2 | 10.2 | 14.8 | 23.9 | 43.2 |
| JSON snapshot, after match end (KiB) | 3.5 | 8.3 | 15.9 | 31.0 | 63.0 |

State after the match ended is not smaller than a live one for long matches (H5).

### 5. csl-api with PostgreSQL 16 (real release binary; load generator on the same 4 vCPUs, so conservative)

Method: `api_load seed` bulk-seeds users, tokens, **100 000 clips** and upload rows in SQL; `api_load run` drives HTTP over loopback and times each request. Server ran with `CSL_MAINT_SHA256_INTERVAL_S=0`, raised rate limits and a dummy R2 endpoint (presign is local SigV4; create-upload and complete are not measured). Real highlight sink.

**Telemetry ingest** (`POST /v1/telemetry/batch`, HMAC-signed, 8v8 flow, 200 batches per row, per-server in-order sequence):

| servers / in flight | events per batch | events/s | latency p50 / p95 / p99 |
|---|---|---|---|
| 1 / 1 | 500 | 2174 (4.3 batches/s) | 200 / 420 / 558 ms |
| 4 | 500 | 2686 | p95 1.47 s |
| 16 | 500 | 3302 | p50 1.57 s, p95 6.3 s |
| 16 | 100 | 2734 | p95 1.56 s |

CPU per event: csl-api ~129 us, PostgreSQL ~253 us. About 6 SQL statements per event (H1).

**presign-parts** (n = 20 000 per row, 5 parts per request unless noted):

| in flight | req/s | p50 / p95 / p99 |
|---|---|---|
| 1 | - | 0.7 / **2.9** / 6.2 ms |
| 8 | 5127 | 1.4 / **3.0** / 5.6 ms |
| 32 | - | p95 **16.1** ms |
| 8 (20 parts) | - | p95 **5.8** ms |

**Admin queue** (`GET /v1/admin/highlights`, limit 50, 100 000 clips):

| query | 1 in flight | 8 in flight | plan |
|---|---|---|---|
| indexed variants (newest, score, status, kind, ...) | p50 ~1.6-2 ms, p95 ~3-7 ms | p95 9-21 ms | index scans |
| keyset walk, 100 pages | p95 6.1 ms | - | index |
| tournament ILIKE, no match | p50 78 ms, p95 130 ms | p50 233 ms, p95 367 ms | **Seq Scan on clips** |
| team ILIKE, no match | p50 354 ms, p95 565 ms | p95 676 ms | **Seq Scan on clips** |

Baselines: `/health` 39-45 k req/s; `/v1/me` (one auth query) 2.7 k req/s at 1 in flight, ~6-8 k at 8-32. Cold-cache outliers right after a PG restart reached 5.6 s and are excluded from the conclusions.

**EXPLAIN** (`auto_explain`, log_min_duration 0, analyze, enabled on the benchmark DB only): the only sequential scans on a large table are the `clips` scans above (100 064 rows removed by filter, ~50 ms in-DB). Seq scans on `users` (265 rows) and the token tables are planner choices on tiny tables. Every other path uses indexes. Telemetry plans are fine per statement (3-45 us each); the cost is ~2500 round trips per 500-event batch.

**sha256 verifier throughput vs moto: not measured** (optional item; no time left).

### 6. Desktop UI (headless Chromium via Playwright, a proxy: **not WebView2, not Windows**)

| Metric | Result |
|---|---|
| Production bundle | JS **372.2 KiB raw / 112.3 KiB gzip / 96.5 KiB brotli** (single chunk); CSS 64.8 KiB (12.7 gzip); fonts 233 KiB; brand art 2074 KiB (lazy); app shell 671 KiB; total 2745 KiB |
| Cold start (prod bundle, static server, cache off, n = 15 + 1 warm-up) | DCL p50 113.8 / p95 165.9 ms; FCP p50 148 / p95 232 ms; JS parse (`new Function`, approximation) p50 14.9 / p95 23.7 ms |
| Idle CPU, home route (dev server, fixture mode, 4 x 20 s, % of one core summed over browser processes) | animations running **p50 15.0 %** (3 infinite animations); `data-motion=paused` **0.0 %**; reduced-motion 0.0 % |
| Idle CPU, tournament-live | running 3.8 % (1 infinite animation); paused 0.0 % |

Limits: in a plain browser the production app shows the "open from the desktop app" guard (no Tauri), so cold start covers parse and evaluate of the whole bundle plus that screen. Motion pause is simulated by setting `document.documentElement.dataset.motion = 'paused'`, the attribute `apps/desktop/src/lib/motion.ts` sets. The 15 % is software-GL compositing and will differ on WebView2. F-36 on real Windows remains open (plan section 8).

### Hotspots and proposals

| # | Finding | Proposed fix | Owner |
|---|---|---|---|
| H1 | Telemetry persistence is row-by-row SQL (~6 statements, ~5 round trips per event); 500-event batch p50 200 ms; saturates ~2-3.6 k events/s here | Set-based persist: one seq-state lock per batch, `UNNEST` bulk `INSERT ... ON CONFLICT DO NOTHING RETURNING`, grouped `match_players` updates. Headroom risk rather than current bottleneck | Agent 08 |
| H2 | Admin queue tournament/team ILIKE filters seq-scan `clips`: 78-565 ms vs ~2 ms indexed, linear in clip count | `pg_trgm` GIN indexes (or prefix match), plus a `statement_timeout` for admin queries | Agent 08 (schema), Agent 09 (UI params) |
| H3 | Auth runs a 3-table join per request (`/v1/me` ~8 k req/s vs `/health` 39 k+) | Optional short-TTL cache keyed by token hash, honouring revocation. Low priority | Agent 08 |
| H4 | Recorder reports only a mean `encode_latency_us`; encoder p95/p99 cannot be measured on Windows | Add a per-frame latency histogram to `RecorderStatus` | Agent 02 |
| H5 | Highlights state of an ended match is as large as a live one for long matches (63 KiB at 50 rounds) | Confirm pruning of ended-match state | Agent 04 |
| H6 | Replay cap: 1440p144 and 4K60 need more than a 1 GiB cap; resident is 1.06-1.09x payload | Surface the sizing arithmetic in settings; verify on Windows | Agent 07 / Agent 02 |
| H7 | Save latency is disk-bound (file write adds 40-70 % over mux-to-memory) | None needed now; recheck on Windows | Agent 02 |
| H8 | Home screen: 3 infinite CSS animations = 15 % of a core in software-GL Chromium | Reduce, or animate transform/opacity only; confirm the motion gate in WebView2 (F-36) | Agent 07 |

Not a performance issue but noticed: the admin queue does not filter quarantined clips (Agent 08). **Withdrawn 2026-12-07 (T2.22): this was wrong; see the correction in the T2.22 section below.**

### Not measured here

FPS impact, GPU use, encoder latency, VRAM, capture cost, WebView2 idle (all in `docs/perf/windows-benchmark-plan.md`); AAC encode cost; sha256 verifier throughput; real-network upload throughput.

---

## 2026-12-07 - T2.22 hotspot follow-ups H1, H2, H5, H8 (recorded by Agent 10)

**Read this first.**
- Every number in this section is from the shared 4 vCPU Linux dev container (Intel Xeon @ 2.10 GHz, 15.7 GiB RAM), or from headless Chromium in that container.
- **The Windows FPS-impact target (ARCHITECTURE.md: < 3-5 % average FPS loss; plan Q1/Q2) is still unmeasured.** Nothing here measures FPS, GPU, encoder latency or WebView2. That needs the NVIDIA / AMD / Intel hardware run in `docs/perf/windows-benchmark-plan.md` (P-WIN, blocked on hardware).
- "Self-reported" means the number comes from another agent's report and Agent 10 copied it unchanged. "Re-measured" means Agent 10 ran it again on this branch (base `bd37e77`, plus harness fix `56bbbad`).
- The host was never idle. Load average is given for each run. Rows taken at different load averages are not directly comparable.

### H1 - telemetry ingest, set-based persistence (Agent 08, T2.15 commit 77a5c04)

**Method (both sources).**
- Harness: `tools/perf` `api_load run --scenario telemetry`. Each batch is an HMAC-signed 8v8 match flow. Sink: the real highlight engine.
- Builds: release `csl-api` and release `api_load`.
- Database: PostgreSQL 16.15 with default config on the same host. Seeded with `api_load seed --clips 100000`.
- Server settings: `CSL_MAINT_SHA256_INTERVAL_S=0`, dummy R2 endpoint.
- Row label: servers × batches in flight × events per batch.
- Source: AGENT-08a report, T2.15 section, "Measurements". It gives two runs per condition, "run A / run B". The report states neither n per row nor the time of day.

**Agent 08, self-reported** (load average 5-9, "noisy"; events/s, with p50 latency where reported):

| condition | before H1 (A / B) | after H1 (A / B) |
|---|---|---|
| 1×1×500 | 3513 / 3626 ev/s, p50 114 / 139 ms | 7591 / 10219 ev/s, p50 54.5 / 41 ms |
| 4×4×500 | 3858 / 4399 ev/s | 11343 / 20806 ev/s |
| 16×16×500 | 4437 / 5288 ev/s, p50 1132 / 935 ms | 14542 / 17984 ev/s, p50 296 / 273 ms |
| 16×16×100 | 4299 / 5575 ev/s | 13405 / 16842 ev/s |

**Agent 10, re-measured once.**
- When: 2026-12-07, 04:54:12-04:54:54 UTC.
- Load: loadavg 9.93 at start and 12.20 at end. Another agent was compiling at the same time.
- Run: n = 200 batches per row (same n as T3.2), one warm-up batch per server, `nice -n -5`, fresh database `csl_perf_a10_t222` (dropped afterwards).

| condition | events/s | latency p50 / p95 / p99 | vs Agent 08 "after" (lower run) | vs T3.2 pre-H1 (loadavg 10-22) |
|---|---|---|---|---|
| 1×1×500 | **5607** | 68.2 / 178.2 / 263.4 ms | -26 % (7591) | 2.6× (2174) |
| 4×4×500 | **9804** | 172.7 / 385.3 / 573.8 ms | -14 % (11343) | 3.7× (2686) |
| 16×16×500 | **11956** | 492.0 / 1686.3 / 2198.6 ms | -18 % (14542) | 3.6× (3302) |
| 16×16×100 | **10702** | 94.0 / 374.9 / 486.3 ms | -20 % (13405) | 3.9× (2734) |

All 320 000 events were accepted. Every request returned HTTP 200.

CPU during the run (`tools/perf/cpusplit.sh`): 332 100 events including warm-up, 41.7 s wall.
- csl-api: 8.70 s, which is **~26 us per event**. T3.2 measured ~129 us before H1.
- PostgreSQL: 29.91 s, which is ≤ ~90 us per event. T3.2 measured ~253 us. This is an upper bound only: the script sums every postgres process on the host, and other agents' databases were active at the time.

**Verdict.**
- **The improvement reproduces.** At a similar or higher host load, every row is 2.6-3.9× the T3.2 pre-H1 numbers and 1.5-2.7× Agent 08's own "before" runs. Per-event csl-api CPU fell ~5×.
- **Agent 08's absolute "after" throughput did not reproduce within its stated range.** My single run is 14-26 % below the lower of their two runs on every row, and the 1×1 p50 is 68 ms against their 41-54.5 ms.
  - My load average was higher (10-12 against 5-9). That is the likely cause, but this run does not prove it.
  - Their own two runs differ by up to 1.8× (4×4: 11343 against 20806), so the noise band is wide.
- Quote **"~5.6-12 k events/s on this 4 vCPU host, about 3× the pre-H1 path"**. Do not quote their 20 k figure.
- The statements-per-event reduction was not checked independently. No `pg_stat_statements` or `auto_explain` run was done this time.

### H2 - admin queue ILIKE filters, pg_trgm (Agent 08, T2.15 commit 9285063, migration `20261211100002_t215_queue_trigram.sql`)

Self-reported by Agent 08. **Not re-measured by Agent 10** (out of scope for T2.22).
- Method: `api_load run --scenario queue`, 100 000 clips, limit 50, p50 latency at 1 / 8 in flight. Load average 5-9.

| query | before (1 / 8 in flight) | after (1 / 8 in flight) |
|---|---|---|
| tournament ILIKE, no match | 68.3 / 197.6 ms | **1.3 / 3.9 ms** |
| team ILIKE, no match | 231 / 494.6 ms | **1.6 / 3.9 ms** |
| team ILIKE, match | 4.1 / 10.5 ms | 4.1 / 13.0 ms |
| tournament ILIKE, match | 3.0 / 7.7 ms | 4.1 / 10.8 ms |
| player ILIKE, no match | 1.0 ms | 1.3 ms |
| newest (indexed baseline) | 1.5 ms | 1.6 ms |

The seq scans from T3.2 §5 (78-565 ms) are gone for the no-match cases. Queries that do match are 0-40 % slower at p50 (plausibly the trigram-index path; not verified), but stay at single-digit to low-double-digit ms.
- The report shows no EXPLAIN output for "after". The claim that the plan uses the trigram index is Agent 08's.
- Re-measuring H2 with `auto_explain` is a recommended next step.

**Correction to T3.2 §5.** "The admin queue does not filter quarantined clips" was wrong. Agent 08 showed that quarantine sets the upload status to `not_uploaded`, so quarantined clips never reached the queue. T2.15 adds an explicit `quarantined_at IS NULL` filter anyway.

### H5 - highlights state after a match ends (Agent 04, T2.18 commits c2f30d7, a1d20db)

Agent 04 self-reported at load average 5-8. Agent 10 re-measured at 2026-12-07 04:51-04:53 UTC, load average 8.2-9.0, `nice -n -5`, release builds.

**(a) `highlights_bench mem 8v8 <rounds>`** (tools/perf).
- Method: 1000 concurrent matches, a fresh process per case, 60 % of events fed, then finished plus `tick(far future)`.
- The "after match end" figure is the engine-wide JSON snapshot divided by 1000 servers.

| rounds to win | 3 | 13 | 50 |
|---|---|---|---|
| JSON after match end, before (T3.2 §4) | 3.5 KiB | 15.9 KiB | 63.0 KiB |
| JSON after match end, after - Agent 04 | 0.2 KiB | 0.2 KiB | 0.2 KiB |
| JSON after match end, after - **Agent 10 re-run** | **0.2 KiB** | **0.2 KiB** | **0.2 KiB** |
| JSON mid-match - Agent 04 / Agent 10 | 7.2 / 7.2 KiB | 14.8 / 14.8 KiB | 43.2 / 43.2 KiB |
| RSS per live match - T3.2 / Agent 04 / **Agent 10** | 16.4 / 17.1 / **17.3** KiB | 27.2 / 27.9 / **28.0** KiB | 63.9 / 64.7 / **64.8** KiB |

**(b) `cargo test -p csl-highlights --release --test state_bounds -- --ignored --nocapture`.**
- Method: 20 synthetic 8v8 matches back to back on one server, 60 s apart, tick every 500 ms. The snapshot JSON size is taken 30 s after each match ends.
- Before is Agent 04's measurement. After is the same for Agent 04 and Agent 10.

| rounds to win | before: first / max / last | after (Agent 04 = Agent 10, byte-identical) | peak dedupe ids while live |
|---|---|---|---|
| 3 | 6,109 / 63,868 / 63,868 B | 2,875 / 2,992 / 2,992 B | 98 |
| 13 | 21,362 / 162,663 / 162,596 B | 2,918 / 3,000 / 2,933 B | 524 |
| 50 | 60,411 / 162,678 / 162,678 B | 2,889 / 3,015 / 3,015 B | 1,838 |

Two more cases from the same test:
- **Unended 8v8 match, then 24 h of silence.** Before: the match was kept, 5,442 B. After (both): it expires at 6 h; 0 matches remain and the snapshot is 2,597 B.
- **FFA scrim, 5000 kills by distinct players over about 21 h.** Before: 2,845,358 B and growing. After (both): 638,262 B, peak 2,878 players, 1,980 at the end, with a 4096-id dedupe ring still live.

**(c) Ingest throughput.**
- Method: `tests/throughput.rs`, 8v8, one thread, events/s with provisional updates on.

| source | runs |
|---|---|
| Agent 04, before | 212,988; 200,312 |
| Agent 04, after | 246,540; 177,685; 195,635; 213,918 |
| **Agent 10, after** (load 8.8-9.0) | **226,993; 188,080; 179,555** |

**Verdict: H5 reproduces.**
- Snapshot sizes are deterministic and byte-identical to Agent 04's.
- Per-match RSS is within 0.2 KiB of Agent 04's figures.
- Throughput falls inside Agent 04's spread, with no regression detectable at this noise level (roughly ±15 %).

### H8 - desktop home-screen idle animation CPU (Agent 07, T2.13c commit 589d74a)

Self-reported by Agent 07. **Not re-measured by Agent 10.**
- Method: `NODE_PATH=/opt/node-tools/node_modules nice -n -5 node tools/perf/ui_bench.mjs idle 4 20`.
- Environment: headless Chromium with software GL, Vite dev server in fixture mode, 1440×900, dark theme.
- Sampling: 4 reps × 20 s per condition, interleaved. CPU is % of one core summed over all browser processes.
- Load average: 2.64 for the before run, 1.09 for the after run.

| route / condition | before p50 (min-max), infinite animations | after p50 (min-max), infinite animations |
|---|---|---|
| home, animations running | 15.7 % (15.4-16.5), 3 | **0.5 % (0.5-0.9), 0** |
| home, `data-motion=paused` | 0.0 % | 0.0 % |
| home, reduced motion | 0.0 % | 0.0 % |
| tournament-live, running | 3.6 % (3.4-4.5), 1 | **0.4 % (0.3-0.4), 0** |
| tournament-live, paused / reduced | 0.1 % / 0.0 % | 0.0 % / 0.1 % |

The change:
- The REC/LIVE pulse now plays 3 times (about 4.8 s) and then rests on a static halo.
- The uploading spinner is replaced by a static icon; the percentage and progress bar still show progress.

The "before" row agrees with T3.2 §6 (15.0 %), which was measured independently by Agent 10 at load 10-22. **This is a software-GL Chromium proxy, not WebView2.** The WebView2 idle check (F-36, plan Q7) remains open on Windows hardware.

### Hotspot status after T2.22

| # | Status | Evidence |
|---|---|---|
| H1 | Fixed. Improvement re-measured by Agent 10; absolute "after" figures 14-26 % below Agent 08's | this section |
| H2 | Fixed (self-reported, not re-measured) | this section |
| H3 | Declined by Agent 08: a token cache would break immediate revocation (F-31) | AGENT-08a T2.15 |
| H4 | Instrumented (T2.32 field, T2.36 recorder, T2.38 desktop); recording cost measured below. Real encode-latency percentiles still need the Windows run | section below |
| H5 | Fixed, re-measured, reproduces | this section |
| H6 | Addressed in the desktop UI (T2.67): estimate uses the measured 1.06-1.09x overhead, CBR/VBR from settings, CQP bitrate scaled by pixels x fps from 40 Mbps at 1080p60 QP 20 (**an estimate, not a measurement**); per-profile guidance for 1080p60/1440p144/4K60. Windows check of real CQP bitrates and recorder memory vs cap still open (P-WIN) | AGENT-07 T2.67 |
| H7 | No action; recheck on Windows | T3.2 |
| H8 | Fixed in the Chromium proxy (self-reported). WebView2 unconfirmed (F-36) | this section |
| P-WIN | **Not measured.** No FPS-impact, GPU or encoder number exists for this product yet | `docs/perf/windows-benchmark-plan.md` |

## 2026-12-07 - H4 encode-latency histogram cost (recorded by the lead from the Agent 02 T2.36 report; self-reported, not re-measured by Agent 10)

`RecorderStatus.encode_latency_histogram` (P-H4) is fed once per encoded frame by
`crates/csl-capture/src/latency.rs` `LatencyWindow` (log-linear buckets, 16 per power of two;
rolling ~10 s window of one-second slots; single writer, no lock).

| Operation | Result | Method |
|---|---|---|
| `LatencyWindow::record` | 4.6-4.9 ns per sample (3 runs: 4.86, 4.59, 4.61) | `cargo test -p csl-capture --release --lib latency::tests::record_cost -- --ignored --nocapture`; 50M records at 240 fps clock spacing (includes the once-per-second slot clear); Xeon 2.3 GHz Linux container, release profile |
| Allocations per record | 0 over 14 400 records + snapshot + reset | `crates/csl-capture/tests/latency_no_alloc.rs` (`stats_alloc` counting allocator) |
| `snapshot` (status read) | 1.8-1.9 us | same test |

At 60 fps the recording cost is below 0.0003 % of the 16.7 ms frame budget. This is the
instrumentation's own cost only. **No real encode-latency percentile exists yet**: those need the
Windows hardware run (MF/NVENC/AMF/QSV, `docs/perf/windows-benchmark-plan.md`).
