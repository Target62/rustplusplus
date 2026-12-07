# Tasks

Status legend: ☐ todo · ▶ active · ⛔ blocked · ✅ done (verified by lead/QA) · 🔍 in review

## P0 Foundation
- ✅ T0.1 Workspace, contracts crate, architecture docs, ADRs (Lead/01)

## P1 Parallel build (launched 2026-12-06, isolated worktrees)
- ✅ T1.02 Recording engine core: ring buffer, pacer, MP4 muxer, IPC framing, Windows WGC+D3D11+MF encoder, `csl-recorder` binary (Agent 02)
- ✅ T1.03 Audio engine: resampler/drift control, mixer, track model, WASAPI process loopback + mic, MF AAC (Agent 03)
- ✅ T1.04 Highlight engine: match state, detectors, scoring, windows, merge (Agent 04)
- ✅ T1.05 CSL integration: HMAC signing/verify, seq replay guard, CslDirectory adapters, Oxide/Carbon plugin, integration spec (Agent 05)
- ✅ T1.06 Storage + uploader: R2 multipart/presign, desktop resumable uploader, Terraform (Agent 06)
- ✅ T1.07 Desktop app: Tauri shell + premium React UI (Agent 07)
- ✅ T1.08 Backend: axum API, Postgres schema, auth, clips/uploads, telemetry ingest, WS; local SQLite (Agent 08)
- ✅ T1.12 QA harness: Postgres/S3-emulator/ffprobe tooling, cross-crate test plan (Agent 12)

## P2 Integration (queued)
- ✅ T2.0 Contracts hardening v2 (Agent 01) — 403 workspace tests green, ADR-0011: resolve QA findings C-1…C-17 (docs/agents/AGENT-12-qa.md) — dedicated RegisterClipRequest (C-5), forward-compatible telemetry kinds (C-4), NaN-safe floats (C-2), missing DTOs (C-6), replay/seq ADR (C-9/C-10), IPC Hello (C-12), canonical SteamId (C-7/8), validation (C-3/C-14); ADR-0011
- ☐ T2.0b CI compile job for the C# plugin against Oxide/Carbon reference assemblies (Agent 13) — plugin currently uncompiled
- ✅ T2.1a (merged cf48c60; Windows paths type-checked only) Recorder ← csl-audio AudioFeed, AAC priming, ADR-0013 mix, remux_without_roles, crash handler (Agent 02)
- ✅ T2.1b/T2.3 (merged; 126 UI + 50 core tests) Desktop integration: recorder supervisor, localdb, uploader, auth, realtime + time sync, ADR-0012/13 UX, packaging (Agent 07)
- ▶ T2.2 Backend integration: R2Store, telemetry ingest + PG SeqGuard, highlights engine, ADR-0012 realtime, /admin serving, migrate (Agent 08a)
- ✅ T2.2b (merged 817e64b) Backend security blockers SEC-001/005/006/007/008/009, F-06a, admin API gaps, supply chain (Agent 08b)
- ✅ T2.4b Admin round 2 (Agent 09) — 118 tests, a11y 0 violations, brand unified (CSL Volt); new endpoint calls await T2.2b for live verification
- ✅ T2.7 SEC-016 (+SEC-020), plugin flush ≤2 s, UUID match keys (Agent 05)
- ✅ T2.4 Admin dashboard (Agent 09)
- 🔍 T2.5 CI/CD (merged; actionlint-clean; awaits first real GitHub run — repo access blocked): Linux + Windows workflows, installer, updater, plugin compile job (Agent 13)
- ✅ T2.7a (merged; 181 tests, axe 0, build clean) Admin rebrand to CSL / 8v8.gg brand (docs/brand/CSL-BRAND.md, assets/brand/csl) — shared csl-tokens.css (Agent 09)
- ✅ T2.7b (merged; 142 UI + 50 core tests, axe clean) Desktop rebrand with the same tokens, format banners, map art, TierBadge — after T2.3 merges (Agent 07)
- ✅ T2.6 (merged; precision/recall 1.0 vs independent oracle) End-to-end test: telemetry → highlight → save → upload → admin (Agent 12)

