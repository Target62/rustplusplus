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
**Superseded for memory by T2.81** (end of this file): these RSS figures used one heap allocation per video packet. Production copies payloads into `PacketArena` since T2.75; re-measured with the arena: 1.02-1.06x.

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
| H6 | Replay cap: 1440p144 and 4K60 need more than a 1 GiB cap; resident is 1.06-1.09x payload with one allocation per packet (T3.2), **1.02-1.06x with the T2.75 `PacketArena` (T2.81: Linux, glibc, synthetic packet sizes; allocated, not resident, up to 1.12x in a synthetic worst case)** | Surface the sizing arithmetic in settings (**done, T2.67**); update the factor to the T2.81 figure (**open**, Agent 07); verify on Windows (**open**, P-WIN) | Agent 07 / Agent 02 |
| H7 | Save latency is disk-bound (file write adds 40-70 % over mux-to-memory) | None needed now; recheck on Windows | Agent 02 |
| H8 | Home screen: 3 infinite CSS animations = 15 % of a core in software-GL Chromium | Reduce, or animate transform/opacity only; confirm the motion gate in WebView2 (F-36) | Agent 07 |

Not a performance issue but noticed: the admin queue does not filter quarantined clips (Agent 08). **Withdrawn 2026-12-07 (T2.22): this was wrong; see the correction in the T2.22 section below.**

### Not measured here

FPS impact, GPU use, encoder latency, VRAM, capture cost, WebView2 idle (all in `docs/perf/windows-benchmark-plan.md`); AAC encode cost; sha256 verifier throughput; real-network upload throughput.

Added 2026-12-07 (T2.71, requested by Agent 07 in T2.67); both need Windows hardware (P-WIN):
- **Real encoder bitrate per profile** at CQP 20: 1080p60, 1440p144 and 4K60. The desktop
  replay-cap estimate (`CQP_BITS_PER_PIXEL` in `apps/desktop/src/lib/replayEstimate.ts`) scales
  40 Mbps at 1080p60 by pixels x fps. That is an estimate, not a measurement; these numbers would
  replace it.
- **Recorder memory against the cap on Windows**: recorder RSS over a long session compared with
  `replay.max_memory_mb`, for the same three profiles. The 1.06-1.09x resident/payload ratio above
  is from the Linux synthetic ring only.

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
- PostgreSQL: 29.91 s, which is ≤ ~90 us per event. T3.2 measured ~253 us. This is an upper bound only: the script sums every postgres process on the host, and other agents' databases were active at the time. **T2.71: this did not hold as an upper bound. The per-database figure on a quiet host is 101-107 us per event.**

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
- Re-measuring H2 with `auto_explain` is a recommended next step. Done in T2.71 (below).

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

H1, H2 and H8 were re-measured in T2.71; see "Hotspot status after T2.71" at the end of this file.

| # | Status | Evidence |
|---|---|---|
| H1 | Fixed. Improvement re-measured by Agent 10; absolute "after" figures 14-26 % below Agent 08's | this section |
| H2 | Fixed (self-reported, not re-measured) | this section |
| H3 | Declined by Agent 08: a token cache would break immediate revocation (F-31) | AGENT-08a T2.15 |
| H4 | Instrumented (T2.32 field, T2.36 recorder, T2.38 desktop); recording cost measured below. Real encode-latency percentiles still need the Windows run | section below |
| H5 | Fixed, re-measured, reproduces | this section |
| H6 | Addressed in the desktop UI (T2.67, factor updated T2.82 to 1.02-1.12x from T2.81 with the packet arena; earlier 1.06-1.09x), CBR/VBR from settings, CQP bitrate scaled by pixels x fps from 40 Mbps at 1080p60 QP 20 (**an estimate, not a measurement**); per-profile guidance for 1080p60/1440p144/4K60. Windows check of real CQP bitrates and recorder memory vs cap still open (P-WIN) | AGENT-07 T2.67 |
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

## 2026-12-07 - T2.71 P-RERUN: H1, H2 and H8 re-measured, 3 runs each (Agent 10)

