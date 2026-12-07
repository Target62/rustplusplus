# CSL Capture — Architecture

Status: v0.1 (bootstrap). Owner: Agent 01 (Systems Architecture) / Lead Orchestrator.
Decision records: DECISIONS.md. Wire contracts: `crates/csl-contracts` + API.md.

## 1. Product summary

CSL Capture is a Windows desktop application for competitive Rust players in CSL tournaments
(8v8.gg; NA/EU; 1v1, 2v2, 5v5, 8v8). It continuously records gameplay into a low-overhead
replay buffer, automatically saves clips of highlights detected from **authoritative
server-side tournament telemetry**, uploads them to Cloudflare R2, and feeds a staff-only
admin dashboard for content production.

## 2. System context

```
 ┌───────────────────────── Player PC (Windows 10 2004+/11) ─────────────────────────┐
 │                                                                                   │
 │  RustClient.exe (EAC)          csl-recorder.exe (child process)                   │
 │   ▲  (never touched)            WGC capture ─► D3D11 ─► MF HW encoder (NVENC/     │
 │   │  OS compositor only          AMF/QSV) ─► encoded ring buffer ─► MP4 muxer      │
 │   │                             WASAPI process-loopback (game, voice) + mic        │
 │   │                                 ▲  named pipe, length-prefixed JSON            │
 │   │                                 ▼                                              │
 │  CSL Capture.exe (Tauri v2 shell, Rust core)                                       │
 │   · supervises recorder (restart on crash)   · local SQLite (csl-localdb)          │
 │   · realtime WS client + time sync           · upload queue (csl-uploader)         │
 │   · hotkeys, tray, notifications             · WebView2 UI (React, apps/desktop)   │
 └───────────────▲──────────────────────────────────────────────▲─────────────────────┘
                 │ HTTPS REST + WSS (bearer)                     │ HTTPS PUT presigned URLs
                 ▼                                               ▼
 ┌──────────── CSL Capture Cloud ─────────────┐        ┌──────────────────────────┐
 │ csl-api (axum)  ── PostgreSQL               │        │ Cloudflare R2 bucket     │
 │  · Steam OpenID login, sessions, RBAC       │──S3───►│ clips/{user}/{clip}.mp4  │
 │  · telemetry ingest (HMAC verified)         │ API    │ lifecycle rules          │
 │  · highlight engine (csl-highlights)        │        └──────────────────────────┘
 │  · realtime fan-out (WebSocket)             │
 │  · R2 multipart orchestration (csl-storage) │◄── apps/admin (staff dashboard, SPA)
 └───────────────▲─────────────────────────────┘
                 │ HTTPS, HMAC-signed batches
 ┌───────────────┴─────────────────────────────┐
 │ Rust dedicated server (CSL-operated)        │
 │  Oxide/Carbon plugin `CSLTelemetry` (C#)    │
 │  kills, downs, rounds, teams, match state   │
 └─────────────────────────────────────────────┘
```

## 3. Components and ownership

| Path | Component | Owner agent | Language |
|---|---|---|---|
| `crates/csl-contracts` | Shared wire types | 01 Architecture | Rust |
| `crates/csl-capture` | Recorder engine + `csl-recorder` binary | 02 Recording | Rust (+`windows` crate) |
| `crates/csl-audio` | Audio capture/mix/encode | 03 Audio | Rust (+`windows`) |
| `crates/csl-clock` | One shared capture clock (QPC on Windows, one process anchor elsewhere) for video and audio stamps (T2.75, review m-22) | 02 Recording, 03 Audio | Rust (+`windows`) |
| `crates/csl-highlights` | Highlight detection & scoring | 04 Highlights | Rust (pure) |
| `crates/csl-telemetry` | Telemetry signing/verify, CSL adapters | 05 CSL Integration | Rust |
| `plugins/oxide-csl-telemetry` | Rust server plugin | 05 CSL Integration | C# (Oxide/Carbon) |
| `crates/csl-storage` | R2 multipart + presign (server side) | 06 Cloud | Rust |
| `crates/csl-uploader` | Desktop upload queue | 06 Cloud | Rust |
| `infra/` | Terraform (R2, lifecycle), deploy | 06 Cloud / 13 DevOps | HCL, Docker |
| `apps/desktop` | Tauri shell + React UI | 07 Desktop UI | Rust + TS |
| `crates/csl-localdb` | Local SQLite | 08 Backend & DB | Rust |
| `services/api` | Backend API | 08 Backend & DB | Rust |
| `apps/admin` | Staff dashboard | 09 Admin | TS (React) |
| `tools/bench`, BENCHMARKS.md | Benchmarks | 10 Performance | Rust/PowerShell |
| SECURITY.md, audits | Security | 11 Security | — |
| `tools/qa`, TESTING.md | Test infra & verification | 12 QA | mixed |
| `.github/`, installers, updater | CI/CD | 13 DevOps | YAML |

