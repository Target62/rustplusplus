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

## ADR-0011 — Contracts hardening v2 (wire rules, replay semantics, validation) · Accepted · 2026-12-06
Context: QA review C-1..C-18 (AGENT-12), AGENT-06/08 contract requests, F-03b/F-04a/F-06a and
security round 1 (SEC-002/003/004/015) found unbounded/NaN-unsafe types, brittle enums, a
register DTO that leaked local state, undefined replay semantics and missing desktop types.
Decision (T2.0, Agent 01). `PROTOCOL_VERSION` stays **1**: telemetry and REST changes are
additive or tolerant for old producers; the desktop and admin apps are unreleased and update
their TS mirrors in the same release (list: docs/agents/AGENT-01-architecture.md).
**Wire rules (normative, `csl_contracts` lib docs):**
- Floats (C-2): never NaN/∞ on the wire. Writers map non-finite to `0.0` (`float::finite`),
  `-120` dBFS (`finite_db`) or `null` (`opt_finite`); readers accept `null` → fallback.
- SteamId (C-7/C-8): canonical decimal string of an *individual* SteamID64
  (`76561197960265729..=76561202255233023`); numbers in range still accepted; leading zeros,
  signs, whitespace, floats and out-of-range values rejected. Writers never fail.
- Forward compatibility (C-4/C-13): data/message enums have a catch-all that receivers ignore:
  `TelemetryEventKind::Unknown` (backend: not stored, counted in `TelemetryAck.ignored`),
  `HighlightKind::Unknown`, `ServerMessage`/`ClientMessage::Unknown`, `GoodbyeReason::Other`,
  `ApiErrorCode::Unknown` (`ApiError.code` stays a string), `EncoderVendor::Other`,
  `TeamFormat::Other`, `Region::Other`. Strict (authority/commands): `Role`,
  `RecorderCommand`, `RecorderEvent` (versioned by Hello instead), `DeviceTokenResponse`,
  `RegisterServerRequest.region` (`Region::deserialize_strict`).
- Invariants checked at the boundary (C-14): `TimeWindow` requires `start_ms < end_ms`
  (`TimeWindow::new`, serde `try_from`); `SaveClipRequest::validate` (recorder answers
  `nack{invalid_request}`); `ClockMapping` conversions saturate and the server offset is
  bounded to ±24 h (`MAX_SERVER_OFFSET_MS`, C-1); `AppSettings::validate()` → `SettingsError[]`
  with ranges in `settings::limits` (fps 30–240, volumes 0–2, scores 0–100, buffer 10–600 s,
  memory 128–16384 MiB, …) (C-3/C-16); `ClipQuery` all-optional, limit default 50 / max 200;
  `PageQuery` default 50 / max 200; `UpdateClipRequest::validate`.
**Telemetry ingest semantics (C-9/C-10/C-11), normative in `telemetry` module docs:** events are
deduplicated by `event_id` and by `(server_id, secret epoch, seq)`; partly/fully replayed
batches are `200` with replays counted as `duplicates`; unseen lower `seq` values are accepted
(retries/reordering), bounded guards use `REPLAY_WINDOW = 1024`; the plugin persists `seq`
via reservation blocks. `X-CSL-Server` must equal `body.server_id` (400) and the header's
secret is used (forged header → 401) — pinned by backend test
`server_header_must_match_body_and_signing_secret`. Match identity is `(server_id, match_key)`;
plugins should use globally unique keys (UUIDv7 recommended; current `m-yyyyMMdd-HHmmss-6hex`
is accepted). SEC-015: the skew check uses `abs_diff` (no overflow on hostile timestamps).
**Recorder IPC (C-12):** `IPC_PROTOCOL_VERSION = 1`; the recorder's first frame is
`RecorderEvent::Hello{protocol, build, pid}`; the desktop calls `recorder::check_hello` and
refuses a mismatch. **F-03b:** `RecorderStatus.audio: AudioSourceStatus[]`.
**F-04a:** default replay buffer 150 s (highlight finalization ≤ ~107 s + push latency);
default memory cap 1024 MiB (45 Mbit/s peak × 150 s ≈ 805 MiB + audio + 1 GOP ≈ 823 MiB, ~20 %
headroom). **MSRV:** workspace `rust-version` 1.85 → **1.89** (rusty-s3 requires 1.89; our code
needs 1.88 for let-chains); dependencies unchanged; CI toolchain stays current stable (1.97).
The raise activates MSRV-gated clippy lints (e.g. `manual_is_multiple_of`); fixed in-tree.
**Wire changes (before → after):**
1. `POST /v1/clips` body (C-5, ADR-0014): `ClipMetadata` → `RegisterClipRequest`.
   Before `{"id":…,"owner":"…","local_path":"C:\\…","upload":{…},"favorite":true,
   "sha256":null|"…","highlight":{…full Highlight…},…}` → after `{"id":…,"created_at":…,
   "title":…,"duration_ms":…,"video":{…},"audio_tracks":[…],"size_bytes":…,"sha256":"<64 hex>",
   "highlight_id":"<uuid>"|absent,"manual_highlight":{…kinds:[{"type":"manual"}]…}|absent,
   "match_context":{…}|null,"tags":[…]}`. `sha256` required. Legacy bodies still parse
   (`highlight` → only its `id` is used; extra fields ignored).
2. `409` on duplicate content (F-06a): before `{"code":"conflict","message":…,"existing":{…}}`
   → after `ClipConflict` `{"code":"duplicate_clip","message":…,"existing_clip_id":"<uuid>",
   "existing":{…}}`. Id owned by another user stays `{"code":"conflict",…}`.
3. Device-flow polling too fast (C-6): before `429 {"code":"slow_down","message":…}` → after
   `200 {"status":"slow_down","interval_s":10}`.