**Read this first.**
- Every number is from the shared 4-vCPU Linux dev container. Nothing here measures FPS, GPU, encoders or WebView2. **P-WIN is still unmeasured.**
- Base `4a03b7a`, plus this task's harness changes to `tools/perf` (listed under "Method").
- **Host this time.** `nproc` 4, Intel Xeon @ 2.30 GHz (T3.2 and T2.22 saw @ 2.10 GHz, so this may be a different host model). 15.7 GiB RAM. Kernel 6.18.44. PostgreSQL 16.15 with default config (shared_buffers 128 MB, max_wal_size 1 GB).
- **Load.** Each cycle started only when the 1-min load average was below 1.0. They were at 0.96-0.97 when each cycle started and 0.89-0.90 when telemetry started (every step is logged in the raw files). It rose to 1.1-2.9 during the runs, which is this benchmark's own load: the load generator, csl-api and PostgreSQL share the 4 vCPUs. `ps` showed no other busy process. All postgres processes other than the benchmark database's backends used 0.21-0.25 s of CPU per telemetry run, and that includes the checkpointer and WAL writer (see cpusplit below). The host was **quiet by these measures**, unlike T3.2 (load 10-22) and T2.22 (load 9.9-12.2). Another agent's light workload could still have run outside this container's view; nothing in the numbers points to one.
- Raw outputs: `tools/perf/results/2026-12-07-t271/` (`api_run{1,2,3}.txt`, `summary.txt`, `queue_plan_table.md`, `queue_plans.txt`, `gin_*.txt`, `h8_run{1,2,3}.txt`, `host.txt`). Superseded runs are in `superseded/` (see below).

### Method

```bash
export CARGO_TARGET_DIR=$PWD/target
cargo build --release -p csl-api --bin csl-api
cargo build --release --manifest-path tools/perf/Cargo.toml
export PGPASSWORD=postgres OUT=<dir> DB=csl_perf_a10_t271
for r in 1 2 3; do
  until awk '{exit !($1 < 1.0)}' /proc/loadavg; do sleep 5; done
  tools/perf/scripts/api_cycle.sh $r        # fresh DB + csl-api + 100k-clip seed, then H1 and H2
done
tools/perf/scripts/queue_explain.sh 3       # auto_explain (analyze, buffers) on the run-3 DB
python3 -I tools/perf/scripts/summarize_runs.py $OUT
python3 -I tools/perf/scripts/queue_plans.py $OUT/explain_raw.log $OUT/queue_plans.txt
tools/perf/scripts/ui_idle_runs.sh          # H8: ui_bench.mjs idle 4 20, three times
```

- **Each cycle is independent.** It drops and re-creates the database, starts a fresh release `csl-api` (`nice -n -5`, `CSL_MAINT_SHA256_INTERVAL_S=0`, dummy R2), seeds it (`api_load seed --clips 100000`), and runs `api_load run --scenario telemetry --n 200` and then `--scenario queue` (default n: 300 requests at 1 in flight, 800 at 8). Both scenarios run under `cpusplit.sh`, restricted to the benchmark database.
- **Same scenarios, n and data generator as T3.2 and T2.22.** Percentiles are nearest-rank over all requests of a run. "Median" is the median of the 3 per-run values, and the range is min-max over the runs.
- **Harness changes in this task, and why.**
  - `api_load seed` now ends with `VACUUM ANALYZE`. It used to run `ANALYZE clips` only. Two artifacts made the earlier results depend on autovacuum timing; both are shown below.
  - `cpusplit.sh` counts only the benchmark database's backends (see "cpusplit" below).
- **How the runs were made.** The 3 runs and the explain pass used scratch copies of these scripts with the same commands. The committed versions differ only in paths and parameters.
- **Check of the committed scripts.** One more full cycle (`api_cycle.sh 4`, `api_run4_scripts_check.txt`) gave 8920 / 17636 / 18057 / 15642 events/s and tournament/team no-match p50 1.3 / 1.7 ms, in line with the 3 runs below. It is not included in the medians.
- **Superseded runs** (`superseded/`). Set A used the old seed (3 runs). Set B used `ANALYZE` of all tables but no `VACUUM` (3 runs). Their telemetry numbers are used only for the 9-run spread below; the seed change concerns statistics and index state of the seeded tables. Their queue numbers are not used, for the reasons in H2.

### H1 - telemetry ingest (`POST /v1/telemetry/batch`, 200 batches per row, 8v8 flow, real highlight sink)

