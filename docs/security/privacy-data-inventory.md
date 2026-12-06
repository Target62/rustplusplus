# CSL Capture — personal data inventory and GDPR notes

Owner: Agent 11 (Security). Round 1, 2026-12-06 at `f274fe8`; **updated in round 2, 2026-12-06 at
`cedd244`** (SEC-009 retention/erasure/export implemented, desktop and admin apps merged, F-19 map
name, thumbnails, crash reports, sha256 verification). Not legal advice: CSL's data-protection
counsel must confirm controller/processor roles, lawful bases and the privacy notice before EU
events. SEC-0NN findings are in `docs/reviews/security-2026-12-round1.md`, SEC-2NN in
`docs/reviews/security-2026-12-round2.md`.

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

Retention defaults below are the implemented values (`services/api/src/account.rs:296-350`,
env-configurable, `0` disables a rule; applied hourly by the maintenance loop).

| # | Data | Subjects | Where collected (code) | Where stored | Purpose | Lawful basis (proposed) | Retention (implemented) | After `DELETE /v1/me` | User control |
|---|---|---|---|---|---|---|---|---|---|
| 1 | SteamID64 | users | Steam OpenID callback `services/api/src/auth/routes.rs` | `users.steam_id` | identity, roster linking | contract (Art. 6(1)(b)) | account lifetime | row deleted | delete account (desktop Settings › Account) |
| 2 | Steam display name, avatar URL | users | Steam Web API `services/api/src/auth/steam.rs` | `users` | UI, admin queue | contract | refreshed on login | deleted | change on Steam |
| 3 | Login/refresh token hashes, device-flow requests incl. **requester IP + User-Agent** (shown on the confirmation page, SEC-005) | users | `services/api/src/auth/*` | `access_tokens`, `refresh_tokens`, `token_families`, `device_auth_requests` | authentication, anti-phishing | contract / legitimate interest | pruned after expiry (device requests: 10 min TTL; `maintenance.rs:113-129`) | revoked + cascaded | logout revokes the family |
| 4 | IP address + actor + action | users, staff, anonymous visitors | `ClientIp` `services/api/src/state.rs`; `audit::record` | `audit_log.ip` | security audit, abuse | legitimate interest (Art. 6(1)(f)) | `auth.*` 90 d, all 365 d | actor id, IP and `steam_id`/`owner` details nulled (`account.rs:224-245`); `details.editor` of `clip.assign` **not** nulled (SEC-207) | none |
| 5 | IP address in process memory (rate limiter keys, IPv6 /64) | all callers | `services/api/src/ratelimit.rs` | RAM, ≤ 2 windows | abuse prevention | legitimate interest | ~1-2 min | — | — |
| 6 | Reverse-proxy / CDN access logs (URL incl. `?access_token=` if used, IP) | all callers | infrastructure (outside repo) | proxy logs | operations | legitimate interest | unknown | — | strip query strings (SEC-013 still open) |
| 7 | Tournament telemetry: SteamIDs of attacker/victim/reviver, kills, downs, weapon, distance, headshot, round/match, display name on connect, **map name** (`matches.map`, F-19: `server.level`, 1–64 chars, null for custom maps) | **all players on CSL servers, incl. non-users** | plugin `plugins/oxide-csl-telemetry/CSLTelemetry.cs`, ingest `services/api/src/telemetry.rs` | `telemetry_events` (payload JSON), `matches`, `rounds` | highlight detection, clip verification | legitimate interest of CSL — must be in the CSL event privacy notice | raw events 90 d; `matches`/`rounds` **indefinite** (no rule) | **kept** (game-server data keyed by SteamID, not by account) — up to 90 d for events | none |
| 8 | Match rosters: SteamID ↔ team, alive state | all rostered players | telemetry ingest | `match_players` | ADR-0012 views, quota tier (rostered), clip verification | legitimate interest | **indefinite** (no rule) | **kept** (SEC-207) | none |
| 9 | Plugin spill files (queued events incl. SteamIDs, names) | players on the server | `CSLTelemetry.cs` | game server `oxide/data/CSLTelemetry/spill_*` | delivery reliability | legitimate interest | until delivered; bounded ring | — | — |
| 10 | Highlights (player SteamID, kinds, score, window, event ids, match) | players incl. non-users | highlight engine `services/api/src/highlights.rs` | `highlights` | auto-clipping, verified clips | contract / legitimate interest | 90 d after creation unless a clip references it | **kept until 90 d after creation** (clip rows cascade, so the highlight becomes unreferenced) — **F-32** | none |
| 11 | Clip metadata (title, tags, durations, sha256, highlight copy, match context incl. **map**, review status, editor assignment) | users (+ staff) | `POST /v1/clips` `services/api/src/clips.rs` (`RegisterClipRequest`: no local path) | `clips` | library, admin queue | contract | until the user deletes it; row removed when the object has expired (HEAD), quarantined rows after 90 d | deleted (cascade) | delete clip |
| 12 | **Clip video**: gameplay incl. other players' names/characters on screen | users + third parties | recorder (`crates/csl-capture`) | local disk; R2 `clips/{user}/{clip}.mp4`; `approved/…` after approval | content production | consent for upload (explicit action or auto-upload setting, default off) | local: until the user deletes; R2 `clips/` 90 d lifecycle; `approved/` until clip deletion | objects queued and deleted (`pending_object_deletions`, retried) | delete clip / account |
| 13 | **Game audio track**: includes Rust in-game proximity voice of other players | users + third parties | WASAPI process loopback `crates/csl-audio/src/win/capture.rs` | local MP4 Game track + Mix; R2 on upload | clip audio | consent (user) / legitimate interest (third parties — weak) | as #12 | as #12 | warn in UI |
| 14 | **Voice chat track (Discord loopback)** | **third parties who never consented** | `AudioSettings.voice` (**default off**, ADR-0013) | local Voice track; Mix only with "Voice in the mix" | team comms in clips | consent of every speaker — not obtainable by the app | as #12 | as #12 | off by default; stripped on upload unless "Upload voice tracks"; **but kept in the uploaded Mix when "Voice in the mix" is on (SEC-201)** |
| 15 | **Microphone track** | users (+ household) | `AudioSettings.microphone` (**default off**) | local Mic track; Mix as #14 | commentary | consent | as #12 | as #12 | as #14 |
| 16 | **Thumbnails** (640×360 JPEG poster frame rendered by the UI: on-screen names, gameplay) | users + third parties on screen | desktop `set_clip_thumbnail` (`apps/desktop/src-tauri/src/uploads.rs:489-532`), API `POST /v1/clips/{id}/thumbnail` (`services/api/src/clips.rs:531-604`) | local `<app data>/thumbnails/<clip>.jpg`; R2 `thumbs/{user}/{clip}.jpg` (no bucket lifecycle rule) | admin queue preview | as #12 | local: until clip deletion; R2: deleted with the clip, with clip-row expiry and on account deletion; **not on quarantine** (SEC-209) | queued and deleted | delete clip |
| 17 | Local library DB (clip paths incl. Windows user name, titles, match context, settings, upload state: upload id/parts, **no URLs or tokens**) | users | `crates/csl-localdb` | `%APPDATA%\gg.csl.capture\csl-capture.db` (profile ACL) | app function | contract | until uninstall | **kept locally** (upload status of clips not reset) | delete clips; uninstall |
| 18 | Local logs (desktop + recorder stderr) | users | `apps/desktop/src-tauri/src/logging.rs` | `%LOCALAPPDATA%\gg.csl.capture\logs`, daily, 7 files | diagnostics | legitimate interest | 7 days | kept locally | — |
| 19 | **Crash reports** (recorder): JSON (build, OS, thread, panic message/location — may contain clip paths with the Windows user name —, backtrace, last `RecorderStatus`: encoder, resolution, fps, target process name, audio levels); **minidump** (`MiniDumpWithThreadInfo | MiniDumpWithIndirectlyReferencedMemory`: stack-referenced heap — settings, paths, possibly small fragments of video/audio buffers incl. voice if enabled); WER LocalDumps (`DumpType 1`) for per-machine installs | users (+ voices if enabled) | `crates/csl-capture/src/crash.rs`, `src/win/crash.rs`; NSIS hook | `%LOCALAPPDATA%\CSL Capture\crashes\` (+ `…\crashdumps` via WER) | diagnostics | legitimate interest; **upload only with per-report consent** (no upload exists yet) | local, rotated (design: 5 files / 100 MB) | kept locally | delete folder (SEC-217) |
| 20 | Access/refresh tokens on the client | users | desktop `apps/desktop/src-tauri/src/token_store.rs` | refresh: Windows Credential Manager (DPAPI, `CSL Capture/<api origin>`); access: memory only. Admin SPA: refresh in `sessionStorage`, access in memory | session | contract | until logout/expiry (players 60 d, staff 12 h idle / 7 d) | revoked server-side; local entry cleared | sign out |
| 21 | Staff review data (reviewer id, note, assignment) | staff | `services/api/src/admin.rs` | `clips.review_*`, `assigned_editor`, `audit_log` | workflow | legitimate interest / employment | audit 365 d; clip fields with the clip | staff account deletion nulls actor/IP; `details.editor` kept (SEC-207) | — |
| 22 | sha256 verification and quarantine (declared and actual hash, size, owner) | users | `services/api/src/verifier.rs` | `clips.sha256_*`, `audit_log` (`clip.quarantine`, no IP) | upload integrity | legitimate interest | audit 365 d | `owner` removed from audit details | — |

No IP address, hardware identifier, location or payment data is collected by the plugin or the
recorder (verified: no `IPAddress`/`Connection.ip` access in `CSLTelemetry.cs`; the recorder sends
nothing to the network). Local paths are never sent: `RegisterClipRequest` has no path field and
the uploader strips `local_path` (`crates/csl-uploader/src/worker.rs`).

### 2a. What remains after account deletion (F-32)

`DELETE /v1/me` (`services/api/src/account.rs:130-222`) revokes sessions, aborts uploads, queues
and deletes every clip/approved/thumbnail object, anonymises the audit trail and deletes the
`users` row (cascading to roles, sessions, device requests, clips, uploads, collection items).
**Kept**, because it is tournament-server data keyed by SteamID rather than account data:

* `highlights` rows naming the SteamID — until `CSL_RETENTION_HIGHLIGHT_DAYS` (default 90 d)
  after their creation (QA T2.6 observation);
* `telemetry_events` payloads with the SteamID — until `CSL_RETENTION_TELEMETRY_DAYS` (90 d);
* `match_players` rosters, `matches`, `rounds` — **no retention rule** (lead/CSL decision);
* `audit_log` rows remain with actor/IP nulled; `clip.assign` rows keep `details.editor`.

The desktop's confirmation text ("deletes your cloud account, uploaded clips and highlights")
over-promises; SEC-207 asks for accurate copy. The privacy notice must state these periods.
Local data (clips, thumbnails, localdb, logs, crash reports, the Credential Manager entry is
cleared) stays on the PC; the UI says local clips are kept.

### 2b. What the export contains (Art. 15/20)

`GET /v1/me/export` → `AccountExport` (`crates/csl-contracts/src/api.rs:745-783`), saved by the
desktop to `Downloads/csl-capture-export-<stamp>.json`:
`format_version`, `exported_at`; `profile` (user id, SteamID, display name, avatar URL, roles,
created/last login); `clips` (full `ClipMetadata` of every registered clip: title, tags,
durations, video/audio track info, size, sha256, highlight copy, match context incl. team names
and map, upload status — **no video bytes, no local paths**); `sessions` (token families:
created, last refreshed, expiry, revocation; **no tokens**); `highlights` (≤ 10 000 detected for
the user's SteamID). **Missing** (SEC-208): the user's audit-log entries and IP addresses, match
rosters/telemetry naming the SteamID, review status/notes, thumbnail presence. Rate-limited to
2/min per user.

## 3. GDPR-relevant gaps (EU events)

1. **Third-party voice (Art. 6, 13/14)** — fixed by default (ADR-0013: voice/mic off, not mixed,
   stripped on upload). **Gap:** with "Voice in the mix" on, voices reach uploads through the Mix
   track even when "Upload voice tracks" is off (SEC-201). Staff must not publish clips with voice
   without written consent of every speaker.
2. **Non-user telemetry (Art. 14)** — CSL must inform all tournament participants (rulebook /
   sign-up terms) that server telemetry keyed by SteamID (incl. map, kills, rosters) is processed
   by CSL Capture, why, and for how long. The plugin README should carry this notice for server
   operators.
3. **Erasure and access (Art. 15, 17, 20)** — implemented (SEC-009). Remaining: export
   completeness (SEC-208), retention of rosters (SEC-207), accurate deletion copy (SEC-207),
   step-up before deletion (SEC-204).
4. **Storage limitation (Art. 5(1)(e))** — implemented for audit, telemetry, highlights and clip
   rows. Open: `matches`/`match_players`/`rounds` (no rule), registered clips that were never
   uploaded (row + thumbnail kept until the user deletes them), `approved/` objects (kept until
   the clip is deleted: needs a CSL content-retention decision).
5. **Data location / transfers (Chapter V)** — use `jurisdiction = "eu"` for the R2 bucket when
   EU data is stored; host the API/DB in the EU or document SCCs; Steam (US) is an independent
   controller.
6. **Security of processing (Art. 32)** — tracked in the findings reports.
7. **Records of processing (Art. 30)** — this table is the starting point; keep it updated when
   contracts change (`crates/csl-contracts`).
8. **Publication of clips** — staff-approved clips (and thumbnails) are content about
   identifiable people. CSL's content policy should require the clip owner's consent for
   publication and a takedown path for anyone appearing in a published clip.
9. **Crash reports** — local only today. Any future upload must be opt-in per report, show what
   is sent, scrub user names from paths and never include a minidump without a second explicit
   consent (dumps may hold audio fragments) (SEC-217).

## 4. User controls (status)

* First-run privacy screen — **done** (`apps/desktop/src/components/FirstRun.tsx`: voice, mic and
  voice upload start off).
* Visible recording indicator (tray icon/tooltip) and per-source toggles — **done**.
* Per-clip upload dialog listing the audio tracks that will be uploaded — **not done**; would
  also surface SEC-201.
* Account page: export data, delete account — **done**; delete all uploaded clips without
  deleting the account — not done.