4. `TelemetryAck`: before `{"accepted":n,"duplicates":n}` → after
   `{"accepted":n,"duplicates":n,"ignored":n}` (`ignored` defaults to 0 when absent).
5. Realtime: new server messages `{"type":"error","code":"validation_failed","message":…}`
   (was: silently dropped), `{"type":"goodbye","reason":"session_revoked"|"token_expired"|
   "idle_timeout"|"protocol_violation"|"server_shutdown"|…}` before every deliberate close
   (was: close frame only), `{"type":"round_ended","match_id":…,"round":n,
   "winner_team_key":…}`. Unknown client types are ignored (were: counted as invalid).
6. `LiveTeam.alive` (ADR-0012): before `"alive": 2` (required) → after optional, omitted for
   players (`alive` absent); readers default to `null`.
7. Recorder: new first frame `{"type":"hello","protocol":1,"build":"csl-recorder/0.1.0",
   "pid":4242}`; `RecorderStatus` gains `"audio":[{"role":"game","level_db":-18.5,
   "peak_db":-3.25,"drift_ppm":12.5,"connected":true}]` (defaults to `[]`).
8. Settings defaults (ADR-0013, F-04a): before `voice.enabled: true, microphone.enabled: true,
   replay.buffer_seconds: 120` → after `false, false, 150`; new `audio.include_voice_in_mix:
   false` and `upload.upload_voice_tracks: false` (both serde-default false).
9. Readers now reject: non-individual SteamIds (e.g. `"0"`, `"18446744073709551615"`), windows
   with `end_ms <= start_ms`, unknown `RegisterServerRequest.region`; readers now accept:
   `null` floats, unknown event/kind/message/error-code/vendor/format/region strings.
10. New types (additive): `ApiErrorCode`, `ClipConflict`, `Health`, `PageQuery`,
    `TelemetryAck.ignored`, `GoodbyeReason`, `AudioSourceStatus`, `HandshakeError`,
    `desktop::{AudioDeviceInfo, AudioDeviceKind, EncoderInfo, EncoderVendor,
    UpdateClipRequest, DeleteClipRequest}`, `settings::{SettingsError, limits}`.
Consequences: golden fixtures regenerated (tests/integration/fixtures/contracts); QA
known-issue tests C-1/2/4/5/7/8/14 and SEC-015 are now regression tests. Behavioural follow-ups
outside T2.0: ADR-0012 feed-after-round-end enforcement and `round_ended` emission (T2.2),
ADR-0013 recorder mix exclusion and uploader track stripping (audio/uploader owners).
**Additive under this ADR (T2.8, lead-approved, no new ADR):** F-19 `map: Option<String>`
(`#[serde(default, skip_serializing_if = "Option::is_none")]`) on `MatchStarted`,
`MatchContext`, `LiveMatch`; rule `telemetry::is_valid_map_name` (1–64 printable chars), null
when unknown, never inferred. F-25 `ApiErrorCode::ReauthRequired` (`"reauth_required"`; older
readers decode `Unknown`). Fixtures regenerated (+`api/error_code_reauth_required.json`).
**Additive under this ADR (T2.9, F-27, proposed by Agent 08; lead to confirm):**
`AdminClipItem.sha256_verification: Sha256Verification` (`pending|verified|mismatch|error`,
`#[serde(other)] unknown`; `#[serde(default)]` = `pending`) and `quarantined_at:
Option<UnixMillis>` (omitted when `None`); `ServerMessage::ClipQuarantined { clip_id, reason }`
(older desktops decode `unknown` and ignore it). Fixtures added (`api/admin_clip_item_*`,
`api/sha256_verification_*`, `realtime/server_clip_quarantined`); nothing renamed or removed.
**Additive under this ADR (T2.13b/T2.15/T2.17, lead-approved 2026-12-07):**
`AudioTrackInfo.sources: Option<Vec<AudioRole>>` (SEC-201; absent ⇒ a Mix may contain voice/mic,
see ADR-0013 amendment); `csl_contracts::paths` local-path rules (SEC-206); `api::ApiReason`
(`#[serde(other)] Unknown`) and `ApiErrorReason` beside the unchanged `ApiError`;
`TelemetryEngineStats` (`GET /v1/admin/stats/telemetry`); `StorageAnalytics.sha256_pending`,
`sha256_oldest_pending_at`, `maintenance_job_panics` (all `#[serde(default)]`);
`AdminClipItem.contains_private_audio: bool` (`#[serde(default)]`, omitted when false; derived
at read time; the server flags and logs, it does not reject — the voice opt-in is client-side).
**Additive under this ADR (T2.32, lead-approved 2026-12-07, Agent 01):** module
`csl_contracts::audio_names` (shared MP4 audio `hdlr` vocabulary, ADR-0013 amendment 3; no wire
change); `AdminClipItem.file_audio_check: Option<FileAudioCheck>` (`#[serde(default)]`, omitted
when `None` = not checked) with `FileAudioCheck { outcome, contains_private_audio: Option<bool>,
declared_understates, unrecognised_tracks }` (all but `outcome` `#[serde(default)]`) and
`FileAudioCheckOutcome` (`checked|beyond_scan_limit|no_moov|truncated|malformed`,
`#[serde(other)] unknown`); P-H4 `RecorderStatus.encode_latency_histogram:
Option<LatencyHistogram>` (`#[serde(default)]`, omitted when `None`) with `LatencyHistogram
{ p50_us, p95_us, p99_us, max_us: u32, samples: u64 }` over a rolling
`ENCODE_LATENCY_WINDOW_MS` = 10 s. The existing `encode_latency_us: u64` (smoothed mean) is
unchanged — retyping it as first proposed would be breaking. Fixtures added
(`api/admin_clip_item_file_audio_understated`, `api/file_audio_check_*`,
`recorder/latency_histogram`, `recorder/status_encode_latency_histogram`); no existing fixture
changed.