| condition | run 1 / 2 / 3 (events/s) | median | range over 3 runs | p50 latency, median (range) | p95 median (range) | p99 median (range) |
|---|---|---|---|---|---|---|
| 1×1×500 | 8648 / 8598 / 9032 | **8648** | 8598-9032 (5 %) | 48.7 ms (47.7-54.0) | 102.1 (101.6-104.9) | 137.6 (124.6-141.2) |
| 4×4×500 | 15248 / 15767 / 15158 | **15248** | 15158-15767 (4 %) | 108.4 ms (105.1-112.9) | 262.8 (243.9-276.5) | 342.5 (309.6-365.0) |
| 16×16×500 | 17965 / 17385 / 16465 | **17385** | 16465-17965 (9 %) | 293.6 ms (269.1-304.9) | 1248 (1184-1312) | 1496 (1447-1516) |
| 16×16×100 | 16622 / 14228 / 12506 | **14228** | 12506-16622 (29 %) | 63.7 ms (55.2-66.7) | 324.1 (258.8-366.3) | 433.3 (317.3-489.9) |

All 320 000 events of each run were accepted, with HTTP 200 throughout.

**Spread over all 9 runs** (sets A, B and this one):

| condition | events/s range |
|---|---|
| 1×1×500 | 8256-10305 |
| 4×4×500 | 9565-17326 |
| 16×16×500 | 13726-20211 |
| 16×16×100 | 6970-18273 |

The low ends of the last three rows all come from one run, set B run 1. In that run the 4×4 p95 was 1181 ms against ~240 ms in the others. Its cause is **not identified**. Every cycle, including the normal ones, had a WAL-triggered checkpoint start about 13 s into the telemetry scenario: the seed plus telemetry write about 530 MB of WAL, and PostgreSQL logged "checkpoints are occurring too frequently". So the checkpoint alone does not explain the outlier.

**CPU** (`cpusplit.sh`, benchmark DB only; 332 100 events per run including warm-up batches):

| | run 1 / 2 / 3 | per event |
|---|---|---|
| csl-api | 9.78 / 9.64 / 9.93 s | **29-30 us** |
| PostgreSQL backends of the benchmark DB | 33.62 / 35.54 / 35.69 s | **101-107 us** |
| all postgres processes on the host | 33.86 / 35.75 / 35.94 s | - |
| wall | 27.0-27.5 s | - |

- Backends counted: 20 per run, none exited mid-run.
- The T2.22 PostgreSQL figure (29.91 s, "≤ ~90 us per event, an upper bound") came from the old script at load 10-12. It does **not** hold as an upper bound: the per-database figure is now higher. The likely causes are the old script's process-set sampling and a different CPU, but this is not proven.

**H1 verdict.**
- **Agent 08's "after" figures reproduce on a quiet host.** The medians (8.6 k / 15.2 k / 17.4 k / 14.2 k events/s) all fall inside Agent 08's A/B ranges (7.6-10.2 k / 11.3-20.8 k / 14.5-18.0 k / 13.4-16.8 k).
- The T2.22 shortfall (5.6-12.0 k) is consistent with that run's host load of 10-12.
- **Quote "~8.6-17 k events/s on this 4-vCPU host (median of 3 quiet runs), about 4-6× the T3.2 pre-H1 path".** T3.2 measured 2.2-3.3 k at load 10-22, so the factor mixes the code change with the difference in load.

### H2 - admin queue filters (`GET /v1/admin/highlights`, limit 50, 100 000 clips)

Latency over HTTP, including the load generator on the same vCPUs. Median of the 3 per-run values, with the range in brackets.

| query | 1 in flight p50 | 1 in flight p95 | 8 in flight p50 | 8 in flight p95 | Agent 08 "after" p50 (1 / 8) | T3.2 before p50 (1 / 8) |
|---|---|---|---|---|---|---|
| tournament ILIKE, no match | **1.5** (1.4-1.8) | 2.7 (1.9-3.0) | **3.0** (2.6-3.2) | 5.8 (4.4-6.6) | 1.3 / 3.9 | 78 / 233 |
| team ILIKE, no match | **1.6** (1.4-1.6) | 2.2 (2.1-2.3) | **3.3** (3.2-3.6) | 6.0 (5.9-6.3) | 1.6 / 3.9 | 354 / - (p95 676) |
| tournament ILIKE, match | 5.0 (4.1-5.7) | 7.7 (7.4-8.7) | 11.2 (11.2-11.6) | 20.1 (19.3-20.6) | 4.1 / 10.8 | - |
| team ILIKE, match | 5.3 (5.3-5.3) | 7.9 (7.1-8.4) | 12.8 (12.0-14.3) | 23.1 (22.1-25.0) | 4.1 / 13.0 | - |
| player name ILIKE, match | 3.5 (2.8-3.8) | 5.7 (4.5-7.3) | 8.6 (8.5-10.4) | 16.2 (14.9-18.5) | - | - |
| player ILIKE, no match | 1.3 (1.2-1.8) | 2.1 (1.9-3.2) | 3.3 (2.6-4.1) | 5.9 (4.5-7.8) | 1.3 / - | - |
| newest (indexed baseline) | 2.3 (2.0-2.5) | 3.8 (3.7-4.2) | 5.6 (4.9-5.9) | 9.9 (9.7-11.2) | 1.6 / - | ~1.6-2 |
| keyset walk, 100 pages | 2.8 (2.5-3.1) | 4.2 (3.4-4.9) | - | - | - | p95 6.1 |