## 4. Recording pipeline (Agent 02)

1. **Capture**: Windows.Graphics.Capture (`GraphicsCaptureItem` from the game's HWND via
   `IGraphicsCaptureItemInterop::CreateForWindow`), free-threaded frame pool, D3D11 device on
   the same adapter as the game's display. No injection, no hooks, no game memory access.
   Fallback: monitor capture. (DXGI Desktop Duplication is a secondary fallback.)
2. **Convert/scale**: GPU only. BGRA→NV12 via `ID3D11VideoProcessor` (or a compute shader),
   optional downscale. Frames never touch system memory on the hot path.
3. **Encode**: Media Foundation hardware MFTs enumerated with `MFTEnumEx(
   MFT_ENUM_FLAG_HARDWARE)`, selected by vendor (`VEN_10DE` NVIDIA NVENC, `VEN_1002` AMD AMF,
   `VEN_8086` Intel QSV), fed D3D11 textures through `IMFDXGIDeviceManager` (zero copy),
   async MFT event model. H.264 default, HEVC/AV1 when supported. Software MFT fallback.
   Encoder abstraction (`trait VideoEncoder`) allows a native NVENC SDK backend later (ADR-0005).
4. **Pacing**: frames are timestamped with QPC at capture; a pacer emits at the target fps
   (duplicating the last frame on static scenes, dropping when the game exceeds target fps).
5. **Replay buffer**: encoded access units kept in a memory ring buffer bounded by duration
   *and* bytes; eviction is GOP-aligned so the buffer always starts at a keyframe.
   Audio AAC frames are held in parallel per-track rings on the same capture clock.
6. **Save**: on `SaveClip`, snapshot the range (start snapped back to keyframe), mux to MP4
   (pure-Rust muxer, `moov` at front) on a background thread with low I/O priority, write to
   `*.part`, fsync, rename. Track layout: video, A0 Mix, A1 Game, A2 Voice, A3 Mic.
7. **Process isolation**: the engine runs in `csl-recorder.exe`, a child of the desktop app.
   GPU driver crashes/TDRs or encoder faults kill only the recorder; the desktop supervisor
   restarts it with backoff and surfaces a notification. `DeviceRemoved` is handled in-process
   by rebuilding the D3D device when possible.

Platform-independent parts (ring buffer, pacer, muxer, IPC framing) are pure Rust and tested
on Linux CI; Windows-only parts are `#[cfg(windows)]` and type-checked with
`cargo check --target x86_64-pc-windows-msvc`, then exercised on Windows CI / hardware.

## 5. Audio pipeline (Agent 03)