## ADR-0012 — No live competitive information to players · Accepted · 2026-12-06
Context: SEC-003 — pushing enemy alive counts and a live kill feed to players during a round
gives information the game client does not show and could make CSL Capture a cheat aid.
Decision: during a live round the realtime channel sends a player **only** (a) their own
highlights/clip triggers, (b) match/round metadata that is already public in-game (round
number, round results *after* the round ends, final score). No enemy alive counts, positions,
or kill feed until the round has ended. `LiveTeam.alive` is omitted for players (staff
dashboards may see it after the round). The desktop tournament view shows round results and
own highlights only. Highlight push to the owning player is allowed because it concerns the
player's own past actions, but desktop must not surface highlight *content* (e.g. "1v3
clutch" implies enemy count) as a notification until the round ends — it saves silently and
notifies after `RoundEnded`.
Consequences: less "live" UI; required to credibly claim no competitive advantage.

## ADR-0013 — Voice and microphone capture are opt-in and never in uploads by default · Accepted · 2026-12-06
Context: SEC-004 (GDPR, third-party voices in Discord audio).
Decision: `AudioSettings` defaults: game on; voice (Discord) **off**; microphone **off**. When
enabled, voice/mic are written only to their separate tracks and are **excluded from the Mix
track** unless the user enables "include voice in mix". Uploads strip Voice/Mic tracks unless
the user explicitly opts in per clip or globally ("upload voice tracks", default off).
Consequences: contract default change (non-wire) + recorder/uploader behaviour; first-run UI
explains the options.
Amendment (Agent 02, SEC-201/SEC-212, 2026-12-07): the Mix is **self-describing** and every
consumer fails closed.
* Contract (additive, non-breaking): `AudioTrackInfo.sources: Option<Vec<AudioRole>>` lists the
  source roles a track may contain (canonical order Game, Voice, Microphone). **Absent / `null`
  means unknown**: a Mix with no `sources` *may contain voice and microphone* and is treated as
  private; a separate track with none is its own role. `AudioTrackInfo::may_contain_private_audio`
  and `tracks_may_contain_private_audio` implement this; nothing else may decide from `role` alone.
* Recorder truthfulness: every encoded AAC frame carries the sources mixed into it (a 1-byte set,
  covering encoder delay/overlap), so a live "include voice in mix" toggle is reflected in the
  clip that spans it; the saved clip's `sources` is the union over the clip. The MP4 `hdlr` name
  records the same thing: `Mix (Game)`, `Mix (Game + Voice)`, `Mix (Game + Voice + Microphone)`,
  `Mix (none)`; separate tracks `Game` / `Voice` / `Microphone`. A bare `Mix` (pre-amendment
  files) is a Mix of unknown content; any other audio handler name is unidentified.
* Remux (`csl_capture::mux::remux_audio`, `remux_without_roles`): dropping Voice/Microphone also
  drops every track that *may* carry them (a voice-carrying, legacy or unknown Mix) and drops
  unidentified audio tracks unless the caller explicitly keeps them. `probe_audio_tracks` reads a
  file's audio layout for upload gates; `RemuxInfo.audio_tracks` describes what was kept and is
  the source for the uploaded clip's metadata.
* Uploader: with "upload voice tracks" off, an upload is allowed only if no kept track may
  contain private audio (checked on the remuxed file, not on stored metadata).

Amendment 2 (lead, SEC-301/SEC-313, 2026-12-07): the Game-audio **system-loopback fallback is
opt-in** (`AudioSettings.allow_system_loopback_fallback`, `#[serde(default)]` = false). When on,
Game frames captured from the whole output device are stamped `{Game, Voice}` (track name
`Game (system loopback)`, read back as `[game, voice]`), so the SEC-201 upload gate strips them
unless voice uploads are allowed. Only genuine "not supported" errors trigger it; other
activation errors are transient. `RecorderStatus.game_audio_mode` (`process_loopback`,
`system_loopback`, `unavailable`, `#[serde(other)] unknown`) lets the desktop warn while it is
active. SEC-313: Voice and Microphone tracks are private whatever their `sources` say. All
additive under ADR-0011.

Amendment 3 (Agent 01, SEC-305, T2.32, 2026-12-07): **one vocabulary, and the server checks the
file.** The audio track handler names (amendment 1) are defined once in
`csl_contracts::audio_names`: `audio_track_handler_name` (the writer, byte-for-byte what the
recorder muxer writes) and `classify_audio_handler_name` (readers). Matching is exact bytes
(case-sensitive, no trimming, canonical spelling only); bare `Mix`, `Voice`, `Microphone`,
`Game (system loopback)`, any list naming Voice or Microphone, and **any unrecognised name** are
private (fail closed). The recorder, the upload strip and the backend must use this module instead
of their own copies (switch pending at T2.32: Agent 02 `mux/handler.rs`, Agent 08
`mp4_tracks.rs`). After upload the backend reads the stored MP4's audio track names and records
the result as `AdminClipItem.file_audio_check`, **visible to staff only**. The effective
`contains_private_audio` is **declared OR found**; a file that could not be read keeps the
declared value. When the file says more than the declaration (`declared_understates`) the
backend logs a warning and staff see "declared vs found". It **never rejects** a clip on this:
the voice-upload opt-in is client-side and invisible to the server.