## P3 Hardening (queued)
- ✅ T3.1b Security audit round 2 (Agent 11) — 0C/0H/3M/9L/7I, docs/reviews/security-2026-12-round2.md; round-1: 20 fixed, 5 partial, 5 open
- ✅ T3.1 Security audit round 1 (Agent 11) — 30 findings (0C/4H/5M/13L/8I), docs/reviews/security-2026-12-round1.md · ✅ T3.2 Benchmarks (Agent 10) — Linux measured (BENCHMARKS.md 2026-12-07), Windows plan docs/perf/windows-benchmark-plan.md (needs hardware) · ✅ T3.3 Independent review (Agent 14) — 0 Blocker/4 Major/25 Minor/7 Nit, conditional GO for single-instance pilot, docs/reviews/code-review-2026-12.md

## Follow-ups from P1 reports
- ✅ F-06a (done; confirmed by T3.3 review) Backend: idempotent `complete_upload`; `part_size` ≥ 5 MiB equal parts; return `completed_parts` on resume; define 409 body `{existing_clip_id}` for `POST /v1/clips` (fold into T2.0)
- ☐ F-06b Re-verify R2 cost model against live Cloudflare pricing page; `terraform init/validate` with registry access (blocked in sandbox)
- ⛔ F-06c Live R2 validation — needs Cloudflare account/bucket/token (human)
- ✅ F-08a (done; confirmed by T3.3 review) Wire `csl_storage::R2Store` into `services/api` `build_store` (removes dev-memory-store requirement) — T2.2
- ✅ F-08b (done; confirmed by T3.3 review) Swap backend batch validation for `csl_telemetry::ingest::verify_request` + Postgres `SeqGuard`; plug `csl-highlights` into `HighlightSink` — T2.2
- ☐ F-08c `DeviceTokenResponse::SlowDown` variant (T2.0); refresh-token reuse grace window; stale multipart reaper job; WS 401 vs 400 on missing upgrade
- ☐ F-08d Horizontal scale: rate limiter + realtime hub are in-process (single instance) — Postgres LISTEN/NOTIFY or Redis fan-out before multi-instance deploy
- ☐ F-08e Live Steam OpenID validation against steamcommunity.com (needs public callback URL)
- ✅ F-03a (done; confirmed by T3.3 review) Unify `windows` crate version across csl-audio (0.62) and csl-capture (T2.1)
- ☐ F-03b Contracts (T2.0): `desktop::AudioDeviceInfo`; optional `RecorderStatus.audio` [{role, level_db, peak_db, drift_ppm}] for UI VU meters
- ⛔ F-03c Hardware: verify MF AAC encoder delay (assumed 1024 samples; ≤21 ms offset if wrong) and 12-item WASAPI checklist in AGENT-03 report
- ☐ F-03d Capture multiple voice apps (currently first running of `voice_process_names`)
- ☐ F-02a Recorder: implement csl-audio → `AudioFeed` adapter; compensate AAC encoder priming via edit list (≈21 ms) — T2.1
- ⛔ F-02b Hardware: 16-step Windows checklist in AGENT-02 report (NVIDIA/AMD/Intel); AV1 not yet supported
- ✅ F-04a (done; confirmed by T3.3 review) Raise default replay buffer to 150 s (highlight finalization latency up to ~107 s + network) — T2.0
- ☐ F-04b Plugin: flush ≤ 5 s, seq monotonic; recalibrate scoring weights on real telemetry (needs live data)
- ✅ F-13a (done; confirmed by T3.3 review) Backend: serve `CSL_ADMIN_DIR` under `/admin`, `migrate` subcommand, wire R2Store (T2.2)
- ☐ F-13b Apply docs/release/tauri-bundle-config.md to tauri.conf.json (externalBin csl-recorder, updater pubkey/endpoints, NSIS hooks) after T1.07 merge
- ☐ F-13c Recorder: crash handler/minidumps, version resource; Windows tests skip without GPU/audio device
- ⛔ F-13d Repo secrets (Tauri updater key, code signing) + hosting decision (recommended: Hetzner VM + compose) — human
- ☐ F-07a Desktop integration (T2.1b/T2.3): recorder supervisor + IPC client, csl-localdb ClipRepository, csl-uploader, backend device auth + realtime WS + time sync, audio device/encoder lists; promote contracts_ext.rs types to csl-contracts
- ☐ F-07b Verify thumbnails on WebView2 (asset protocol CORS) on Windows
- ✅ F-09a (done; confirmed by T3.3 review) Backend gaps for admin: GET /v1/admin/clips/{id}; created_from/created_to filters; thumbnail URL on AdminClipItem; collection remove/reorder/rename/delete; assigned_editor_name; serve /admin + CSP header with frame-ancestors 'none'
- ✅ F-09b Unify design tokens/brand accent between apps/desktop (lime) and apps/admin (orange) — one CSL Capture brand
- ✅ F-19 (T2.8 merged) Contracts: additive `map: Option<String>` on MatchStarted / MatchContext / LiveMatch so map art can be shown truthfully (Agent 01, ADR-0011 compatible)
- ⛔ F-20 Brand assets: Diamond + Godly rank badge art (CSL)
- ✅ F-21 Medal.tv: keep CSL Capture separate (owner decision 2026-12-06, ADR-0015)
- ☐ F-22 Recorder: clip spanning an audio-device restart has audio only from restart; WER LocalDumps for fastfail/abort (Agent 02)
- ☐ F-23 Docs: crash folder name `crashes` vs `crashdumps` in docs/release/crash-reporting.md (Agent 13)
- ✅ F-24 Desktop supervisor uses `csl_capture::crash::classify_exit` for restart policy (exit 0/1/2/3/0xC…) (Agent 07)
- ✅ F-25 (T2.8 merged; sha256 verify → F-27) Backend: startup `ratelimit::validate_proxy_env()` + `quota::validate_env()`; schedule `account::process_pending_deletions` + `retention_tick`; `ApiErrorCode::ReauthRequired`; HSTS; upload content hash/MP4 sniff; global in-flight byte cap (Agent 08a/08b)
- ☐ F-26 ADR: sqlx 0.9 (MSRV 1.94) to drop rusqlite 0.32 from root lockfile (SEC-022 residual) (Agent 01)
- ✅ F-27 (T2.9 merged) Backend: async sha256 verifier job for completed uploads (design in services/api/src/integrity.rs); ranged-read sniff to verify on live R2 (Agent 08)
- ✅ F-28 (lead) Admin contracts.ts: `reauth_required` error code, `MatchContext.map`; messages for `upload_capacity` / `not_mp4` (Agent 09)
- ✅ F-29 (T2.10 merged) Telemetry: `is_valid_map_name` in `csl_telemetry::batch::validate_batch`; plugin `server.level`/`levelurl` staging check (Agent 05)
- ✅ F-30 (T2.10 merged; counter `EngineStats::ignored_stale`) Highlights: matches whose start is > 10 min old are dropped whole on backlog replay — document for plugin authors + stale-drop metric (QA-E2E-03, Agent 04)
- ✅ F-31 (T2.9 merged; single-instance, see F-08d) Realtime: push immediate `Goodbye{SessionRevoked}` on logout/delete instead of 60 s token re-check; document delay in API.md meanwhile (Agent 08)
- ☐ F-32 Privacy docs: highlight rows keep SteamID after account deletion until highlight retention expires (Agent 11)
- ✅ F-33 (e2e job added; MinIO leg open) CI: `tools/qa/e2e.sh --strict` job (PG 16 + moto/botocore) once F-27 lands; MinIO leg for signature enforcement (Agent 13)
- ✅ (T2.15) F-34 Backend: surface `EngineStats::ignored_stale`/`ignored_clock` from `EngineSink` (metrics/log warn), env var for `max_event_age_ms`; drop redundant map check in `backend_checks` once equivalence is tested (Agent 08)
- ✅ F-35 (T2.11 merged; desktop mapping in T2.12) Uploader: carry API `reason` (e.g. `not_mp4`) as typed error; honour `Retry-After` on 429 `upload_capacity`, don't count capacity waits against max_attempts, add a "waiting for capacity" status (Agent 06)
- ☐ F-36 Benchmarks: idle CPU/GPU of desktop UI with motion paused (hidden/minimised) on Windows (Agent 10)
- ⛔ F-37 Brand assets: smaller crops of format banners for the clip-viewer side card (CSL art owner)
- ✅ (T2.12 merged) F-38 Flaky: desktop Tournament "closes the device-code dialog…" test under heavy load (1/9) (Agent 07)
- ✅ F-39 (merged; e2e --strict 0 findings) QA e2e: assert sha256 mismatch → quarantine (CSL_MAINT_SHA256_INTERVAL_S=1), honest clip → verified, `clip_quarantined` pushed; drop QA-E2E-01; Goodbye wait ≈1 s; refresh-reuse + role-change revocation (Agent 12)
- ✅ (T2.12 merged) F-40 Admin: `Sha256Verification` type, `sha256_verification`/`quarantined_at` on AdminClipItem, badge/filter, 409 `quarantined` on download (Agent 09)
- ✅ (T2.12 merged) F-41 Desktop: handle realtime `clip_quarantined` (mark not uploaded, inform, no retry) (Agent 07)
- ⛔ F-42 Verify R2 `x-amz-checksum-sha256` support on multipart (needs developers.cloudflare.com allowed in network policy, or a live R2 test) (Agent 06)
- ☐ F-43 Staging run of the sha256 verifier against real R2 (cost/throughput) — needs R2 credentials (human, then Agent 08)
- ✅ F-44 (T2.13b, 30/30 under load) Flaky: csl-audio `engine::tests::threaded_engine_runs_live_volume_and_stops` failed once under heavy parallel load (Agent 03)
- ✅ T2.13a (merged) Backend round-2 fixes: SEC-202/204/207/208/209/219, SEC-013, SEC-021 (Agent 08)
- ✅ T2.13b (merged 2026-12-07; desktop follow-ups → T2.13c) Recorder/audio round-2 fixes: SEC-201 (contract), 205, 206/011, 212, 019, F-44 (Agent 02)
- ✅ T2.13c (merged 2026-12-07; Windows checks → hardware) (+ installer "Official CSL partner", F-47, P-H8) Desktop round-2 fixes: SEC-201 gate, 203 lockfile, review M-3 (round gate per match_id), m-16..m-18, 204/205/206/207/210/211/212/214/215 — after T2.12/T2.13b (Agents 07/13)
- ✅ R-M1 (T2.13a merged) Upload create holds global lock + pooled conn across R2 call (Agent 08)
- ✅ (T2.14 merged; MinIO leg of F-33 open; `security` job unblocked by T2.13c) R-M2 CI: start S3 emulator before workspace tests, fail if S3/e2e suites skip; add e2e.sh job (F-33); desktop Windows-target check (m-14); cargo audit of desktop lock, blocking (SEC-203 CI part) (Agent 13)
- ✅ R-M4 (T2.12 merged) Admin shows sha256_verification/quarantined_at; fixture drift check vs golden fixtures (Agent 09)
- ▶ (backend part ✅ T2.15; m-9 needs ADR; rest per owners below) R-m Code-review minors m-1..m-25 / nits — triage after round-2 fixes (owners per review)
- ⛔ R-CI Branch protection requiring `ci-ok`; move signing secrets to a protected `release` environment (repo settings — human, after GitHub access)
- ✅ (T2.15) F-45 Realtime: close sockets at access-token expiry with `Goodbye{token_expired}` (desktop already refreshes + reconnects) — lead default: yes (Agent 08)
- ⛔ F-46 Retention rule for match rosters/results kept after account deletion (CSL / owner decision)
- ✅ (T2.13c) F-47 Desktop: delete-dialog wording incl. kept match records (SEC-207), re-sign-in flow on `reauth_required` (SEC-204), WS 429 back-off with Retry-After, thumbnail ≥128 B (fold into T2.13c) (Agent 07)
- ✅ F-48 (merged) Privacy inventory + round-2 status updates for SEC-202/204/207/208/209/219/013/021 (Agent 11)
- ✅ (T2.15) F-49 Backend test: staff-observer case in telemetry_realtime.rs (ADR-0012a; only e2e covers it) (Agents 08/12)
- ✅ (docs/reviews/security-2026-12-round3.md: 14/19 round-2 fixed; new SEC-301 Medium blocker, SEC-302/303 Low, SEC-304..313 Info) T3.1c Security round 3 after SEC-201/203 + T2.13c land (Agent 11)
- ✅ (T2.15; BENCHMARKS T2.22: H1 re-measured independently ~3× (5.6–12 k ev/s on loaded 4 vCPU, 14–26 % below self-report), H2 self-reported) P-H1/H2 Telemetry set-based persist; admin queue ILIKE seq scans → pg_trgm/prefix (Agent 08)
- ✅ (T2.32 field, T2.36 recorder `LatencyWindow` 4.6-4.9 ns/record, 0 allocations, T2.38 desktop About row; real percentiles need the Windows run → P-WIN) P-H4 Recorder per-frame encode latency histogram in RecorderStatus (Agent 02)
- ☐ F-52 Windows hardware checklist items 27–31: pipe peer check, local-drive/junction checks, `.part` rename (T2.13b, type-checked only) (Agents 02/12, needs hardware)
- ✅ (T2.20) F-59 Desktop: wire csl-uploader `UrlPolicy::for_api` + `CSL_UPLOAD_HOSTS`, call `auth_restored()` after sign-in, show `limit_bytes`/`tier`/`next_retry_at` in UploadDetail; revoke the old session server-side on re-login (Agent 07)
- ✅ (T2.21; admin display of `expired_matches`/`state` → F-62) F-60 Backend: `EngineSink::restore` → `HighlightEngine::restore_with_config` (drop JSON patch); expose `expired_matches`/`state_counts()` in telemetry stats; switch services/api store.rs to csl-storage `streaming_sha256`/`ranged_get`, drop its LazyLock clients (Agent 08)
- ▶ (docs T2.26: docs/release/installer-open-inputs.md; human inputs open) F-61 Release: set `CSL_UPLOAD_HOSTS` if R2 uses a custom domain; legal entity name for installer copyright (currently "CSL Capture") — human input (Agent 13)
- ▶ (T2.45 review: approve with RC-1..RC-10, lead accepted incl. RC-1 in-memory key; T2.47 ✅ ADR amended; lead accepted its 7 added details (successor_armed column, random 63-bit epoch, key_unavailable before ip_mismatch, FOR SHARE successor before family + SKIP LOCKED erasure, (g) cost, IP MAC domain separation); T2.51 ✅ Agent 11 approves Decision 6 with RE-1..RE-4 (SKIP LOCKED subselect for every erasure incl. prune; (d) branch erases and commits; race-test matrix; implementation notes); next: Agent 01 applies RE-1..RE-3, Agent 08 implements after T2.48, Agent 11 reviews the implementation) F-54 m-9 refresh-token grace window (hashed tokens; reuse detection) (Agents 08/07)
- ✅ (T2.16 helpers; store.rs switch → F-60) F-55 Agent 06: move streaming SHA-256/range GET from services/api store.rs into csl-storage; uploader `ApiReason` delegates to contracts enum keeping `Other(String)`; one in-memory store
- ✅ (F-56 telemetry 49be8da; lead moved tests/integration + tools/perf; one reqwest) F-56 Agent 05: csl-telemetry (and tests/integration, tools/perf) → reqwest 0.13
- ✅ (T2.19 + lead) F-57 Agent 09: admin UI for `GET /v1/admin/stats/telemetry` and `sha256_pending`/`sha256_oldest_pending_at`
- ✅ (backend T2.17; runbook docs/release/ops-alerting.md + infra/deploy/poll-admin-alerts.sh T2.26; credential → F-64) F-58 Ops: alert on `sha256_oldest_pending_at` age and `ignored_stale` growth; export `maintenance::job_panics()` (Agents 08/13)
- ✅ (T2.17: stored in JSONB; `AdminClipItem.contains_private_audio` flag, server does not reject) F-53 Backend: store `AudioTrackInfo.sources` (SEC-201) with clip metadata (Agent 08)
- ✅ (T2.18: post-match snapshot 63.9 KB→3 KB per server; reproduced byte-exact by Agent 10 in T2.22) P-H5 Highlights: prune ended-match state (Agent 04)
- ☐ P-H6 Replay-cap sizing guidance for 1440p144 / 4K60 in UI (Agents 07/02)
- ✅ (T2.13c: home 15.7 % → 0.5 % core p50 in headless Chromium; WebView2 confirm → F-36) P-H8 Home screen infinite CSS animations ~15 % core in software-GL Chromium — reduce; confirm on WebView2 (F-36) (Agent 07)
- ⛔ P-WIN Run docs/perf/windows-benchmark-plan.md on NVIDIA/AMD/Intel hardware (human: hardware)
- ✅ (T2.16; desktop wiring → F-59) F-50 Uploader: typed `limit_bytes`/`tier` on UploadFailure; expose capacity-wait next-retry time in QueueEntry; auto-retry honours Retry-After for `daily_upload_cap`; decide auto re-queue of auth-failed uploads after re-login (Agent 06)
- ✅ (T2.17 backend, T2.19 admin UI) F-51 Backend: optional `sha256_verification=` filter on /v1/admin/highlights (Agent 08)
- ✅ F-09c Make admin dev fixtures game-consistent (no 1v3 clutch in 1v1 etc.)

