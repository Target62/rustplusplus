# Changelog
All notable changes to CSL Capture. Format: Keep a Changelog; versions: SemVer.
Nothing has been released yet; everything below is unreleased and has not run on Windows
hardware (see PROGRESS.md).

## [Unreleased]
### Added
- P0: Cargo workspace, `csl-contracts` shared wire types (telemetry, highlights, clips,
  settings, recorder IPC, realtime WS, REST DTOs, desktop DTOs), architecture & ADRs.
- P1/P2: recorder (WGC/D3D11 capture, Media Foundation encoders, replay buffer, MP4 muxer),
  separate audio tracks (WASAPI process loopback, microphone, opt-in system-loopback fallback),
  telemetry-first highlights, signed CSL telemetry and directory adapters, R2 presigned multipart
  uploads with a resumable desktop queue, backend API (axum + PostgreSQL, RBAC, realtime),
  desktop app (Tauri v2) and staff admin dashboard with the CSL brand, CI/CD and installer config.
- SEC-305: server-side check of the audio track labels in each uploaded MP4, run during SHA-256
  verification; staff see declared vs labels in file; `csl-api recheck-file-audio` for clips
  verified earlier (migrations `20261212100001`, `20261213100001`, `20261214100001`).
- P-H4: `RecorderStatus.encode_latency_histogram` (rolling 10 s p50/p95/p99/max), shown in the
  desktop under Settings, About.
- ADR-0016: read-only monitoring credentials (`/v1/monitor/storage`, `/v1/monitor/telemetry`),
  admin Monitoring page, alert poller `infra/deploy/poll-admin-alerts.sh` with `--self-test`
  (migration `20261215100001`).
- Admin: cross-tab refresh coordination (Web Locks + BroadcastChannel), "Labels unreadable" and
  "Undeclared voice" queue chips.

### Changed
- One handler-name vocabulary (`csl_contracts::audio_names`) shared by the recorder and backend.
- One `reqwest` (0.13) across the workspace, tests and tools.
- Desktop: a rotated sign-in is kept even if the OS credential store write fails; transient
  refresh failures (timeouts, 408, 429, 5xx) no longer sign out or pause uploads as "sign in
  again".
- `tools/qa/e2e.sh` and `verify-all.sh` use a per-run database and a free moto port.

### Security
- Refresh rotation re-reads the token family after the row lock (no new pair for a family revoked
  meanwhile); token responses carry `Cache-Control: no-store` and `Pragma: no-cache`.
- `dev-loopback` (loopback http storage) is refused in any release-profile build of the uploader
  and the desktop.
- `serde_json` 1.0.157 (RUSTSEC-2026-0649).
- File audio recheck quarantines a clip whose stored bytes no longer match its verified SHA-256.