Amendment 3 note (lead, review 2026-12-07 R-01/R-02/R-03, T2.42/T2.43): **limits of the file
check.** The check reads the track *labels* the client wrote into the file (`hdlr` names); it
cannot prove what audio a track contains. A modified file can carry wrong labels (for example a
voice track relabelled `Game` with a lossless remux), so the check is a mistake detector and a
staff signal, not a privacy guarantee; the admin UI says "Track labels in file". To narrow the
easy evasions the scanner fails closed on odd layouts: every non-`vide` track is classified as
audio-bearing; zero tracks, no video track, a `trak` without `hdlr`, more than one `hdlr` per
`mdia`, or a second top-level `moov` are `malformed`; staff see "Labels unreadable" on clips
declared clean whose labels could not be read. A file audio **recheck** (F-67) that finds the
stored bytes no longer match the verified SHA-256 quarantines the clip exactly like the primary
verifier (F-27), audited with `detected_by = file_audio_recheck`.

## ADR-0014 — Verified highlights are server-authored · Accepted · 2026-12-06
Context: SEC-002 — clients could cite real events while supplying forged kinds/score.
Decision: highlights are created and stored only by the backend highlight engine. A clip
references `highlight_id`; on registration the backend copies kinds, score, window, match
context from its own row and sets `verified` only if the highlight belongs to the caller's
SteamID. Client-supplied highlight fields are ignored for verified clips (kept only as
`source: manual`).

## ADR-0015 — CSL Capture is separate from Medal.tv · Accepted · 2026-12-06
Context: 8v8.gg's public "League Highlights" programme names Medal.tv as the League's clip
partner (players paste Medal links on match pages). CSL Capture records and reviews clips in its
own pipeline (recorder → R2 → staff dashboard).
Decision (project owner, 2026-12-06): keep CSL Capture **separate** from Medal for now.
* No Medal integration, import/export, links or API use; no Medal branding or terminology
  ("moments") in either app.
* CSL Capture must not claim to feed, replace or be part of 8v8.gg League Highlights, the
  Clipper badge or its XP; UI copy speaks only about CSL Capture's own staff review.
* No code depends on Medal, so revisiting this later (coexist/replace) is a product change,
  not a migration.
Consequences: brand brief §9 updated; any future link-out to 8v8.gg pages needs owner approval.
Amendment (owner, 2026-12-06): the project owner states CSL Capture is built **as a partner of
CSL**. The apps may therefore present themselves as an official CSL partner product and use the
CSL artwork supplied by the league. Separation from Medal is unchanged. Features are still only
described as they actually work: no claim of League Highlights/XP integration until such an
integration exists, and no CSL API is assumed until CSL provides its documentation.
Amendment 2 (owner, 2026-12-07): "Official CSL partner" also appears in the installer and the
Windows Apps & features entry (publisher/description metadata).

## ADR-0012a — Staff live view follows the player view (SEC-202) · Accepted (lead, interim) · 2026-12-07
Context: security round 2 (SEC-202) found editor/admin sockets not on the match roster still get
live alive counts and the kill feed mid-round. Staff accounts are a leak path (stream sniping,
a staff member who also plays, a compromised staff token).
Decision (interim, fail-closed): every realtime subscriber, staff included, gets the ADR-0012
player view while a round is live: no alive counts, no kill feed until `RoundEnded`. A future
**caster/observer** role with an explicit broadcast delay may be added only after CSL defines it
(who gets it, delay length); that is a product decision for the owner/CSL.
Consequences: the admin dashboard has no live mid-round enemy information; post-round data is
unchanged. QA's e2e "staff saw 9 live" positive control is inverted to "staff saw 0 mid-round".
Addendum (lead, SEC-307, 2026-12-07): admin telemetry engine stats (`GET /v1/admin/stats/telemetry`)
are served from a snapshot at least 60 s old (60–75 s for a steady poller), so per-server
counters cannot signal live round activity. Alert thresholds tolerate the lag.

## ADR-0016 — Read-only monitoring credential (F-64) · Accepted (lead approved for implementation 2026-12-07) · 2026-12-07
Context: the alert poller (`docs/release/ops-alerting.md`, `infra/deploy/poll-admin-alerts.sh`)
reads `GET /v1/admin/storage` and `GET /v1/admin/stats/telemetry`. These are admin routes, and
the only credentials are 15 min access tokens and rotating refresh tokens (ADR-0010). Today the
poller has to hold a **staff refresh token**. That token has full admin power (roles, server
secrets, downloads). Under SEC-005 it dies after 12 h idle and 7 d absolute, so someone must
sign in again every week. Each poll also rotates it, so the poller has to write the secret store
on every run and only one poller can exist. Design proposal: AGENT-08a T2.30.

Data check (code at `280d7da`): `StorageAnalytics` (`admin::storage`) **contains personal
data**: `top_users[]` = `user_id`, `display_name` and per-user clip count/bytes (top 10 by
volume). The other fields are aggregate (`by_review_status`, `by_day`, totals, verifier backlog,
`maintenance_job_panics`). `TelemetryEngineStats` (`admin::telemetry_stats`) has no per-user
data: it holds game-server ids and counters, and `state.players` is a count. It is served from
the ≥ 60 s delayed snapshot (ADR-0012a addendum, SEC-307).

Decision:
1. **Principal.** A *monitoring credential* is an admin-issued bearer secret. It is not a user,
   holds no role and is never granted by Steam sign-in. Table `monitoring_credentials`.
   At most 5 are active at once (`MAX_ACTIVE_MONITORING_CREDENTIALS`).
2. **Separate namespace, explicit allow-list view.** A credential can read exactly two routes,
   both `GET`:
   * `GET /v1/monitor/storage` returns `MonitoringStorageHealth`: totals, uploads in progress or
     aborted, `sha256_pending`, `sha256_oldest_pending_at` and `maintenance_job_panics`. It
     has **no `top_users` and no `by_day`**. The type is an allow-list
     (`csl_contracts::monitoring`), so a field added to `StorageAnalytics` later is not exposed
     until someone adds it here on purpose. Field names match `StorageAnalytics`, so the
     poller's `jq` filters stay the same.
   * `GET /v1/monitor/telemetry` returns `TelemetryEngineStats`, the same delayed snapshot as the
     admin route.

   Both also accept an admin access token, so a poller can be tested with a personal session.
   `/v1/admin/*` is unchanged and admin-only. `/health` and `/health/ready` stay public and need
   no credential.
