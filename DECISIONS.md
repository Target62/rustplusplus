# Architectural Decision Records

Format: ADR-NNNN — title · status · date · context → decision → consequences.
Breaking changes to shared contracts require a new ADR **before** implementation.

## ADR-0001 — Tauri v2 + Rust core for the desktop app · Accepted · 2026-12-06
Context: needs native low-level capture, small footprint, premium UI. Electron costs
~150–300 MB RAM and a Chromium per app; Qt/C++ slows UI iteration.
Decision: Tauri v2 (WebView2 on Windows) with a Rust core; UI in React + TypeScript + Vite.
Consequences: one language (Rust) for engine, desktop core and backend; WebView2 runtime is
required (bundled bootstrapper in installer).

## ADR-0002 — Recorder runs as a separate child process · Accepted · 2026-12-06
Context: GPU driver faults/TDRs and encoder bugs must not take down the UI or lose the library.
Decision: `csl-recorder.exe` hosts capture/encode/audio; desktop supervises it over a named
pipe (length-prefixed JSON, `csl_contracts::recorder`), restarts with exponential backoff.
Consequences: small IPC cost (control plane only — no frames cross the boundary).

## ADR-0003 — `csl-contracts` is the single source of wire truth · Accepted · 2026-12-06
Decision: all cross-component types live in `crates/csl-contracts` (serde JSON, snake_case,
internally tagged enums with `"type"`, SteamIDs as strings). TS mirrors are generated/checked.
Consequences: contract changes go through Agent 01 review + ADR when breaking.

## ADR-0004 — Media Foundation hardware MFTs as the primary encoder path · Accepted · 2026-12-06
Context: must support NVENC, AMF, Quick Sync. Options: vendor SDKs individually (3 integrations,
NVENC SDK licensing headers), FFmpeg (LGPL DLL bundling, larger surface), Media Foundation
(OS-provided, vendors ship hardware MFTs wrapping NVENC/AMF/QSV, D3D11 zero-copy input).
Decision: MF hardware MFTs selected by vendor id, D3D11 texture input via
`IMFDXGIDeviceManager`; behind a `VideoEncoder` trait.
Consequences: one integration covers three vendors; vendor-specific tuning knobs limited to
`ICodecAPI`. A native NVENC backend may be added later if benchmarks justify (ADR-0005 TBD).

## ADR-0006 — Highlights computed server-side from signed telemetry · Accepted · 2026-12-06
Context: clutch/team-wipe need global match state; client-side CV is expensive and spoofable;
game memory reading is forbidden (EAC, fairness).
Decision: authorized server plugin → HMAC-signed telemetry → backend `csl-highlights` engine →
WebSocket push to the player's desktop → local save from replay buffer.
Consequences: auto-clipping requires CSL to run the plugin on tournament servers and the
desktop to be online. Manual hotkey clips work offline. Clock sync (NTP-style over WS) is
needed; pre/post-roll absorbs residual error.

## ADR-0007 — Pure-Rust MP4 muxer · Accepted · 2026-12-06
Decision: implement a focused ISO-BMFF muxer (avc1/hvc1/av01 + mp4a, faststart) inside
`csl-capture` instead of linking FFmpeg. Validated against `ffprobe` in tests.
Consequences: small, auditable, cross-platform testable; we own correctness.

## ADR-0008 — Backend: Rust axum + sqlx + PostgreSQL; desktop: rusqlite · Accepted · 2026-12-06
Decision: axum 0.8, sqlx (runtime queries + migrations), Postgres 16; desktop local DB via
rusqlite (bundled SQLite, WAL mode).

## ADR-0009 — R2 via S3 API with server-issued presigned multipart URLs · Accepted · 2026-12-06
Decision: backend holds R2 credentials (env/secret manager); desktop receives per-part
presigned PUT URLs (≤15 min). Lightweight presigning (`rusty-s3`, sans-IO) + `reqwest`.
Tests run against an S3-compatible emulator (moto server) since R2 credentials are not yet
available. Consequences: live R2 validation is an explicit pending milestone.

## ADR-0010 — Auth via Steam OpenID 2.0 + device flow · Accepted · 2026-12-06
Decision: Steam OpenID (no Steam Web API key needed for identity; optional key for profile
names/avatars), desktop device-code pairing, opaque tokens hashed (SHA-256) at rest.