## Release blockers from security round 2
- ✅ (T2.13b recorder/contracts, T2.13c desktop gate, T2.17 server flag) SEC-201 Voice can reach uploads via the Mix track when "voice in mix" is on — fail closed (Agents 01/03/07) — before tournament pilot
- ✅ (T2.13a merged) SEC-202 Staff sockets get live enemy info — ADR-0012a: staff follow player view (Agent 08) — before tournament pilot
- ✅ (T2.13c: audit 0 vulns, deny ok) SEC-203 Desktop Cargo.lock advisories + CI must audit it and fail (Agents 07/13) — before first public build

## Release blockers from security round 1 (must close before pilot)
- ☐ SEC-001 (H) Steam login state not bound to browser → `__Host-` cookie checked on callback; staff sessions shorter (SEC-005) — Agent 08
- ☐ SEC-002 (H) Forged verified highlights → ADR-0014 server-authored highlights — Agent 08 (+contracts)
- ☐ SEC-003 (H) Live enemy info to players → ADR-0012 — Agent 08 realtime + Agent 07 tournament view
- ☐ SEC-004 (H) Voice/mic default on → ADR-0013 — contracts defaults + Agent 02 mix routing + Agent 06/07 upload stripping
- ☐ SEC-006/007 (M) Part-size not bound in presign; 50 GiB free quota → sign Content-Length, tiered quotas — Agent 06/08
- ☐ SEC-008 (M) Rate limiter IPv6 rotation / O(n) scan → /64 bucketing, sharded LRU — Agent 08
- ☐ SEC-009 (M) Account deletion/export, retention — Agent 08 + Agent 09
- ✅ SEC-015/016 (L) fixed (T2.0, T2.7); regression tests un-ignored
- ☐ Supply chain: rusqlite ≥ 0.41 (RUSTSEC-2026-0459), `cargo update` ctutils (RUSTSEC-2026-0385); adopt proposed deny.toml
- ☐ Security round 2: apps/desktop + apps/admin (now merged)
- ☐ F-09d Admin: refetch expired thumbnail URLs; decode PATCH collection response; hover preview placement on last row
- ✅ T2.22 BENCHMARKS.md: record H1/H2/H5/H8 and independently re-measure H1/H5 (Agent 10)
- ✅ (T2.23 recorder/contracts, T2.24 desktop toggle+warning+gate tests; Windows hardware run pending) SEC-301 Game-audio system-loopback fallback captures Discord, labelled Game-only — classify errors, opt-in fallback (default off), stamp {game, voice}, status field; desktop UI after (Agents 02/03, then 07) — **release blocker before pilot**
- ✅ (T2.20, desktop-side owner record; uploader owner field optional) SEC-302 Upload queue not bound to account (survives sign-out/deletion) (Agent 07; uploader owner field optional, Agent 06) — before first public build
- ✅ (T2.20) SEC-303 Turning off voice uploads does not affect already-queued items (Agent 07) — before first public build
- ▶ (✅ SEC-304 desktop, SEC-306, SEC-309, SEC-312, SEC-313; open SEC-305, 307, 308, 310, R2 wildcard host list) SEC-304..313 Info items — rest triaged per round-3 table (SEC-305 server-side sniff, SEC-306 admin badge for non-Mix sources, SEC-307 stats signal, SEC-308 post-shutdown socket, SEC-309 activation timeout lifetime, SEC-310 dest symlink, SEC-311 keep written partner confirmation)
- ☐ SEC-311 (human) Keep written confirmation of the CSL partnership on file before release
- ☐ Windows hardware run of SEC-205/206/301 checks (round 3 §6) before pilot (human hardware, Agents 02/12)
- ☐ P-RERUN Re-run H1/H2 on a quiet host, ≥3 runs each, queue query plans logged; re-run H8 idle; `cpusplit.sh` per-database PG accounting (Agent 10)
- ✅ (T2.25; SEC-306 badge rule lead 868c4f4) F-62 Admin: show `expired_matches` and `state` summary on the telemetry page; per-track badge also for non-Mix `sources` (SEC-306); SEC-301 fallback status if surfaced to staff (Agent 09)
- ✅ (T2.27) SEC-PRIV Update docs/security/privacy-data-inventory.md row 13 for the SEC-301 opt-in fallback (Agent 11)
- ✅ (T2.26: docs/release/dev-loopback.md, CI check-release-features.sh + assert-release-guard.sh) R-DEV dev script `tauri dev --features dev-loopback`; never pass --features in release; release `CSL_UPLOAD_HOSTS` explicit list (Agent 13)
- ✅ (T2.28 desktop, T2.29 uploader; pinned by sec3_304) F-63 SEC-304 residual: drop the `*.r2.cloudflarestorage.com` wildcard when `CSL_UPLOAD_HOSTS` is set at build time (desktop url_policy + csl-uploader) (Agents 07/06)
- ▶ (ADR-0016; T2.46 ✅ backend, migration `20261215100001_adr0016_monitoring_credentials`; T2.52 ✅ poller + runbook (also fixed the verifier-backlog alert that could never fire: Unix-ms parsing); admin page ✅ T2.53) F-64 Read-only admin monitoring credential (access tokens are 15 min; no service account) — needs design/ADR; fix services/api/README.md wording, point it at docs/release/ops-alerting.md (Agent 08)
- ☐ (human) Set repository variable `CSL_UPLOAD_HOSTS` before the first release
- ✅ (T2.24) SEC-314 System-loopback refusal message blamed "Voice in the mix"; desktop gate test with a `Game (system loopback)` file
- ✅ (T2.28) SEC-315 Desktop: confirm before adopting owner-unknown (pre-T2.20) uploads; delete `upload_local` owner record on cancel, finished upload, account deletion (Agent 07)
- ✅ (T2.28 desktop, T2.31 admin) SEC-310 Brand-art copy: remove destination or `lstat` before `writeFileSync` (both vite configs) (Agents 07/09)
- ▶ (T2.30: SEC-307 ✅ delayed stats, SEC-308 ✅ 503 after shutdown; SEC-305 parser only → F-65) SEC-305/307/308 Backend: server-side audio sniff vs client-declared sources; live per-server counters on stats endpoint; socket opened after shutdown goodbye (Agent 08)
- ✅ (T2.33 4779ca2; CI assert-release-guard.sh covers it) SEC-304c csl-uploader `dev-loopback` needs the same release `compile_error!` guard as the desktop (Agent 06)
- ✅ (T2.32 contracts, T2.33 storage tap, T2.35 backend verifier + migration `20261212100001_t235_file_audio_check`, T2.37 admin "declared vs found") F-65 SEC-305 wiring: chunk callback on csl-storage `streaming_sha256` (Agent 06), verifier runs `mp4_tracks::Mp4Scanner`, migration + admin item (Agents 08/09); handler-name vocabulary in csl-contracts `audio_names` (Agent 01)
- ✅ (T2.39 77dd3c1: scanner skips boxes by length up to the object size; `moov` buffer cap 16 MiB) F-66 SEC-305 follow-up: non-faststart MP4s are checked (Agent 08)
- ✅ (T2.39 9f2a27e: `csl-api recheck-file-audio [LIMIT]`, separate recheck flag, sha256 state untouched; runbook in docs/release/ops-alerting.md) F-67 file audio check for clips verified before T2.35 (Agents 08/13) — ops: run once after deploy
- ☐ F-68 Optional: show the file-audio recheck backlog in `GET /v1/admin/storage` (additive contract field) (Agents 01/08/09)
- ✅ Review 2026-12-07 (docs/reviews/review-2026-12-07-t232-t239.md: 0 critical, 0 high, 2 medium, 6 low, 7 nit). R-01/R-03/R-04/R-05/R-10/R-11/R-14/R-15 ✅ T2.42 (R-12 documented; migration `20261214100001_t242_recheck_followup`); R-02/R-06/R-09 ✅ T2.43; R-08 ✅ T2.44 45616d0 (uploader build.rs refuses `dev-loopback` when PROFILE=release, incl. debug-assertions and custom profiles), R-13 ✅ documented in TESTING.md; optional desktop build.rs copy (defence in depth only; the uploader guard already blocks it) → Agent 07 backlog; R-07 lead: documented in assert-release-guard.sh, desktop guard pinned by `sec3_ok_211`; ADR-0013 amendment 3 note for R-02/R-03 ✅ lead; runbook updated in ops-alerting.md
- ✅ (T2.48 5387acd, e11030b) D17-04(i)/D17-11 present-day refresh fixes: re-read the token family after the `FOR UPDATE` lock in `rotate_refresh`; `Cache-Control: no-store` on token responses 
- ✅ (T2.49 0dfc058; also transient refresh errors no longer sign out or pause uploads as "sign in again") D17-09 desktop keeps the old refresh token in memory when the credential-store write fails (reuse trap) (Agent 07)
- ✅ (T2.50 7ed711c; same-token retry flag off until ADR-0017 ships) F-70 Admin cross-tab refresh coordination (Web Locks + BroadcastChannel keyed by SHA-256 of the refresh token, never the old token) and 408 retry — with ADR-0017 condition (g) the window never covers duplicated admin tabs, so this is the only fix for them (Agent 09)
- ✅ (T2.53; re-login on reauth_required loses form input: no in-place step-up yet) F-71 Admin page for monitoring credentials (create with step-up, show token once, list, revoke, last used) per ADR-0016 Agent 09 checklist (Agent 09)
- ✅ (T2.56 d1f2a73) F-72 QA: `tools/qa/e2e.sh` defaults to DB `csl_qa_e2e` and moto port 5131, so two concurrent runs (lead verification + an agent) drop each other's database and fail spuriously (seen twice on 2026-12-07; passes alone). Default to a per-run DB name and a free port (Agent 12)
- ⏸ (needs the user's go-ahead: the CI-workflow change was blocked by the session's permission check on 2026-12-07; not retried) F-69 Windows CI: a `cargo check --target x86_64-pc-windows-msvc` job for crates on reqwest 0.13 (`aws-lc-sys` needs a Windows C toolchain; not buildable in the Linux container) (Agent 13)