3. **Refused everywhere else, structurally.** `authenticate_token` serves `AuthUser`,
   `RequireEditor`, `RequireAdmin` and the realtime upgrade. It refuses any bearer starting with
   `csl_mon_` with `403 forbidden` before it touches the database. A route added later is
   therefore closed to monitoring credentials by default. Only the new `RequireMonitor`
   extractor accepts the credential, and only the two routes above use it.
4. **Token.** The token is `csl_mon_<id: 32 lowercase hex>.<secret: 32 random bytes,
   base64url, 43 chars>`, 84 characters in all, parsed strictly (`MonitoringToken::parse`).
   * It is shown once, in the `201` response (`Cache-Control: no-store`).
   * The server stores `SHA-256(secret)` only, as ADR-0010 does for other tokens. Salting and
     key stretching are unnecessary for a 256-bit random secret.
   * The id is not secret. It allows a per-credential lookup, `last_used`, auditing and log
     lines without the secret. The prefix allows secret scanning.
   * The hash comparison is constant-time.
   * An unknown id, a wrong secret, a revoked or expired credential and a malformed token all
     get the same `401 unauthorized` body (no oracle).
5. **Lifetime.** `expires_at` is mandatory: 1–90 days, default 90. There is no renewal.
   * **Rotation:** create a new credential, deploy it, then revoke the old one. Overlap is
     allowed, unlike refresh tokens.
   * **Revocation:** an admin revokes with no step-up, because an incident must not wait for a
     re-login. It takes effect on the next request (one indexed lookup per request, no cache).
   * **Creation** needs admin plus a recent login (≤ 10 min, `reauth_required`), like
     server-secret operations.
   * Credentials survive when their creator is demoted or deleted (`created_by` → `NULL`). The
     runbook rotates them when staff leave.
   * Rows are purged 90 days after revocation or expiry.
6. **Rate limit.** Each credential may make 30 requests per minute (`CSL_RL_MONITOR_PER_MIN`,
   per process as with every limit, F-08d). Requests over the limit get `429` with
   `Retry-After`. Failed monitoring-token authentications count against the existing per-IP
   `AuthIp` bucket.
7. **Audit and visibility.** The audit log records `monitoring_credential.create`, `.revoke`,
   `.use` (first accepted request per credential per UTC day) and `.rejected` (a well-formed
   token for a known id with a bad secret, or revoked or expired; at most once per credential
   per hour). None of these rows contains the token, the secret or its hash. A monitoring token
   presented on any other route is logged at `warn` with its id and path. It gets no audit row,
   because the input is unauthenticated. Admins see `last_used_at` and `last_used_ip`, updated
   at most once a minute. Responses to a credential carry `X-CSL-Credential-Expires-At`
   (Unix ms) so the poller can warn before expiry.

Alternatives:
* **Static env token `CSL_MONITOR_TOKEN`** as a stop-gap: **rejected**. It would need the same
  extractor, routes and prefix refusal, which is about 70 % of this work. It would also be one
  shared value with no expiry, no per-poller identity and no audit, revocable only by a redeploy,
  and a second auth path that would never be removed. Phase 1 below makes the real credential
  usable with `curl` before the admin UI exists, so a stop-gap gains nothing. Until phase 1
  ships, the documented staff refresh-token workaround stays, with its weekly re-login.
* **Service account (a user with the admin role and a long-lived token):** rejected. It has full
  admin power and bypasses the SEC-005 staff lifetimes.
* **Same paths with principal dispatch** (`/v1/admin/storage` empties `top_users` for a monitor):
  rejected. It fails open for future fields, an empty list looks like "no uploads", and it puts
  a non-user principal inside the admin namespace.
* **Making the two endpoints public, or IP allow-listing:** rejected. Counts and server ids are
  not public (SEC-307), and the deployment has no stable source IPs or mTLS at the edge.

Consequences: one forward-only migration, about 1.5 days of backend work and a small admin page.
Contracts are additive (T2.40; module `csl_contracts::monitoring`, fixtures `api/monitoring_*`).
`PROTOCOL_VERSION` is unchanged. The poller no longer holds an admin-capable secret, and several
pollers can run. A monitoring credential leaked from a scheduler exposes aggregate health
counters, delayed engine counters and the credential's own expiry, nothing else.

**Implementation checklist, Agent 08** (phase 1, API only):
1. Migration `…_adr0016_monitoring_credentials.sql`:
   ```sql
   CREATE TABLE monitoring_credentials (
       id           uuid   PRIMARY KEY,                         -- UUIDv7
       name         text   NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64),
       secret_hash  bytea  NOT NULL CHECK (octet_length(secret_hash) = 32),  -- SHA-256(secret)
       created_by   uuid   REFERENCES users (id) ON DELETE SET NULL,
       created_at   bigint NOT NULL,
       expires_at   bigint NOT NULL CHECK (expires_at > created_at),
       last_used_at bigint,
       last_used_ip text,
       revoked_at   bigint,
       revoked_by   uuid   REFERENCES users (id) ON DELETE SET NULL
   );
   CREATE INDEX monitoring_credentials_active_idx ON monitoring_credentials (expires_at) WHERE revoked_at IS NULL;
   CREATE INDEX monitoring_credentials_created_by_idx ON monitoring_credentials (created_by);
   CREATE INDEX monitoring_credentials_revoked_by_idx ON monitoring_credentials (revoked_by);
   ```
2. In `authenticate_token`, before the query:
   `if csl_contracts::monitoring::is_monitoring_token(token)` → `ApiErr::forbidden("monitoring
   credentials can only read /v1/monitor/*")`, with a `warn!` (credential id when it parses,
   never the token).
