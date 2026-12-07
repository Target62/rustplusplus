# CSL Capture — personal data inventory and GDPR notes

Owner: Agent 11 (Security). Round 1, 2026-12-06 at `f274fe8`; **updated 2026-12-07 at `fc382d4` (T2.27) for the
round-3 fixes** (SEC-301 opt-in system-loopback fallback, row 13; SEC-201 fixed, row 14 and §3.1;
new rows 23-25 for SEC-302, SEC-312 and the server's `contains_private_audio`; SEC-3NN findings are
in `docs/reviews/security-2026-12-round3.md`); updated 2026-12-07 at `d738d1f` for the T2.13a fixes (SEC-207/208/209, SEC-013; F-48); earlier **update in round 2, 2026-12-06 at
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
| 4 | IP address + actor + action | users, staff, anonymous visitors | `ClientIp` `services/api/src/state.rs`; `audit::record` | `audit_log.ip` | security audit, abuse | legitimate interest (Art. 6(1)(f)) | `auth.*` 90 d, all 365 d | actor id, IP and `steam_id`/`owner` details nulled; `details.editor` of `clip.assign` replaced by `editor_deleted: true` (`account.rs:405-433`, SEC-207 fixed) | none |
| 5 | IP address in process memory (rate limiter keys, IPv6 /64) | all callers | `services/api/src/ratelimit.rs` | RAM, ≤ 2 windows | abuse prevention | legitimate interest | ~1-2 min | — | — |
| 6 | Reverse-proxy / CDN access logs (URL, IP; the WebSocket no longer accepts the token in the URL (400, SEC-013 fixed), so new logs carry no token) | all callers | infrastructure (outside repo) | proxy logs | operations | legitimate interest | unknown | — | none needed for new requests; old logs may hold tokens of requests made by older clients (≤ 15 min validity) |
| 7 | Tournament telemetry: SteamIDs of attacker/victim/reviver, kills, downs, weapon, distance, headshot, round/match, display name on connect, **map name** (`matches.map`, F-19: `server.level`, 1–64 chars, null for custom maps) | **all players on CSL servers, incl. non-users** | plugin `plugins/oxide-csl-telemetry/CSLTelemetry.cs`, ingest `services/api/src/telemetry.rs` | `telemetry_events` (payload JSON), `matches`, `rounds` | highlight detection, clip verification | legitimate interest of CSL — must be in the CSL event privacy notice | raw events 90 d (`CSL_RETENTION_TELEMETRY_DAYS`); `matches`/`rounds` **indefinite** (no rule yet; CSL decision pending, F-46) | **kept on purpose** (game-server data keyed by SteamID, not by account): events up to 90 d, `matches`/`rounds` until a retention rule exists | none |
| 8 | Match rosters: SteamID ↔ team, alive state | all rostered players | telemetry ingest | `match_players` | ADR-0012 views, quota tier (rostered), clip verification | legitimate interest | **indefinite** (no rule yet; CSL decision pending, F-46) | **kept on purpose** (SEC-207), listed in the export (`matches`) | none |
| 9 | Plugin spill files (queued events incl. SteamIDs, names) | players on the server | `CSLTelemetry.cs` | game server `oxide/data/CSLTelemetry/spill_*` | delivery reliability | legitimate interest | until delivered; bounded ring | — | — |
| 10 | Highlights (player SteamID, kinds, score, window, event ids, match) | players incl. non-users | highlight engine `services/api/src/highlights.rs` | `highlights` | auto-clipping, verified clips | contract / legitimate interest | 90 d after creation unless a clip references it | **deleted** with the account (`account.rs:369-375`, rows with the SteamID or `user_id`; SEC-207 fixed) | none; export lists them |
| 11 | Clip metadata (title, tags, durations, sha256, highlight copy, match context incl. **map**, review status, editor assignment) | users (+ staff) | `POST /v1/clips` `services/api/src/clips.rs` (`RegisterClipRequest`: no local path) | `clips` | library, admin queue | contract | until the user deletes it; row removed when the object has expired (HEAD), quarantined rows after 90 d | deleted (cascade) | delete clip |
| 12 | **Clip video**: gameplay incl. other players' names/characters on screen | users + third parties | recorder (`crates/csl-capture`) | local disk; R2 `clips/{user}/{clip}.mp4`; `approved/…` after approval | content production | consent for upload (explicit action or auto-upload setting, default off) | local: until the user deletes; R2 `clips/` 90 d lifecycle; `approved/` until clip deletion | objects queued and deleted (`pending_object_deletions`, retried) | delete clip / account |
| 13 | **Game audio track**: includes Rust in-game proximity voice of other players. **System-loopback fallback (SEC-301):** where process loopback is not supported (Windows < 19041, or activation `E_NOTIMPL`/`REGDB_E_CLASSNOTREG` only; every other activation error is transient and retried, `crates/csl-audio/src/route.rs:79-84`), Game can instead record the **whole default output device**: Discord and other voice chat, browser and media audio. This fallback is **opt-in and off by default** (`AudioSettings.allow_system_loopback_fallback`, `#[serde(default)]` false, `crates/csl-contracts/src/settings.rs:144-145,159`; Game only, `route.rs:89-91`). With it off, the Game track records nothing on such PCs (`game_audio_mode = unavailable`). With it on, every Game frame captured that way is stamped `{Game, Voice}`, so the file names the track `Game (system loopback)` and the Mix `Mix (Game + Voice)` (`crates/csl-capture/src/mux/handler.rs:22,52-53,69`); `ClipSaved`/clip metadata say `sources: ["game","voice"]`. That is **labelled as voice**: the desktop upload gate strips Game and Mix and refuses the upload ("no audio left") unless "Upload voice tracks" is on, and the server flag and admin badge show voice (rows 14, 25) | users + third parties (**non-consenting voice-chat speakers when the fallback is on**) | WASAPI process loopback `crates/csl-audio/src/win/capture.rs`; opt-in system loopback of the default render endpoint (same file, `open_system_loopback`) | local MP4 Game track + Mix; R2 on upload (fallback audio only with "Upload voice tracks") | clip audio | consent (user) / legitimate interest (third parties — weak); fallback audio: as #14 (consent of every speaker) | as #12 | as #12 | fallback off by default; when on, stripped like voice. **Open:** the desktop toggle (with "captures every app's sound, including voice chat") and the "recording your whole PC" warning while `RecorderStatus.game_audio_mode` is `system_loopback`/`unknown` are not in the UI yet (T2.24, Agent 07); until then the fallback cannot be switched on from the app. Windows hardware run (checklist 33-35) pending |
| 14 | **Voice chat track (Discord loopback)** | **third parties who never consented** | `AudioSettings.voice` (**default off**, ADR-0013) | local Voice track; Mix only with "Voice in the mix" | team comms in clips | consent of every speaker — not obtainable by the app | as #12 | as #12 | off by default; stripped on upload unless "Upload voice tracks". A Mix carrying voice ("Voice in the mix") or of unknown content is also stripped, decided from the file, and the upload is refused rather than sent silent (SEC-201, fixed and verified in round 3). Withdrawing "Upload voice tracks" reaches uploads still queued (SEC-303, fixed in T2.20) |
| 15 | **Microphone track** | users (+ household) | `AudioSettings.microphone` (**default off**) | local Mic track; Mix as #14 | commentary | consent | as #12 | as #12 | as #14 |
| 16 | **Thumbnails** (640×360 JPEG poster frame rendered by the UI: on-screen names, gameplay) | users + third parties on screen | desktop `set_clip_thumbnail` (`apps/desktop/src-tauri/src/uploads.rs:489-532`), API `POST /v1/clips/{id}/thumbnail` (`services/api/src/clips.rs:543-633`; 128 B to 512 KiB; at complete a ranged read must show a JPEG SOI with JFIF/Exif header, else the object is deleted; 409 for a quarantined clip, SEC-209) | local `<app data>/thumbnails/<clip>.jpg`; R2 `thumbs/{user}/{clip}.jpg` (no bucket lifecycle rule) | admin queue preview | as #12 | local: until clip deletion; R2: deleted with the clip, with clip-row expiry, on quarantine (`verifier.rs:366-395`, `has_thumbnail` cleared) and on account deletion | queued and deleted | delete clip |
| 17 | Local library DB (clip paths incl. Windows user name, titles, match context, settings, upload state: upload id/parts, **no URLs or tokens**) | users | `crates/csl-localdb` | `%APPDATA%\gg.csl.capture\csl-capture.db` (profile ACL) | app function | contract | until uninstall | **kept locally** (upload status of clips not reset) | delete clips; uninstall |
| 18 | Local logs (desktop + recorder stderr) | users | `apps/desktop/src-tauri/src/logging.rs` | `%LOCALAPPDATA%\gg.csl.capture\logs`, daily, 7 files | diagnostics | legitimate interest | 7 days | kept locally | — |
| 19 | **Crash reports** (recorder): JSON (build, OS, thread, panic message/location — may contain clip paths with the Windows user name —, backtrace, last `RecorderStatus`: encoder, resolution, fps, target process name, audio levels); **minidump** (`MiniDumpWithThreadInfo | MiniDumpWithIndirectlyReferencedMemory`: stack-referenced heap — settings, paths, possibly small fragments of video/audio buffers incl. voice if enabled); WER LocalDumps (`DumpType 1`) for per-machine installs | users (+ voices if enabled) | `crates/csl-capture/src/crash.rs`, `src/win/crash.rs`; NSIS hook | `%LOCALAPPDATA%\CSL Capture\crashes\` (in-process handler and, on per-machine installs, WER LocalDumps; T2.65) | diagnostics | legitimate interest; **upload only with per-report consent** (no upload exists yet) | local, rotated (in-process `crash-*` files: 10 files / 100 MB; WER dumps: `DumpCount` 5) | kept locally | delete folder (SEC-217) |
| 20 | Access/refresh tokens on the client | users | desktop `apps/desktop/src-tauri/src/token_store.rs` | refresh: Windows Credential Manager (DPAPI, `CSL Capture/<api origin>`); access: memory only. Admin SPA: refresh in `sessionStorage`, access in memory | session | contract | until logout/expiry (players 60 d, staff 12 h idle / 7 d) | revoked server-side; local entry cleared | sign out |
| 21 | Staff review data (reviewer id, note, assignment) | staff | `services/api/src/admin.rs` | `clips.review_*`, `assigned_editor`, `audit_log` | workflow | legitimate interest / employment | audit 365 d; clip fields with the clip | staff account deletion nulls actor/IP and anonymises `details.editor` (SEC-207) | — |
| 22 | sha256 verification and quarantine (declared and actual hash, size, owner) | users | `services/api/src/verifier.rs` | `clips.sha256_*`, `audit_log` (`clip.quarantine`, no IP) | upload integrity | legitimate interest | audit 365 d | `owner` removed from audit details | — |
| 23 | **Per-clip upload owner record** (SEC-302): `upload_local:<clip id>` = `{owner: user id (UUID), held, voice_opt_in}`, and `upload_account` = the user id confirmed for uploads on this PC. No SteamID, name or token | users (on a shared PC: every account that queued an upload there) | desktop `apps/desktop/src-tauri/src/uploads.rs:137-159` (written at enqueue `:1132-1141`, before the item can start; `upload_account` set in `account_confirmed` `:853-866`) | local library DB (`csl-capture.db`, KV settings table, profile ACL) | bind a queued upload to the account that queued it, so it never uploads into another account; record voice consent at enqueue (SEC-303) | legitimate interest (security of processing, Art. 32) / contract | `upload_local`: until the clip is deleted (`forget`, `:1163-1172`); **not** removed when the upload finishes, is cancelled or the account is deleted. `upload_account`: deleted at every session end and at the start of every sign-in (`:805-832`) | the deleted account's queued uploads are cancelled and their staging copies deleted (`account_deleted`, `:836-846`); its `upload_local` records stay (user UUID only) until the clips are deleted (fix proposed in the round-3 status update) | delete the clip; uninstall |
| 24 | **Revoked old session after a re-login** (SEC-312): the token family the SEC-204 re-login replaced | users | desktop keeps the replaced tokens **in memory only** (`apps/desktop/src-tauri/src/auth.rs:375-393`; the Credential Manager entry already holds the new pair) until `revoke_replaced` (`:469-484`) sends `POST /v1/auth/logout` with them (`:487-527`, refreshing once if the old access token is expiring); called after the re-login completes (`core.rs:848`) and on sign-out (`auth.rs:431`) | server: `token_families.revoked_at`, `revoked_reason = "logout"` (`services/api/src/auth/mod.rs:267-287`), its `access_tokens` deleted; an `auth.logout` audit row with IP (row 4) | stop the old family from staying usable for 60 d | contract / legitimate interest | the revoked family row is pruned one day after its original expiry (`services/api/src/maintenance.rs:141-145`); audit as row 4 | cascaded with the account (row 3); listed in the export (`sessions`) | sign out. If the revoke fails (offline), the old tokens are dropped from memory anyway and the family expires on its own (≤ 60 d; logged) |
| 25 | **`contains_private_audio`** (admin item flag) and the registration warning | users (+ the third parties whose voice the clip may carry) | **derived at read time**, not stored: `tracks_may_contain_private_audio` over the clip's stored `audio_tracks` (`services/api/src/admin.rs:94-99`); at registration a warning is logged with clip id and user id (`services/api/src/clips.rs:218-227`) | not persisted (computed from `clips` metadata, row 11); server logs for the warning | tell staff a clip may carry voice or microphone audio, so it is not published without every speaker's consent (§3.1, §3.8) | legitimate interest (protecting third parties) | as row 11 (the clip row); logs per hosting policy | gone with the clip rows | none (staff-facing). **Limit (SEC-305, open):** computed from client-declared `sources`, so a modified client can hide it; it guides staff and is not a control. The desktop's file-based strip (SEC-201) is the control |

No IP address, hardware identifier, location or payment data is collected by the plugin or the
recorder (verified: no `IPAddress`/`Connection.ip` access in `CSLTelemetry.cs`; the recorder sends
nothing to the network). Local paths are never sent: `RegisterClipRequest` has no path field and
the uploader strips `local_path` (`crates/csl-uploader/src/worker.rs`).

### 2a. What remains after account deletion (F-32, SEC-207)

`DELETE /v1/me` (`services/api/src/account.rs`, needs a sign-in ≤ 10 min old, SEC-204) revokes
sessions, aborts uploads, queues and deletes every clip/approved/thumbnail object, **deletes the
highlights detected for the user's SteamID** (`account.rs:369-375`), anonymises the audit trail and
deletes the `users` row (cascading to roles, sessions, device requests, clips, uploads, collection
items). In the audit trail, actor id and IP of the user's own actions are nulled, `steam_id` and
`owner` details are removed, and the user as the assigned editor in `clip.assign` rows is replaced
by `editor_deleted: true` (`account.rs:405-433`); the assignment history stays, the person is not
named.

**Kept on purpose**, because it is tournament-server data keyed by SteamID about every player
(users and non-users), not account data:

* `telemetry_events` payloads with the SteamID — until `CSL_RETENTION_TELEMETRY_DAYS` (default
  **90 days**);
* `match_players` rosters, `matches`, `match_teams`, `rounds` (results) — **no retention rule
  yet**. This is pending a CSL decision (retention period or pseudonymisation of deleted users,
  F-46); until then they are kept indefinitely.

Open: the desktop confirmation text (`apps/desktop/src/screens/Settings.tsx:1318`, "deletes your
cloud account, uploaded clips and highlights") is now accurate for highlights but does not mention
the kept match records (Agent 07). The privacy notice must state both periods. Local data (clips,
thumbnails, localdb, logs, crash reports) stays on the PC; the Credential Manager entry is cleared;
the UI says local clips are kept.

### 2b. What the export contains (Art. 15/20)

`GET /v1/me/export` → `AccountExport` (`crates/csl-contracts/src/api.rs`), `format_version` **2**
(`services/api/src/account.rs:58-151`), saved by the desktop to
`Downloads/csl-capture-export-<stamp>.json`:

* `format_version`, `exported_at`; `profile` (user id, SteamID, display name, avatar URL, roles,
  created/last login);
* `clips`: full `ClipMetadata` of every registered clip (title, tags, durations, track info, size,
  sha256, highlight copy, match context incl. team names and map, upload status; **no video bytes,
  no local paths**);
* `clip_states` (v2): per clip review status and note, thumbnail presence, integrity check;
* `sessions`: token families (created, last refreshed, expiry, revocation; **no tokens**);
* `highlights`: up to 10 000 detected for the user's SteamID;
* `audit` (v2): the user's own audit entries **with their IP addresses**, and entries about the
  account where another person acted (without the actor); capped at 10 000;
* `matches` (v2): matches whose roster names the SteamID, with teams and round results; capped at
  5 000;
* `telemetry_events_count` (v2): the **number** of telemetry events naming the SteamID, not the
  events themselves.

Rate-limited to 2/min per user. Test: `security_round2::sec_208_export_has_clip_state_audit_matches_and_telemetry_count`.

## 3. GDPR-relevant gaps (EU events)

1. **Third-party voice (Art. 6, 13/14)** — fixed by default (ADR-0013: voice/mic off, not mixed,
   stripped on upload). The round-2 gap, voice reaching uploads through the Mix with "Voice in the
   mix" on (SEC-201), is fixed (round 3). The round-3 gap, Game audio recorded from the whole PC
   and labelled Game-only (SEC-301), is fixed on the recorder side: the fallback is opt-in and
   labelled as voice (row 13). Still open: the desktop toggle and warning (T2.24), and the
   server flag trusts client metadata (SEC-305, row 25). Staff must not publish clips with voice
   without written consent of every speaker.
2. **Non-user telemetry (Art. 14)** — CSL must inform all tournament participants (rulebook /
   sign-up terms) that server telemetry keyed by SteamID (incl. map, kills, rosters) is processed
   by CSL Capture, why, and for how long. The plugin README should carry this notice for server
   operators.
3. **Erasure and access (Art. 15, 17, 20)** — implemented (SEC-009). Fixed in T2.13a: export completeness (SEC-208), highlight erasure and
   editor anonymisation (SEC-207), step-up before deletion (SEC-204). Remaining: retention of
   rosters/results (F-46, CSL decision), the telemetry export is a count only, accurate deletion
   copy in the desktop (SEC-207, Agent 07).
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