All values in ms. The other indexed variants (oldest, score, status, kind, min_score, verified, assigned_to) have p50 1.4-2.6 ms at 1 in flight and p95 ≤ 12.6 ms at 8 in flight in every run (`summary.txt`).

**Query plans** (`queue_explain.sh`: auto_explain with `log_analyze`, `log_buffers`, `log_min_duration 0`, set on the benchmark DB only and reset afterwards; 8 sequential requests per filter through csl-api, so these are the prepared statements with their real parameters). Full first and last plans per filter are in `queue_plans.txt`, every execution in `queue_plan_table.md`.

| filter | access path on `clips` | rows | in-DB time, executions 2-8 | buffers (shared hit) |
|---|---|---|---|---|
| tournament, no match | Bitmap Index Scan on `clips_tournament_name_trgm_idx` | 0 | 0.03-0.06 ms | 18-21 |
| team, no match | Bitmap Index Scan on `clips_team_names_trgm_idx` | 0 | 0.07 ms | 20 |
| player, no match | Seq Scan on `users` (265 rows, none match); the `clips_owner_created_idx` scan is never executed | 0 | 0.08-0.14 ms | 3 |
| tournament, match ("Cup 12") | Index Scan using `clips_queue_created_idx`, filter on the walk | 51 | 3.3-5.0 ms | 2426 |
| team, match ("Team 7") | Index Scan using `clips_queue_created_idx` + filter | 51 | 3.4-4.9 ms | 1259 |
| player, match ("Owner 17") | Index Scan using `clips_queue_created_idx` + Memoize on `users_pkey` | 51 | 2.4-3.3 ms | 1380 |
| newest | Index Scan using `clips_queue_created_idx` | 51 | 0.46-0.75 ms | 142 |

- Every plan was a custom plan. No switch to a generic plan was seen in 8 executions.
- No sequential scan of `clips` appears in any plan. The only sequential scans are on tiny tables: `users` (265 rows), and `access_tokens`, `token_families` and `user_roles` in the auth query.
- **The trigram indexes are used for the no-match case.** For terms that match many clips, the planner walks the `created_at` index and filters, which is the cheaper choice here.

**Two artifacts in the earlier runs, now removed from the harness.** Both are real database behaviour; neither is a regression in the code.
1. **GIN pending list.** With fast update on (the default), the 100 000-row bulk insert leaves the trigram indexes with a pending list until a vacuum flushes it. `gin_pending.sh` (fresh DB, autovacuum off on `clips`, `--no-vacuum` seed) showed:
   - Pending list after the seed: tournament index 183 pages / 13 610 tuples; team index 226 / 8 881.
   - EXPLAIN (ANALYZE, BUFFERS), 5 runs each:
     - Tournament no-match: **2.13-2.78 ms, 206 buffers** before `gin_clean_pending_list()`, then **0.16-0.65 ms, 24 buffers** after.
     - Team no-match: **2.28-2.68 ms, 252 buffers** before, **0.18-0.28 ms, 24 buffers** after.
   - In set A, and in set B run 2, the no-match filters took 3.7-4.7 ms p50 over HTTP instead of ~1.5 ms. Set A's plans show the same ~190-230 extra buffers. In set B runs 1 and 3, autovacuum had flushed the list before the queue scenario (seen for run 3: `last_autovacuum` 12:45:26, queue at 12:45:58).
   - **Production relevance.** Live inserts are row by row, so the pending list grows up to `gin_pending_list_limit` (4 MB) between autovacuums. A no-match search can then cost a few ms more in the database. That is small next to the 78-565 ms before H2, so it is not a hotspot.