3. `auth::monitor::RequireMonitor`, an enum `Credential { id, expires_at } | Admin(AuthUser)`:
   * A bearer with the prefix goes through `MonitoringToken::parse`, then
     `SELECT secret_hash, expires_at, revoked_at … WHERE id = $1`, then a constant-time compare
     of `crypto::hash_token(secret)`. Every failure is the same 401 and counts against
     `Limit::AuthIp`.
   * An accepted credential gets the new `Limit::MonitorCredential` (`mon:<id>`, 30/min). Then
     `UPDATE … SET last_used_at, last_used_ip WHERE id = $1 AND (last_used_at IS NULL OR
     last_used_at < now - 60000)`, which also decides the daily `.use` audit row. The response
     carries `X-CSL-Credential-Expires-At`.
   * Any other bearer goes through `AuthUser` and must be admin, else 403.
4. Routes `GET /v1/monitor/storage` (aggregate SQL only: do not run the `top_users` or `by_day`
   queries) and `GET /v1/monitor/telemetry` (`state.sink.stats()`, 404 without an engine). No
   other handler takes `RequireMonitor`.
5. Admin endpoints (contracts in `csl_contracts::monitoring`):
   * `GET /v1/admin/monitoring-credentials` (admin) → `[MonitoringCredentialSummary]`, newest
     first. `status` comes from `MonitoringCredentialStatus::at` and `created_by_name` from a
     join.
   * `POST` (admin plus `require_recent_login`) → `MonitoringCredentialCreateRequest::validate`
     (400 `validation_failed`, `field`). Under `pg_advisory_xact_lock`: 5 active credentials →
     409 `conflict`. The secret is `crypto::random_token()` and the token
     `MonitoringToken::format`. Returns 201 `MonitoringCredentialCreated` with
     `Cache-Control: no-store`.
   * `DELETE /{id}` (admin, no step-up) → 204, idempotent; 404 unknown.
6. Audit actions as in decision 7, with `target_type = "monitoring_credential"`. Maintenance
   `prune` deletes rows 90 days after `revoked_at` or `expires_at`.
7. Config `CSL_RL_MONITOR_PER_MIN` (default 30), documented in `services/api/README.md`.
8. Tests that must exist:
   * **Route sweep:** with a valid monitoring token, every route in `app.rs` and every method
     gets no 2xx. Every bearer route gets exactly 403 `forbidden`, and so does the realtime
     upgrade via `Authorization` and via `Sec-WebSocket-Protocol`. The route list must fail the
     test when `app.rs` gains a route it does not list (export the table from `app.rs`).
   * `/v1/monitor/*`: the token gets 200 and an admin token gets 200. Editor and player get 403;
     no token gets 401. The storage JSON keys equal the allow-list and contain no user id or
     display name.
   * Revoked, expired, wrong-secret, unknown-id and malformed tokens get the same 401.
   * The 31st request per minute gets 429 with `Retry-After`.
   * Create needs admin (403), a recent login (403 `reauth_required`) and valid input (400); a
     6th active credential gets 409.
   * The DB and the audit log never contain the token or the secret; the list never contains a
     hash.
   * `last_used` is throttled; the `.use` and `.rejected` audit rows are throttled.

**Agent 09** (phase 2, admin UI; admin role only, hidden for editors):
* A "Monitoring credentials" page. The list shows name, status badge (`active`/`expired`/
  `revoked`/`unknown`), created (time and creator, or "deleted account"), expires ("in N days",
  warning under 14), last used (time and IP, or "never") and a revoke action on active rows.
* Create dialog: name 1–64 and days 1–90 (default 90). Reuse the `reauth_required` step-up
  flow; a 409 says "5 active credentials: revoke one first".
* Show the token **once**, with copy and a "will not be shown again" warning. Keep it only in
  the mutation result or component state and clear it on close. Never put it in
  `sessionStorage`/`localStorage`, a query cache, the URL, logs or error reports.
* Revoke asks for confirmation, then reloads the list.
* Decoders follow the `api/monitoring_*` fixtures (`pnpm fixtures:sync`).

**Agent 13** (runbook `docs/release/ops-alerting.md` "Credential" and
`infra/deploy/poll-admin-alerts.sh`), once phase 1 is deployed:
* The poller uses `CSL_MONITOR_TOKEN` from the scheduler's secret store and calls
  `/v1/monitor/storage` and `/v1/monitor/telemetry`. The `jq` fields are unchanged. Remove the
  staff refresh-token workaround.
* Exit codes: 401 means revoked or expired, so page. 403 means wrong route or old script. 429
  means polling too fast.
* Warn (exit 1) when `X-CSL-Credential-Expires-At` is less than 14 days away.
* **Rotate** every ≤ 90 days and when an admin leaves: create, store, verify one poll, then
  revoke the old one.
* **Leak response:** revoke in the admin UI (immediate), create a replacement, then review
  `audit_log` actions `monitoring_credential.use` and `.rejected` for unknown IPs.
* Add a secret-scanning custom pattern: `csl_mon_[0-9a-f]{32}\.[A-Za-z0-9_-]{43}`.

## ADR-0017 — Refresh rotation keeps reuse detection and gains an idempotent retry window (F-54, m-9) · Accepted in principle; implementation gated on an Agent 11 review of the derived-token design (lead, 2026-12-07) · 2026-12-07