* Game and voice apps: WASAPI **process loopback** (`ActivateAudioInterfaceAsync` with
  `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, include target process tree), Windows 10
  2004+ (build 19041). Fallback (opt-in, `audio.allow_system_loopback_fallback`, default off;
  SEC-301, ADR-0013 amendment 2): system loopback of the default render endpoint into the Game
  track. That captures every app's sound (Discord included), so its frames are labelled
  `[game, voice]` (track name `Game (system loopback)`) and are stripped from uploads like voice.
  With the fallback off, Game records nothing on unsupported systems. Only `E_NOTIMPL`,
  `REGDB_E_CLASSNOTREG` and the build check count as unsupported; other activation errors are
  retried with back-off. `RecorderStatus.game_audio_mode` reports the active mode.
* Voice (T2.90, F-03d): process loopback of the root of every running app in
  `audio.voice_process_names` (one client per distinct process tree, trees containing the game
  excluded, at most 4), each aligned and drift-corrected separately and summed into the Voice
  track (−1 dBFS limiter, limited frames counted); a voice app starting or quitting adds or
  removes its input without restarting the track. Voice never falls back to system loopback.
* Audio track names in the MP4 (`hdlr`) are self-describing (`Mix (Game + Voice)`, `Game`,
  `Game (system loopback)`, …) and defined once in `csl_contracts::audio_names`; the recorder
  writes them, and the upload strip and the backend's file check (SEC-305) read them, fail
  closed (ADR-0013 amendments 1 and 3).
* Microphone: WASAPI shared-mode capture of the selected endpoint.
* All sources timestamped against QPC (`IAudioCaptureClient::GetBuffer` QPC position),
  resampled to 48 kHz float stereo; drift corrected by an adaptive resampler that steers the
  ratio from the source clock vs. QPC error (PI controller), and silence is synthesized for
  gaps so tracks never drift over multi-hour sessions.
* Mix bus applies per-source gain; tracks encoded with MF AAC encoder (AAC-LC 48 kHz).

## 6. Highlights (Agent 04) — telemetry first

Highlights are computed **server-side** by `csl-highlights` from authoritative telemetry,
because clutches and team wipes require full match state no single client has. The engine
keeps per-match state (rosters, alive sets, rounds, streaks), detects Kill, MultiKill,
KillStreak, Clutch, TeamWipe, RoundWin, MatchWin, Headshot, LongShot, scores them, sizes the
window dynamically (pre-roll scales with action length), merges overlapping windows per
player, and debounces (highlights finalize only after post-roll elapses so a triple kill
produces one clip, not three). The backend pushes `HighlightDetected` to the player's
desktop (in `postgres` cluster mode from the one engine leader, through the bus, §8), which
converts server time to capture time (`ClockMapping`) and saves.
Manual hotkey clips are always available locally. No computer vision is required for the
core product; any future CV must run off the game process and never read game memory.

## 7. CSL integration (Agent 05)

* **Telemetry source**: an Oxide/Carbon plugin installed by CSL on tournament servers
  (authorized, server-side). It batches events and signs them with a per-server secret
  (HMAC-SHA256) issued when an admin registers the server in the dashboard.
* **Match identity**: plugin emits `MatchStarted` with rosters (SteamIDs) and optional
  `external_ref` (CSL/8v8.gg match id). Backend creates a `MatchId` and links players to
  users by SteamID.
* **CSL directory**: we do **not** know of a public CSL/8v8.gg API. `csl-telemetry` defines
  a `CslDirectory` trait (player/team/tournament lookup, account linking) with (a) a
  `StaticDirectory` driven by admin-entered data and (b) an `HttpCslDirectory` against the
  *proposed* API in `docs/csl-integration-spec.md`, to be implemented by CSL. Blocker: CSL
  infrastructure access (see PROGRESS.md §Blockers).

## 8. Cloud & storage (Agents 06, 08)

* Backend: Rust `axum`, `sqlx` + PostgreSQL 16, migrations in `services/api/migrations`.
* Auth: Steam OpenID 2.0 (verified server-side with `check_authentication`), desktop uses a
  device-code flow; short-lived access tokens (15 min, opaque, hashed at rest) + rotating
  refresh tokens. Roles: player, editor, admin.
  * ADR-0017 (implemented in T2.55, off by default): an idempotent retry window (30..=120 s,
    enabled once a deployment's client-IP resolution is verified) on refresh rotation for
    lost responses. Reuse detection is kept. Successor tokens are HMAC-derived under an
    ephemeral in-memory key ring (never persisted, never shared between instances), so the
    server stores hashes only and a restart or another instance falls back to today's reuse
    behaviour.
  * ADR-0016 (implemented in T2.46): read-only monitoring credentials (`csl_mon_…`, not users)
    for alert pollers, accepted only on `/v1/monitor/*`.
* **Deployment model (ADR-0018; phases 0–2 implemented).** `services/api` runs as **exactly
  one instance until ADR-0018 phase 3**: the deploy files run one machine (Fly) or one `api`
  service (compose). Phase 3 allows N = 2, and N = 3 after a load test at N = 3. Its gate is the
  two-instance CI suite, Agent 10's measured budget, Agent 11's implementation reviews, the
  leader, job, queue and disk alerts, and the documented deployment prerequisites (a dedicated
  database role, `CONNECT` revoked from `PUBLIC`, a direct session endpoint).
  `CSL_CLUSTER_MODE` picks one of two modes. The wire is the same in both (ADR-0003), apart from
  the additive `cluster` health object, which only `postgres` mode sends.
  * `single` (the default): one process holds all realtime and engine state. Pushes go through
    the in-process hub (`services/api/src/hub.rs`), the highlight engine and the maintenance
    loop run in the process, and the health counters are the process's own. A guard connection
    holds the session advisory lock `CSLSINGL`, plus the engine and maintenance role locks, and
    logs `error` every 60 s while another `single` instance uses the same database.
  * `postgres` (starts since phase 2): instances share state through PostgreSQL only (ADR-0008;
    no Redis). Revocations, highlights, quarantine notices and the match fan-out reach every
    instance through `LISTEN/NOTIFY` on `csl_cluster_v1`. Payloads are ids-only hints, ingest
    writes an outbox row, and catch-up recovers lost notifications. Each instance holds a
    listener and a leader session on a session-capable URL (`CSL_DATABASE_SESSION_URL`), that
    is, two connections more than its pool. The highlight engine runs on the engine leader and
    the maintenance jobs on the maintenance leader. Each leader is elected by a session advisory
    lock, and engine writes are fenced by an ownership check inside the statement. Telemetry
    stats and job-panic counters are cluster-wide. The optional `cluster` health object reports
    live instances, leader presence, job ages, notification-queue usage and configuration
    mismatches. `/health/ready` answers 503 when only this instance's bus has failed, and after
    15 s of 503 its sockets get `Goodbye{server_shutdown}`. `CSL_WS_REVALIDATE_S` is capped at
    60 s; it is the backstop for a revocation the bus did not deliver.
  * Per instance in both modes: the rate limits and the realtime socket caps, so N × each per
    client (ADR-0018 Decision 3; the accepted bound for N ≤ 3), and the ADR-0017 key ring, so
    the retry window covers about 1/N of lost responses.
  * The mode is changed only while one instance runs. Rollout: deploy in `single`, switch to
    `postgres`, then scale. Rollback: scale to one instance, then switch to `single`.
* Uploads: desktop registers clip → backend `CreateMultipartUpload` on R2 → desktop requests
  presigned `UploadPart` URLs (≤15 min TTL, scoped to one object/part) → PUTs parts directly
  to R2 → backend `CompleteMultipartUpload` and verifies size. **The desktop never holds R2
  credentials.** Dedupe by (owner, sha256). Resume by `ListParts`.
* Admin downloads: presigned GET URLs (≤10 min) for original-quality files.
* R2 lifecycle: abort incomplete multipart uploads after 3 days; non-highlight clips expire
  per retention policy; staff-approved content kept.

## 9. Desktop app (Agent 07)

Tauri v2 (Rust core + WebView2), React 19 + TypeScript + Vite, CSS custom-property design
tokens (no heavyweight UI kit). Rust core owns all I/O; the UI talks only via typed Tauri
commands/events (API.md §Desktop). System tray, global hotkeys, native toasts, autostart,
updater (signed). Idle UI must cost ~0% CPU: no polling loops in the UI; status is pushed.
`apps/desktop/src-tauri` is a separate Cargo package excluded from the root workspace's
default build on Linux CI (needs WebKitGTK); it is checked for the Windows target.

## 10. Admin dashboard (Agent 09)

SPA (React + TS + Vite) served as static files by the backend under `/admin`, cookie-less
bearer auth via the same Steam login, requires `editor`/`admin` role. Features: highlight
queue with filters (tournament, match, team, player, kind, score), previews (presigned GET),
approvals, editor assignment, recap collections, storage analytics.

## 11. Cross-cutting

* **Logging**: `tracing` everywhere; desktop logs rotate in `%LOCALAPPDATA%\CSL Capture\logs`.
* **Crash reporting**: minidumps for the recorder via Windows Error Reporting LocalDumps
  configuration + panic hook writing a report; uploaded only with user consent.
* **Performance budget**: < 3–5 % average FPS loss at 1080p/60 on supported HW
  (NVIDIA GTX 16-series+/RTX, AMD RX 5000+, Intel Arc/UHD 7xx+). Recorder CPU < 3 % of one
  core budget averaged; RAM = buffer bytes + < 150 MB.
* **Security**: see SECURITY.md. No game memory access, no injection, no overlays drawn into
  the game process.