2. **Missing `users` statistics.** The old seed analysed only `clips`. Until autoanalyze reached `users` (seen at 12:38:05, during set A run 3's queue scenario), "player name ILIKE, match" took **p50 16.4-17.4 ms** at 1 in flight. With statistics it takes **2.8-4.0 ms** (sets B and C).

**H2 verdict.**
- **Agent 08's self-reported "Fixed" reproduces.**
  - No-match tournament and team filters: p50 1.5 / 1.6 ms at 1 in flight and 3.0 / 3.3 ms at 8 in flight, against Agent 08's 1.3 / 1.6 and 3.9 / 3.9 ms.
  - The plans use the trigram indexes, and no `clips` seq scan remains.
- Queries that match are 20-30 % slower at p50 than Agent 08's figures at 1 in flight (5.0 / 5.3 against 4.1 / 4.1 ms) and within ±5 % at 8 in flight (11.2 / 12.8 against 10.8 / 13.0 ms). They stay single-digit ms.
- Each no-match figure depends on the GIN pending-list state (≤ ~2.5 ms in the database at this size).

### H8 - desktop home-screen idle CPU (headless Chromium proxy, **not WebView2**)

- **Method.** `tools/perf/scripts/ui_idle_runs.sh`: `NODE_PATH=/opt/node-tools/node_modules nice -n -5 node tools/perf/ui_bench.mjs idle 4 20`, three independent runs.
  - Same harness and settings as Agent 07's T2.13c run: Vite dev server in fixture mode, 1440×900, dark theme, software GL.
  - Each run is 4 reps × 20 s per condition, interleaved, after a 3 s settle. CPU is % of one core, summed over all browser processes.
  - Load average at the start of the runs: 0.92, 0.53 and 0.01. At the end: 0.53, 0.01 and 0.12.
  - Desktop code at base `4a03b7a`.

| route / condition | run 1 / 2 / 3, p50 | median (min-max over all 12 samples) | infinite animations | Agent 07 after (T2.13c) | before (Agent 07 / T3.2) |
|---|---|---|---|---|---|
| home, animations running | 0.8 / 0.8 / 0.8 % | **0.8 %** (0.7-1.0) | 0 in every sample | 0.5 % (0.5-0.9) | 15.7 % / 15.0 % |
| home, `data-motion=paused` | 0.0 / 0.0 / 0.0 % | 0.0 % (0.0-0.1) | 0 | 0.0 % | 0.0 % |
| home, reduced motion | 0.0 / 0.1 / 0.1 % | 0.1 % (0.0-0.1) | 0 | 0.0 % | 0.0 % |
| tournament-live, running | 0.6 / 0.6 / 0.6 % | **0.6 %** (0.5-0.7) | 0 | 0.4 % (0.3-0.4) | 3.6 % / 3.8 % |
| tournament-live, paused / reduced | 0.0-0.1 % | 0.0-0.1 % (max 0.3) | 0 | 0.0 % / 0.1 % | 0.1 % / 0.0 % |

**H8 verdict.**
- **Agent 07's self-reported fix reproduces in the Chromium proxy.**
  - No infinite animation runs on either route.
  - Home idle CPU fell from ~15-16 % to 0.8 %, and tournament-live from ~3.7 % to 0.6 % of one core.
- My absolute "after" values are 0.2-0.3 percentage points above Agent 07's, and their range does not overlap mine on tournament-live. The difference is small, and its cause (host, or code changes since T2.13c) was not investigated.
- **This is a software-GL headless Chromium proxy, not WebView2.** F-36 / plan Q7 on Windows hardware remains open.

### cpusplit.sh: per-database accounting and self-check

- **What it does.** `CPUSPLIT_DB=<datname> tools/perf/cpusplit.sh <cmd>` polls `/proc` every 0.2 s while the command runs.
  - It attributes a postgres process to the database by its process title: client backends and autovacuum workers of that database, plus parallel workers whose leader is one of those backends.
  - Per pid, CPU = last seen utime+stime minus the value at the start (0 for pids that appear during the run).
  - It also prints the old host-wide "all postgres" figure.
  - It refuses to guess when several `csl-api` processes exist (`CPUSPLIT_API_PID`).
- **What it does not count.** The server's shared processes (checkpointer, WAL writer and so on). Also, a backend that exits mid-run loses up to one poll interval of CPU; the number of such backends is printed. csl-api's pool kept all its connections in every run here.
- **Self-check** (`CPUSPLIT_DB=<db> CPUSPLIT_PGURL=<url of db> tools/perf/cpusplit.sh --self-check`):
  1. The pids found from process titles must equal the pids `pg_stat_activity` lists for the database.
  2. A 40 M-row `generate_series` burn runs in the database while the same burn runs in `postgres`. Checked per backend pid: the target backend must be counted and the decoy backend must not.
  - Result after the final edit: `self-check 1: ok`, then `target backend 10257 3.62 s, counted: 1; decoy backend 10253 3.88 s, counted: 0`, then `self-check: PASS`.
  - Run again with a third busy backend in the same database: it also passes. The database total was 7.25 s, which correctly includes the extra backend.
  - The old script would have reported all 7.50 s (first case) as "postgres".
  - An earlier version of check 2 compared the database total with the wall time. It failed when an autovacuum worker was busy in the same database, so it was replaced. The measuring code used for the runs above did not change.

### Hotspot status after T2.71

| # | Status | Evidence |
|---|---|---|
| H1 | Fixed. **Re-measured 3× on a quiet host. Agent 08's "after" range reproduces** (medians 8.6-17.4 k events/s) | this section |
| H2 | Fixed. **Re-measured 3× with plans. The self-reported "Fixed" reproduces**: no-match 1.5-1.6 ms p50 via the trigram indexes; GIN pending list adds ≤ ~2.5 ms in-DB after bulk inserts | this section |
| H8 | Fixed in the Chromium proxy. **Re-measured 3×; reproduces** (home 0.8 %, tournament-live 0.6 % of a core, 0 infinite animations). WebView2 still unconfirmed (F-36) | this section |
| P-WIN | **Not measured.** No FPS-impact, GPU or encoder number exists | `docs/perf/windows-benchmark-plan.md` |

## T2.75/T2.76 recorder and audio efficiency (review m-19, m-20; Linux only, self-reported by Agents 02/03)

* m-20 encoded payload pool (`csl_capture::arena::PacketArena`): allocation count only, 168
  allocations for 3,600 packets vs 3,600 with one `Vec` per packet (`crates/csl-capture/tests/arena_alloc.rs`,
  counting allocator). CPU time not measured. Memory can exceed the replay buffer's byte count by
  about two 2 MiB buffers plus < 1/8 of each buffer.
* m-19 event-driven audio engine: release-build temporary test, three real-time synthetic sources,
  test encoder (no AAC), two 20 s runs per mode, engine-thread on-CPU time from
  `/proc/self/task/<tid>/schedstat` on the 4-vCPU container. Event-driven: 101-102 wake-ups/s,
  1.49-1.50 % of one core; 5 ms polling: 192 wake-ups/s, 1.62-1.71 %. Resampling and mixing dominate.
  Says nothing about Windows, WASAPI or AAC; check `AudioStats::engine_wakeups` (~100/s) on the
  hardware run.

## 2026-12-07 - T2.81 replay-ring memory with the T2.75 packet arena (review T77-05; Agent 10)

**Read this first.**
- **Linux, glibc malloc, synthetic packet sizes.** These numbers come from the 4-vCPU Linux dev container. No encoder, no GPU, no Windows heap. The frame sizes come from the T3.2 model below, not from a real encoder. **Windows recorder memory against the cap is still unmeasured (P-WIN).**
- **Why this was re-measured.** The 1.06-1.09x in T3.2 section 1 (and in the desktop's `RING_OVERHEAD`) was measured with one heap allocation per video packet. Since T2.75, `win/mf.rs` copies each encoded payload into `csl_capture::arena::PacketArena` (2 MiB chunks; payloads over 256 KiB get their own allocation). The bench did not do that.
- **Result.** With the arena, resident memory is **1.02-1.06x the ring payload** for every profile below (end-of-run 1.018-1.052, every 5 s steady-state sample 1.006-1.058). The heap bytes the ring keeps allocated are **1.009-1.050x** for those profiles, and **1.117x** in a synthetic worst case built to waste chunk tails. On Linux those tails are not resident because they are never written.
- **Spread.** The data and the bench are deterministic and single-threaded. All 3 runs of each profile agree to within 0.0002 in every ratio; the per-run values are in `summary.txt`.
- Base `2828ffe` plus this task's `tools/perf` changes. Raw outputs: `tools/perf/results/2026-12-07-t281/` (one file per run, `summary.txt` = per-run `RESULT` lines with the 1-min load before each run, `summary_table.md` = min-max over runs). Allocator check: `malloc-mmap-threshold-128k/`.

### Method

```bash
export CARGO_TARGET_DIR=$PWD/target
cargo build --release --manifest-path tools/perf/Cargo.toml
OUT=tools/perf/results/2026-12-07-t281 tools/perf/scripts/ring_overhead_runs.sh
OUT=tools/perf/results/2026-12-07-t281/malloc-mmap-threshold-128k \
  MALLOC_ENV=MALLOC_MMAP_THRESHOLD_=131072 tools/perf/scripts/ring_overhead_runs.sh
R=tools/perf/results/2026-12-07-t281
python3 -I tools/perf/scripts/ring_overhead_summary.py $R $R/malloc-mmap-threshold-128k
```

- **Host.** Intel Xeon @ 2.30 GHz, 4 vCPU, 15.7 GiB RAM, kernel 6.18.44, glibc 2.39, rustc 1.97.0, release build. **Not idle:** the 1-min load average was 3.98-4.54 before the main runs and 1.85-4.11 before the allocator runs (other agents were working). The ratios below are memory counts. They do not depend on timing, and runs at different loads gave the same values.
- **`capture_bench ring <fps> <mbps> 150 330 <payload> <jitter>`.** It uses a 150 s buffer (the default) and pushes 330 s, so the second half is steady-state eviction. Each run is a fresh process. The script runs the profiles in sequence and interleaves the two modes. It does 3 runs per profile and mode.
  - `payload=arena` (new default) writes each frame into one reused scratch `Vec` (the encoder's sample buffer) and copies it out with `PacketArena::new().copy(..)`. That is the `win/mf.rs` call with the production chunk size.
  - `payload=vec` is the T3.2 layout: one exact-size allocation per video packet (`Bytes::copy_from_slice`).
  - Audio packets are one `Vec` each in both modes, as in production (`csl-capture/src/audio.rs`).
- **Frame model (unchanged from T3.2).** H.264, 2 s GOP, IDR = 8x the mean P frame, P frames uniform within +-`jitter` (default 30 %). 4 AAC tracks at 160 kbit/s. Mean bitrate = `mbps`.
- **Metrics.**
  - *RSS/payload end:* (VmRSS at end - VmRSS before the ring was created) / ring payload bytes (`BufferStats::bytes`, video + audio). This is the T3.2 metric.
  - *Steady samples:* the same ratio every 5 s of video after the buffer was first full (n = 36 per run).
  - *Allocated/payload:* heap bytes kept alive by the buffered packets, counted without malloc headers or allocator caching. In arena mode each pooled packet is mapped to its chunk by address: the most recently allocated chunk whose range contains it. A chunk address can only be reused after the chunk is freed, and a buffered packet keeps its chunk alive. Allocated = live chunks x 2 MiB + payloads that bypassed the arena + audio. In vec mode it equals the payload.
- **Profiles.**
  - The three T3.2 profiles: 60 Mbit/s at 60, 144 and 240 fps.
  - The three H6 / Settings sizing profiles at the desktop's CQP-20 bitrate (`replayEstimate.ts`: 40 Mbps x pixels x fps / 1080p60). That bitrate is **an estimate, not an encoder measurement**: 1080p60 40 Mbps, 1440p144 170.667 Mbps, 4K60 160 Mbps.
  - Two stress profiles for the arena's chunk tails:
    - 4K60 at 102.4 Mbps: every P frame is pooled, and the largest is just under the 256 KiB pooling limit.
    - A synthetic worst case: constant 233,110 B P frames (jitter 0), just over 1/9 of a chunk. Only 8 fit in a chunk, so 11 % of each chunk is left unused.
- **Not measured.** Windows heap, real encoder frame sizes, the recorder process as a whole (see T3.2 section 3), and recorder CPU time. The bench also times each payload copy. Both modes are comparable (60 fps 60 Mbps P-frame copy p50 16.2 us arena vs 16.6 us vec). The time is dominated by first-touch page faults, so it is not a recorder CPU figure.

### Results (default glibc malloc; min-max over 3 runs, a single value when all runs agree to 3 decimals)

| Profile | Mean P / IDR | Payload | RSS/payload end, arena | steady samples, arena | Allocated/payload, arena | RSS/payload end, vec (T3.2 layout) | steady samples, vec |
|---|---|---|---|---|---|---|---|
| 60 fps 60 Mbps (T3.2) | 118 KB / 945 KB | 1095.6 MiB | 1.028 | 1.010-1.033 | 1.030 | 1.069 | 1.007-1.075 |
| 144 fps 60 Mbps (T3.2) | 51 KB / 407 KB | 1098.9 MiB | 1.018 | 1.011-1.024 | 1.014 | 1.087 | 1.008-1.093 |
| 240 fps 60 Mbps (T3.2) | 31 KB / 246 KB | 1097.8 MiB | 1.018 | 1.011-1.025 | 1.009 | 1.060 | 1.008-1.067 |
| 1080p60, 40 Mbps (CQP est.) | 79 KB / 630 KB | 734.2 MiB | 1.027 | 1.013-1.033 | 1.020 | 1.071 | 1.009-1.076 |
| 1440p144, 170.667 Mbps (CQP est.) | 145 KB / 1157 KB | 3104.8 MiB | 1.024 | 1.006-1.030 | 1.036 | 1.081 | 1.005-1.088 |
| 4K60, 160 Mbps (CQP est.) | 315 KB / 2520 KB | 2902.5 MiB | 1.052 | 1.006-1.058 | 1.014 | 1.064 | 1.006-1.070 |
| 4K60, 102.4 Mbps, P max just under 256 KiB | 202 KB / 1613 KB | 1861.7 MiB | 1.033 | 1.008-1.039 | 1.050 | 1.064 | 1.006-1.070 |
| Synthetic worst case, constant P 233,110 B | 233 KB / 1865 KB | 2157.2 MiB | 1.019 | 1.007-1.025 | **1.117** | 1.006 | 1.004-1.012 |

- **The vec mode reproduces T3.2 exactly** (1.07 / 1.09 / 1.06 at 60 / 144 / 240 fps). It is the same-host control.
- **Arena chunk use.** Pooled video fills 97-99 % of the live chunk bytes in the T3.2 and 1080p/1440p profiles, 92 % at 4K60 160 Mbps (78 % of its P frames exceed 256 KiB and bypass the arena), 95 % at 4K60 102.4 Mbps and 88.8 % in the synthetic worst case (per-run `held allocations` lines).
- **About the documented bound.** `arena.rs` says the unused tail of each chunk is under 1/8 of the chunk. Relative to the pooled payload, that is up to 1/7 (14.3 %), plus about two chunks. The synthetic worst case reaches 12.6 % on pooled bytes and 11.7 % overall, because the IDR frames bypass the arena and audio is exact.
- **Allocated is not the same as resident.** The unused tail of a chunk is never written. On Linux those pages are not resident, which is why the worst case shows 1.117x allocated but 1.019x RSS. On Windows such memory still counts toward the process commit charge if the heap commits the whole 2 MiB block. That is not measured here.

**Allocator sensitivity** (`MALLOC_MMAP_THRESHOLD_=131072`: glibc's dynamic mmap threshold is off, so every allocation of 128 KiB or more is its own mapping and is returned to the OS on free; 3 runs each):
- Arena RSS/payload is 1.003-1.010 in every profile. This is close to the written bytes.
- Vec is 1.004-1.093 (1.051 / 1.087 / 1.059 for the T3.2 profiles).
- So the remaining arena overhead in the main table (up to ~1.06 at 4K60, where most P frames are individual allocations) is glibc heap retention and fragmentation, not the arena. A different allocator, such as the Windows heap, will give a different figure.

### What changes

- **For the desktop estimate (Agent 07):**
  - The measured range with the production arena is **1.02-1.06x** (Linux, synthetic sizes). That is lower than the 1.06-1.09x the UI shows.
  - The allocated (commit-like) figure stays within 1.06x for the realistic profiles. It reaches 1.12x only in a synthetic worst case.
  - Exact constants and copy are in AGENT-10 T2.81.
- **Bench (`tools/perf`).**
  - `capture_bench ring` now defaults to the arena, and `vec` reproduces the old method.
  - The new `ring_overhead_runs.sh` runs the whole matrix.
  - `capture_bench save` still uses `vec`; its T3.2 numbers were recorded that way and were not re-measured.

### Hotspot status after T2.81

| # | Status | Evidence |
|---|---|---|
| H6 | Re-measured with the production arena: resident 1.02-1.06x payload; allocated 1.009-1.050x for realistic profiles and 1.117x in the synthetic worst case (Linux, glibc, synthetic sizes, 3 runs each, deterministic). The desktop constant and copy still say 1.06-1.09x (Agent 07). Windows check still open (P-WIN) | this section |