Lead note: the derived refresh tokens amend ADR-0010 and add a server key. Before Agent 08 implements
this, Agent 11 reviews the derivation, key handling and rotation, the six window conditions and the
accepted same-network residual. If that review rejects the design, the "supersede" alternative applies.
Context (code at `280d7da`):
* **Current behaviour.** `auth::rotate_refresh` locks the presented token's row
  (`FOR UPDATE OF t`). An unused token is marked used and a new random pair is issued. A token
  that was **already used** revokes its whole family (`revoked_reason = 'refresh_reuse'`),
  deletes the family's access tokens, closes its sockets (`Goodbye{session_revoked}`, F-31),
  writes audit `auth.refresh_reuse` and answers 401. Unknown, expired or revoked tokens get 401
  without revocation. Rotation with reuse detection is the OAuth 2.0 Security BCP (RFC 9700)
  pattern and stays.
* **m-9, lost response.** If the response to a successful rotation is lost (Wi-Fi blip, proxy
  reset, client timeout), the client never learns the successor, and its only possible retry
  (the old token) revokes the family. The user is signed out and their sockets close. The
  desktop's HTTP client allows 60 s per request (`auth.rs`), so even a quick retry arrives late.
* **Concurrency.** The desktop core already single-flights refreshes in-process (`auth.rs`, one
  async lock). The tray is in the same process and the recorder holds no token, so desktop plus
  tray is **not** a concurrent-refresh case. The admin SPA single-flights per tab, but a
  *duplicated* browser tab copies `sessionStorage`. Two tabs then hold the same refresh token and
  the same expiry, so they refresh almost together, and the second refresh signs both out.

