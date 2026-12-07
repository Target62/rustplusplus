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
- ADR-0017 refresh retry window (migration `20261216100001`): a refresh retried after a lost
  response gets the identical token pair instead of revoking the session. **Off by default**
  (`CSL_REFRESH_GRACE_S=0`); enable only after the runbook gate in `infra/deploy/README.md`.
- Maintenance job `upload_reaper`: uploads stuck in `created`/`uploading` past the bucket's
  multipart lifecycle (default 3 days) are aborted, the clip reset and its quota released.
- Desktop/admin: admin thumbnails refetch once when their presigned URL expired; the collection
  PATCH response is validated; hover preview flips above near the viewport bottom.
- Admin: cross-tab refresh coordination (Web Locks + BroadcastChannel), "Labels unreadable" and
  "Undeclared voice" queue chips.
- API: ADR-0018 phase 0. `CSL_CLUSTER_MODE` (`single`, the default and only supported mode;
  `postgres` refuses to start until phases 1-2) and `CSL_DATABASE_SESSION_URL`; a guard session
  holds an advisory lock so a second `single` instance on the same database logs an error; new
  tables `realtime_outbox`, `api_instances`, `engine_stats_snapshots`, `maintenance_runs`
  (unused in `single` mode, expand-only migration). One extra database connection per instance.
- Recorder audio: the Voice track captures every running voice app listed in
  `audio.voice_process_names` (up to 4, mixed with a −1 dBFS limiter); apps starting or quitting
  mid-recording are added or removed without restarting the track.
- API: ADR-0018 phase 1a, inactive in the default `single` mode: cross-instance bus over
  PostgreSQL `NOTIFY` with a re-run on a full notification queue, listener with heartbeat and
  readiness (`/health/ready` 503 "cluster bus unavailable" only in `postgres` mode), catch-up.
- API: ADR-0018 phase 1b, inactive in `single` mode: revocations, quarantine notices and
  ingest announcements cross instances through the bus (outbox with `event_matches`); a listener
  outage of 30 s with a healthy peer ends live sessions once so clients reconnect elsewhere.
- API: ADR-0018 phase 2. `CSL_CLUSTER_MODE=postgres` now starts: leader election over a
  dedicated session with lease checks and fenced writes; the highlight engine and maintenance jobs
  run on the leader only; `GET /v1/admin/storage` and `/v1/monitor/storage` carry an optional
  `cluster` object in that mode (absent in `single` mode). Running more than one instance is not
  supported yet: the deploy files keep exactly one machine until phase 3.
- Desktop: the voice apps setting explains that up to 4 apps are recorded and a game launcher
  never is. Recorder: the "audio feed stopped" log line carries wake-ups/s, emission lateness,
  limiter counts and voice input counts.

### Changed
- One handler-name vocabulary (`csl_contracts::audio_names`) shared by the recorder and backend.
- One `reqwest` (0.13) across the workspace, tests and tools.
- Desktop: a rotated sign-in is kept even if the OS credential store write fails; transient
  refresh failures (timeouts, 408, 429, 5xx) no longer sign out or pause uploads as "sign in
  again".
- Refresh-token reuse audit rows carry `{reason}` (`outside_window` for every reuse while the
  window is off).
- `infra/deploy/env.example` documents every variable the API reads; the CI reference check passes.
- `tools/qa/e2e.sh` and `verify-all.sh` use a per-run database and a free moto port.

### Security
- `#![forbid(unsafe_code)]` in csl-contracts, csl-highlights, csl-telemetry, csl-storage and
  csl-uploader (csl-api and csl-localdb already had it).
- Refresh rotation re-reads the token family after the row lock (no new pair for a family revoked
  meanwhile); token responses carry `Cache-Control: no-store` and `Pragma: no-cache`.
- `dev-loopback` (loopback http storage) is refused in any release-profile build of the uploader
  and the desktop.
- `serde_json` 1.0.157 (RUSTSEC-2026-0649).
- File audio recheck quarantines a clip whose stored bytes no longer match its verified SHA-256.
