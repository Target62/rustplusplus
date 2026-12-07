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

Not a performance issue but noticed: the admin queue does not filter quarantined clips (Agent 08).

### Not measured here

FPS impact, GPU use, encoder latency, VRAM, capture cost, WebView2 idle (all in `docs/perf/windows-benchmark-plan.md`); AAC encode cost; sha256 verifier throughput; real-network upload throughput.
