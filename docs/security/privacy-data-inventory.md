# CSL Capture — personal data inventory and GDPR notes

Owner: Agent 11 (Security). Round 1, 2026-12-06, code at `f274fe8`. Not legal advice: CSL's
data-protection counsel must confirm controller/processor roles, lawful bases and the privacy
notice before EU events. Findings referenced as SEC-NNN are in
`docs/reviews/security-2026-12-round1.md`.

## 1. Roles (proposed)

* **Controller**: the operator of CSL Capture Cloud (CSL / 8v8.gg or the entity running the
  backend) for account, telemetry, clip and audit data. Users are controllers of their own local
  recordings until they upload.
* **Processors**: Cloudflare (R2 storage; bucket `jurisdiction = eu` available in
  `infra/terraform/r2/variables.tf:33`), the database/hosting provider, Valve (Steam OpenID /
  Web API — independent controller for Steam data).
* **Data subjects**: (a) registered players, (b) staff (editors/admins), (c) **non-users**: every
  player on a CSL server running the telemetry plugin, and every person whose voice or name is
  captured in a recording (Discord teammates, in-game proximity voice, on-screen names).

## 2. Inventory

| # | Data | Subjects | Where collected (code) | Where stored | Purpose | Lawful basis (proposed) | Retention today | Retention proposed | User control today |
|---|---|---|---|---|---|---|---|---|---|
| 1 | SteamID64 | users | Steam OpenID callback `services/api/src/auth/routes.rs:381-459` | `users.steam_id` | identity, roster linking | contract (Art. 6(1)(b)) | indefinite | account lifetime + 30 d | none (no account deletion endpoint — SEC-009) |
| 2 | Steam display name, avatar URL | users | Steam Web API `services/api/src/auth/steam.rs:201-233` | `users` | UI, admin queue | contract | refreshed on login, never deleted | account lifetime | change on Steam (refreshed at next login) |
| 3 | Login/refresh token hashes, device-flow requests | users | `services/api/src/auth/*` | `access_tokens`, `refresh_tokens`, `token_families`, `device_auth_requests` | authentication | contract | pruned after expiry (`maintenance.rs`) | as today | logout revokes family |
| 4 | IP address + actor + action | users, staff, anonymous visitors | `ClientIp` `services/api/src/state.rs:83-104`; `audit::record` | `audit_log.ip` | security audit, abuse | legitimate interest (Art. 6(1)(f)) | **indefinite** | 90 d for auth events, 1 y for staff actions, then delete/anonymise | none |
| 5 | IP address in process memory (rate limiter keys) | all callers | `services/api/src/ratelimit.rs` | RAM, ≤1 min window | abuse prevention | legitimate interest | ~1 min (until pruned) | as today | — |
| 6 | Reverse-proxy / CDN access logs (URL incl. `?access_token=` if used, IP) | all callers | infrastructure (outside repo) | proxy logs | operations | legitimate interest | unknown | ≤14 d, strip query strings (SEC-013) | — |
| 7 | Tournament telemetry: SteamIDs of attacker/victim/reviver, kills, downs, weapon, distance, headshot, round/match, display name on connect | **all players on CSL servers, incl. non-users** | plugin `plugins/oxide-csl-telemetry/CSLTelemetry.cs`, ingest `services/api/src/telemetry.rs` | `telemetry_events` (payload JSON), `match_players`, `matches`, `rounds` | highlight detection, clip verification | legitimate interest of CSL (competition operation) — must be in the CSL event privacy notice | **indefinite** | 90 d raw events; keep aggregated match results per CSL rules | none |
| 8 | Plugin spill files (queued events incl. SteamIDs, names) | players on the server | `CSLTelemetry.cs:350-375` | game server `oxide/data/CSLTelemetry/spill_*` | delivery reliability | legitimate interest | until delivered; bounded ring | as today | — |
| 9 | Highlights (player, kinds, score, window, event ids) | players | `services/api/src/telemetry.rs:234-294` | `highlights` | auto-clipping | contract (users) / legitimate interest (non-users' SteamID) | indefinite | 90 d unless linked to a clip | none |
| 10 | Clip metadata (title, tags, durations, sha256, highlight, match context) | users | `POST /v1/clips` `services/api/src/clips.rs:200` | `clips.metadata` | library, admin queue | contract | until user deletes clip; **orphans after R2 lifecycle expiry** | delete row when object expires | delete clip |
| 11 | **Clip video**: gameplay incl. other players' names/characters on screen | users + third parties | recorder (`crates/csl-capture`) | local disk; R2 `clips/{user}/{clip}.mp4` after upload | content production | consent for upload (explicit action) | local: until user deletes; R2: 90 d lifecycle for `clips/`, `approved/` **indefinite** | approved: per CSL content policy; publish only with consent | delete clip (owner); no per-clip withdrawal after approval |
| 12 | **Game audio track**: includes Rust in-game proximity voice of *other* players | users + third parties | WASAPI process loopback `crates/csl-audio/src/win/capture.rs:594` | local MP4 track A1 (+ A0 mix); R2 on upload | clip audio | consent (user) / legitimate interest (third parties — weak) | as #11 | as #11; warn in UI | track toggles |
| 13 | **Voice chat track (Discord loopback)** — teammates' voices | **third parties who never consented** | `AudioSettings.voice` default **ON** `crates/csl-contracts/src/settings.rs:127` | local MP4 track A2 + A0 mix; R2 on upload | team comms in clips | requires consent of every speaker — **not obtainable by the app** | as #11 | **default OFF**, never uploaded by default, strip on upload (SEC-004) | toggle exists but default on |
| 14 | **Microphone track** — user's own voice (and room) | users (+ household) | `AudioSettings.microphone` default **ON** `settings.rs:129` | local track A3 + A0 mix; R2 on upload | commentary | consent | as #11 | default OFF, visible indicator | toggle exists but default on |
| 15 | Local library DB (clip paths, titles, settings, upload queue) | users | `crates/csl-localdb` | `%LOCALAPPDATA%` SQLite | app function | contract | until uninstall | as today | delete clips; uninstall |
| 16 | Local logs (recorder/desktop), crash dumps | users | `tracing` (ARCHITECTURE §11) | `%LOCALAPPDATA%\CSL Capture\logs`, WER LocalDumps | diagnostics | legitimate interest; upload only with consent | rotating | rotating, ≤14 d; minidumps may contain memory (paths, tokens) — scrub before upload | — |
| 17 | Access/refresh tokens on the client | users | desktop (not in repo yet) | Windows Credential Manager (SECURITY.md) | session | contract | until logout/expiry | as today | sign out |
| 18 | Staff review data (reviewer id, note, assignment) | staff | `services/api/src/admin.rs:273-389` | `clips.review_*`, `assigned_editor`, `audit_log` | workflow | legitimate interest / employment | indefinite | 1 y after event | — |

No IP address, hardware identifier, location or payment data is collected by the plugin or the
recorder (verified: no `IPAddress`/`Connection.ip` access in `CSLTelemetry.cs`; recorder sends
nothing to the network). Local paths are stripped before upload (`clip.local_path = None` in
`services/api/src/clips.rs:269` and `crates/csl-uploader/src/worker.rs:850`).

## 3. GDPR-relevant gaps (EU events)

1. **Third-party voice (Art. 6, 13/14)** — Discord voice and mic are recorded by default (#13, #14)
   and mixed into the A0 track, so they are uploaded whenever a clip is uploaded. Teammates cannot
   consent through the app. Fix: defaults off; upload strips A2/A3 and re-mixes A0 without voice
   unless the user ticks "include voice" per clip with a reminder that everyone speaking must agree;
   staff must not publish clips with voice without written consent (SEC-004).
2. **Non-user telemetry (Art. 14)** — CSL must inform all tournament participants (rulebook /
   sign-up terms) that server telemetry keyed by SteamID is processed by CSL Capture, why, and for
   how long. The plugin README should carry this notice for server operators.
3. **Erasure and access (Art. 15, 17, 20)** — no endpoint exists to export or delete an account;
   `users` rows cascade to clips/uploads but nothing triggers it and R2 objects would be orphaned.
   Needed: `DELETE /v1/me` (revoke tokens, delete clips + objects, anonymise highlights and
   audit rows), `GET /v1/me/export` (SEC-009).
4. **Storage limitation (Art. 5(1)(e))** — `audit_log`, `telemetry_events`, `highlights`, clip
   metadata and the `approved/` prefix have no retention. Add maintenance jobs with the proposed
   periods above; R2 lifecycle deletes objects under `clips/` after 90 d but the DB rows remain.
5. **Data location / transfers (Chapter V)** — use `jurisdiction = "eu"` for the R2 bucket when
   EU data is stored; host the API/DB in the EU or document SCCs; Steam (US) is an independent
   controller.
6. **Security of processing (Art. 32)** — tracked in the findings report (notably device-flow
   phishing SEC-001/002 that would expose other users' clips to an attacker with staff rights).
7. **Records of processing (Art. 30)** — this table is the starting point; keep it updated when
   contracts change (`crates/csl-contracts`).
8. **Publication of clips** — staff-approved clips are content about identifiable people
   (names on screen, voices). CSL's content policy should require the clip owner's consent for
   publication and a takedown path for anyone appearing in a published clip.

## 4. User controls to build (desktop + API)

* First-run privacy screen: what is recorded (video, game audio incl. other players' voices,
  optional voice/mic), where it is stored, what is uploaded and when.
* Visible recording indicator (tray) and per-source toggles with voice/mic **off by default**.
* Per-clip upload dialog listing the audio tracks that will be uploaded.
* Account page: export data, delete account, delete all uploaded clips.