Decision:
1. **Keep** single-use refresh tokens, reuse detection and family revocation.
2. **Add an idempotent retry window.** A presented refresh token that is already used is answered
   with **the very same `TokenPair` its first use produced** (same access token, same refresh
   token, same `access_expires_at`) instead of revoking, when **all** of these hold:
   * **(a)** at most G seconds have passed since its use: `CSL_REFRESH_GRACE_S`, default **60**,
     `0` disables (today's behaviour), at most 120, and it must be below `CSL_ACCESS_TTL_S`;
   * **(b)** its successor refresh token is still unused;
   * **(c)** the client IP bucket (IPv4 /32, IPv6 /64, `ratelimit::ip_bucket`; never `unknown`)
     equals that of the first use;
   * **(d)** the family is neither revoked nor expired, and the token itself has not expired.
     Otherwise the answer is 401 *without* revocation, as today;
   * **(e)** the pair can be re-derived and checks out (see 3);
   * **(f)** the window was **not** used on the previous rotation of this family: the token's
     predecessor has no `replayed_at`. The first replay of a token sets its `replayed_at`.

   If (d) holds but any other condition fails, it is **reuse** and the family is revoked as
   today. Replays inside the window insert no rows, extend no lifetime and leave
   `last_refreshed_at` unchanged. Because the answer is identical, the number of replays is not
   security-relevant (no cap beyond `AuthIp`).
3. **Same pair without storing it (hashed tokens only, ADR-0010).** Successor tokens are
   **derived**, not drawn.
   * **Key.** `K_r = HMAC-SHA256(CSL_SECRET_KEY, "csl/refresh-successor/v1")`.
   * **Derivation.** On each rotation of token `R0`, draw a 32-byte nonce `N` (OsRng) and
     compute `R1 = b64url(HMAC-SHA256(K_r, "refresh" ‖ N ‖ R0))` and
     `A1 = b64url(HMAC-SHA256(K_r, "access" ‖ N ‖ R0))`. Both have the same 43-character format
     as today. Only `SHA-256(R1)` and `SHA-256(A1)` are stored, as now.
   * **Stored on `R0`'s row:** `N`, the successor's row id and
     `used_ip_mac = HMAC-SHA256(K_r, "ip" ‖ bucket)`, so no raw IP is stored.
   * **Replay check.** A replay recomputes `A1`/`R1` from the presented `R0` and `N`. It requires
     `SHA-256(R1)` to equal the successor row's hash and `SHA-256(A1)` to be a live access
     token, and returns the stored `access_expires_at`.
   * **Fail closed.** A changed `CSL_SECRET_KEY`, an erased nonce or any mismatch means reuse.
   * **Erasure.** Maintenance `prune` sets `N` and `used_ip_mac` to `NULL` once a token has been
     used for longer than G. After that, nothing (not even the database and the key together)
     can turn an old `R0` into its successor.
   * **Initial pairs** (device flow) stay plain random.
4. **Decision table** for a presented refresh token:

   | Token state | Result |
   |---|---|
   | not found | 401, no revocation |
   | family revoked or expired, or token expired | 401, no revocation |
   | unused | rotate (derived successor, store `N`, IP MAC and successor id) |
   | used, (a)–(c), (e) and (f) hold | 200, same pair; set `replayed_at` once; audit `auth.refresh_grace` |
   | used, anything else | revoke family, 401; audit `auth.refresh_reuse` with `reason` |

   The `reason` is one of `outside_window`, `successor_used`, `ip_mismatch`, `no_nonce`,
   `derivation_mismatch` or `consecutive_replay`.

Threats:
* **Stolen token replayed from another network inside the window:** (c) fails, so the family is
  revoked (as today).
* **Stolen token replayed from the same IP bucket inside the window, after the user rotated it:**
  the attacker receives the user's *same* pair rather than a new branch. This is the accepted
  residual. It needs theft of a token that is at most 60 s old, the same /32 or /64, and that
  timing. Detection is deferred, not lost. Both holders now share one access expiry, so they
  refresh `R1` at about the same time. Whoever comes second is refused by (f), even inside the
  window, and the family is revoked. That happens at the next rotation, within one access
  lifetime (≤ 15 min). Today the family would be revoked at once.
* **Attacker uses a stolen token first, user replays within G from the same bucket:** the user
  shares the attacker's pair, and detection is deferred as above. From another bucket the family
  is revoked at once, as today.
* **Database read plus `CSL_SECRET_KEY` plus a used token:** this can derive the successor only
  while `N` exists, at most G plus the prune interval (≤ about 11 min with defaults). Holding
  both secrets is already a full compromise (game-server secrets). A database read alone is
  useless: `N` without `K_r` and `R0` reveals nothing.
* **Flooding:** replays are answered from existing rows and stay under `AuthIp`.

Alternatives:
* **No window, client-only fixes:** rejected as the sole fix. A lost response cannot be repaired
  by the client, which never received `R1`, so the only recovery is a new sign-in. The client
  rules below are still required.
* **Accept the previous token and mint a new sibling pair** (the "reuse interval" or "grace
  period" of hosted identity providers): rejected. It forks the family, and a thief replaying
  inside the window gets an independent long-lived branch that reuse detection never links back.
* **Mint a new pair and invalidate the first successor ("supersede"):** no key and no fork, but
  not idempotent. Two near-simultaneous callers get different pairs, and the loser's next
  refresh revokes the family, so duplicated tabs still break, and every replay writes rows. This
  is the fallback if the lead rejects derived tokens.
* **Keep the successor encrypted for G seconds:** rejected. Database plus key alone would recover
  live tokens, which contradicts hashed-at-rest.

Consequences: no wire change: same endpoint, request, response and 401 cases (with `G = 0` the
behaviour is exactly today's). ADR-0010 is amended: rotated tokens are HMAC-derived but still
opaque, unpredictable and hashed at rest. There is one migration, one config variable and a new
branch in `rotate_refresh`. SECURITY.md (Agent 11) records the residual above.

**Implementation checklist, Agent 08:**
1. Migration `…_adr0017_refresh_retry_window.sql`:
   ```sql
   ALTER TABLE refresh_tokens
       ADD COLUMN successor_id    uuid  REFERENCES refresh_tokens (id) ON DELETE SET NULL,
       ADD COLUMN successor_nonce bytea CHECK (successor_nonce IS NULL OR octet_length(successor_nonce) = 32),
       ADD COLUMN used_ip_mac     bytea CHECK (used_ip_mac IS NULL OR octet_length(used_ip_mac) = 32),
       ADD COLUMN replayed_at     bigint;
   CREATE INDEX refresh_tokens_successor_idx ON refresh_tokens (successor_id);
   CREATE INDEX refresh_tokens_nonce_idx ON refresh_tokens (used_at) WHERE successor_nonce IS NOT NULL;
   ```
2. `crypto.rs` gains `refresh_successor_key`, `derive_successor(k, nonce, prev) -> (access,
   refresh)` and `ip_mac(k, bucket)`. `issue_tokens` (random, device flow) is split from
   `issue_successor_tokens`.
3. `rotate_refresh(state, token, client_ip)`:
   * Keep `FOR UPDATE OF t`. Read the successor row without a lock (a concurrent rotation of
     `R1` only defers detection, see Threats).
   * Add `RefreshOutcome::Replayed { pair, user_id, family_id }` and follow the decision table
     in that order.
   * With G = 0, or an `unknown` IP, store no nonce or MAC.
4. Audit `auth.refresh_grace` with `{seconds_since_use}`, and `auth.refresh_reuse` with
   `{reason}`. Never put tokens, nonces, hashes or MACs in audit rows or logs.
5. Config `CSL_REFRESH_GRACE_S`: default 60, at most 120; a startup error if it is at least
   `CSL_ACCESS_TTL_S`.
6. `prune`: `UPDATE refresh_tokens SET successor_nonce = NULL, used_ip_mac = NULL WHERE
   successor_nonce IS NOT NULL AND used_at < now - G`.
7. API.md and README notes: request them from Agent 01.
8. Tests that must exist:
   * **Lost response:** a replay within G from the same IP gets 200, a byte-identical body,
     no revocation and no `Goodbye`. `A1` works and `R1` rotates normally afterwards.
   * **Concurrency:** two concurrent refreshes with one token both get 200 with identical pairs.
   * Revoke with `outside_window` (G = 1 s), `successor_used` (`R0`→`R1`→`R2`, then `R0`),
     `ip_mismatch`, `no_nonce` (after prune), `derivation_mismatch` (key changed between
     rotation and replay) and `consecutive_replay` (replay `R0`, rotate `R1`, then replay `R1`
     inside its window). Each revokes the family, closes its sockets and writes a reuse audit
     row with that reason.
   * A replay into a revoked family gets 401 and does not revive it.
   * G = 0 reproduces today's `refresh_rotates_and_detects_reuse`.
   * Lifetimes, `last_refreshed_at` and the staff clamp are unchanged by a replay.
   * Derivation unit tests: deterministic, `refresh` and `access` differ, the nonce and `R0`
     each change the output, the output is 43-character base64url.
   * No audit row or captured log line contains a token, nonce or MAC.

**Agent 07 (desktop), required with or without the window:**
* Keep the single flight and persist-before-use (`set_tokens` stores the refresh token before the
  pair is used). Pin both with tests.
* Give `POST /v1/auth/refresh` its own timeout: connect 5 s, total 10 s, not the 60 s default.
* On a transport error, timeout, 5xx or 429, retry with the **same** refresh token at most twice
  (after about 1 s and 4 s). Stop 30 s after the first send (`REFRESH_RETRY_BUDGET`, below G).
  After that keep the token and show "offline", not "signed out".
* 401 means signed out (as today) and is never retried.
* If storing a received pair fails, keep using it in memory, log, and retry the store at the next
  refresh. Never go back to the old token while a newer pair is held.
* Test: a mock API that rotates but drops the first response. The retry must get the same pair
  and the session must survive.

**Agent 09 (admin):**
* The same retry budget (`AbortController`, 10 s per attempt, 30 s total) and 401 handling.
* Recommended: share a rotated pair with tabs that hold the same refresh token over a
  `BroadcastChannel`. The window covers a duplicated tab only once, because of rule (f), so
  without this a duplicated tab signs both tabs out at the second rotation (about 15 min).
