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
Amended by ADR-0017 (accepted 2026-12-07, not yet implemented): when the refresh retry window is
on (`CSL_REFRESH_GRACE_S` > 0, default 0), the successor pair of an armed rotation is
HMAC-derived under an ephemeral in-memory key instead of drawn at random. Tokens stay opaque,
unpredictable and hashed at rest; initial (device-flow) pairs stay random.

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

## ADR-0017 — Refresh rotation keeps reuse detection and gains an idempotent retry window (F-54, m-9) · Accepted (amended after Agent 11 reviews T2.45 and T2.51; lead approved for implementation 2026-12-07) · 2026-12-07

Lead note: the derived refresh tokens amend ADR-0010. Agent 11 reviewed the first version
(`docs/reviews/adr-0017-design-review-2026-12-07.md`, findings D17-01..D17-11) and approved it with
required changes RC-1..RC-10. The lead accepted all ten on 2026-12-07; this text includes them.
The derivation key is ephemeral and held in process memory only (RC-1). "Supersede" stays
documented below as the rejected alternative. Agent 11's follow-up review of the amended text
(T2.51, same file, section "T2.51 follow-up") approved the lock order with required edits
RE-1..RE-3 and implementation notes RE-4; the lead approved them and this text includes them
(T2.54).
Context (code at `280d7da`; Agent 11 reviewed at `371f22d`):
* **Current behaviour.** `auth::rotate_refresh` locks the presented token's row
  (`FOR UPDATE OF t`). An unused token is marked used and a new random pair is issued. A token
  that was **already used** revokes its whole family (`revoked_reason = 'refresh_reuse'`),
  deletes the family's access tokens, closes its sockets (`Goodbye{session_revoked}`, F-31),
  writes audit `auth.refresh_reuse` and answers 401. Unknown, expired or revoked tokens get 401
  without revocation. Rotation with reuse detection is the OAuth 2.0 Security BCP (RFC 9700)
  pattern and stays.
* **m-9, lost response.** If the response to a successful rotation is lost (Wi-Fi blip, proxy
  reset, client timeout, or the server's 30 s `TimeoutLayer` answering **408** after the rotation
  committed), the client never learns the successor, and its only possible retry (the old token)
  revokes the family. The user is signed out and their sockets close. The desktop's HTTP client
  allows 60 s per request (`auth.rs`), so even a quick retry arrives late.
* **Concurrency.** The desktop core already single-flights refreshes in-process (`auth.rs`, one
  async lock). The tray is in the same process and the recorder holds no token, so desktop plus
  tray is **not** a concurrent-refresh case. The admin SPA single-flights per tab, but a
  *duplicated* browser tab copies `sessionStorage`. Two tabs then hold the same refresh token and
  the same expiry, so they refresh almost together, and the second refresh signs both out.

Decision:
1. **Keep** single-use refresh tokens, reuse detection and family revocation.
2. **Add an idempotent retry window.** A presented refresh token `R0` that is already used is
   answered with **the very same `TokenPair` its first use produced** (same access token `A1`,
   same refresh token `R1`, same `access_expires_at`) instead of revoking, when **all** of these
   hold:
   * **(a)** at most G seconds have passed since its use (`CSL_REFRESH_GRACE_S`, see 5);
   * **(b)** its successor `R1` is still unused (read under a lock, see 6);
   * **(c)** the client IP bucket (IPv4 /32, IPv6 /64, `ratelimit::ip_bucket`) equals that of the
     first use. The window is **armed** (nonce, key epoch and IP MAC stored) only when the
     resolved client IP parses, is global unicast and is not inside `CSL_TRUSTED_PROXIES`. That
     excludes `unknown`, loopback, private, link-local, CGNAT `100.64.0.0/10`, ULA `fc00::/7`,
     documentation and unspecified addresses. `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP=1` lifts the
     address-class rule for tests and LAN deployments only (default off, a `warn!` at startup
     when set). A rotation that is not armed stores no nonce, and a replay of it is reuse
     (reason `not_armed`);
   * **(d)** the family is neither revoked nor expired, and the token itself has not expired,
     read **after** the row lock (see 6). Otherwise the answer is 401 *without* revocation, as
     today;
   * **(e)** the pair can be re-derived and checks out (see 3);
   * **(f)** the window was **not** used on the previous rotation of this family: the token's
     predecessor has no `replayed_at`. The first replay of a token sets its `replayed_at`;
   * **(g)** the access token `A1` of that pair has never been used to authenticate a request
     (`access_tokens.first_used_at IS NULL`; the realtime upgrade counts as a use). In a genuine
     lost response nobody holds `A1`; in every theft case the first holder normally uses it
     within milliseconds.

   If (d) holds but any other condition fails, it is **reuse** and the family is revoked as
   today. Replays inside the window insert no rows, extend no lifetime and leave
   `last_refreshed_at` and the 12 h idle limit unchanged (the staff clamp still runs and only
   shortens). Because the answer is identical, the number of replays is not security-relevant
   (no cap beyond `AuthIp`).
3. **Same pair without storing it (hashed tokens only, ADR-0010).** Successor tokens of an
   armed rotation are **derived**, not drawn.
   * **Key (RC-1).** `K_e`: a 32-byte key drawn from OsRng and held in process memory only,
     never persisted, logged, exported or derived from configuration (`CSL_SECRET_KEY` is **not**
     involved). The ring holds the current and the previous key and is rotated every P = G
     seconds, so each key lives at most 2G, which covers any use plus G. A key is used for
     derivation only while current, and is zeroized when dropped. Rotation runs on a timer or
     lazily on access; a lazy rotation that finds two or more periods elapsed drops both keys.
     Each key has an **epoch id**: a random non-negative 63-bit value drawn with it (not a
     counter, so a restart or another instance never reuses one).
   * **Derivation input (RC-7).** On each armed rotation of `R0`, draw a 32-byte nonce `N`
     (OsRng) and compute, with `label` one byte (`0x01` access, `0x02` refresh) and `epoch_be64`
     the key's epoch id as 8 big-endian bytes:

     `T(label) = HMAC-SHA256(K_e, "csl/refresh-successor/v2" ‖ 0x00 ‖ label ‖ epoch_be64 ‖ N ‖ R0)`

     `A1 = b64url(T(0x01))`, `R1 = b64url(T(0x02))`. Both have the same 43-character format as
     today. `R0` must be exactly 43 base64url bytes; otherwise the rotation is not armed and its
     successor is random. Only `SHA-256(R1)` and `SHA-256(A1)` are stored, as now.
   * **Stored on `R0`'s row:** `successor_id` (always), and for an armed rotation
     `successor_nonce = N`, `successor_key_epoch` and
     `used_ip_mac = HMAC-SHA256(K_e, "csl/refresh-ip/v2" ‖ 0x00 ‖ bucket)`, all three or none,
     plus `successor_armed = true`. No raw IP is stored, and the MAC is unlinkable once the key
     is dropped.
   * **Replay check.** A replay looks up the epoch in the ring, recomputes `A1`/`R1` from the
     presented `R0` and `N`, and requires `SHA-256(R1)` to equal the successor row's hash and
     `SHA-256(A1)` to be an unexpired access token of a live family. Hashes are compared with
     `subtle::ConstantTimeEq`. It returns the stored `access_expires_at`.
   * **Fail closed.** An epoch whose key is no longer held (restart, deploy, another instance)
     is reuse with reason `key_unavailable`. An erased nonce or any mismatch is reuse too.
   * **Erasure (RC-4).** `successor_nonce`, `successor_key_epoch` and `used_ip_mac` are set to
     `NULL` synchronously: on the predecessor in the transaction that rotates `R1`, and on every
     token of a family in `revoke_family`, `revoke_user_families`, the reuse branch and the (d)
     branch (RE-2).
     Maintenance `prune` stays as the backstop for rows those writes skip (see 6). Independently
     of erasure, once the epoch key is dropped (≤ 2G) nothing (not the database, its backups,
     WAL or replicas, nor `CSL_SECRET_KEY`) can turn an old `R0` into its successor.
   * **Initial pairs** (device flow) and unarmed rotations stay plain random.
4. **Decision table** for a presented refresh token. Rows are evaluated in order; for a used
   token the first failing condition names the `reason`:

   | Token state | Result |
   |---|---|
   | not found | 401, no revocation |
   | family revoked or expired, or token expired (fresh read, (d)) | 401, no revocation |
   | unused | rotate; if armed: derived successor, store nonce, epoch, IP MAC and successor id |
   | used, and (a), (b), (c), (e), (f) and (g) hold | 200, same pair; set `replayed_at` once; audit `auth.refresh_grace` on that first replay only |
   | used, anything else | revoke family, 401; audit `auth.refresh_reuse` with `reason` |

   Reasons, in evaluation order:

   | Order | Reason | Failing check |
   |---|---|---|
   | 1 | `outside_window` | (a) |
   | 2 | `successor_used` | (b) |
   | 3 | `not_armed` | the rotation stored no nonce (G = 0, an unvouched address, a non-43-byte `R0`) |
   | 4 | `no_nonce` | armed, but the nonce was erased (should not occur inside the window; a non-zero counter is worth a look) |
   | 5 | `key_unavailable` | the epoch's key is not in this process's ring (checked before (c), whose MAC needs the key) |
   | 6 | `ip_mismatch` | (c) |
   | 7 | `consecutive_replay` | (f) |
   | 8 | `derivation_mismatch` | (e) |
   | 9 | `access_used` | (g) |
5. **Configuration and rollout gate (RC-9).** `CSL_REFRESH_GRACE_S` is `0` (disabled, today's
   behaviour) or `30..=120` (at least the clients' 30 s retry budget), and below
   `CSL_ACCESS_TTL_S`; anything else is a startup error. **The default is `0`.** The window is
   meaningful only when client-IP resolution is right, so an operator turns it on (recommended
   60) only after the runbook check for that deployment has passed (Agent 13 checklist below).
6. **Transaction and lock order (RC-5).** All refresh paths take locks in one order: refresh
   token rows in chain order (predecessor before successor), then the `token_families` row. No
   transaction waits for a predecessor's lock while it holds a successor's lock or the family
   row:
   * `rotate_refresh` locks `R0` `FOR UPDATE OF t`. If `R0` is used and has a successor, it
     locks the successor row `FOR SHARE` next, **before** touching the family row.
   * It then reads the family again (`clamp_staff_family` also returns `revoked_at`). The
     re-check behind `FOR UPDATE OF t` in READ COMMITTED returns the new version of `t` but the
     snapshot version of the joined family row, so the join's `revoked_at` can be stale
     (D17-04, reproduced by Agent 11).
   * The `A1` lookup joins `token_families` with `revoked_at IS NULL AND expires_at > now` and
     requires `expires_at > now` on the access token. It takes no lock: a first use of `A1`
     committed in the same milliseconds is the accepted race (Threats).
   * Erasures that would lock against this order (the predecessor's columns when rotating `R1`;
     the family's tokens in `revoke_family`, `revoke_user_families`, the reuse branch and the
     (d) branch; maintenance `prune`, RE-1) select their rows `FOR UPDATE SKIP LOCKED`. A row
     held by a concurrent refresh is skipped; that refresh then fails (b) and takes the reuse
     branch, or fails (d); both run the family-wide erasure before committing, so its rows are
     erased when its locks are released. `prune` is the backstop. The epoch key is gone after
     2G in any case (RE-2).
   * Outcome: a rotation of `R1` concurrent with a replay of `R0` ends with either a replay
     before the rotation, or `successor_used`. It never returns a pair whose `R1` is already
     used.
   * Cascading deletes of `token_families` (prune's expired-family delete, account deletion)
     lock the family before its tokens and can deadlock with a refresh of that family. They
     touch only families expired for more than 24 h or already revoked, where every refresh
     answer is 401, so PostgreSQL's deadlock abort (40P01) costs one retry and no security
     decision. This is pre-existing (RE-3).
7. **Audit, counters and headers (RC-6).**
   * `auth.refresh_grace` is written **once per token**, when `replayed_at` is set, with
     `{seconds_since_use}` and the IP in the audit row's IP column (as for
     `auth.refresh_reuse`). Later replays of the same token are counted, not audited, so
     `AuthIp`-bounded floods stay out of the audit log.
   * `auth.refresh_reuse` carries `{reason}` from the table in 4.
   * In-process counters (like `job_panics`): rotations (armed, and unarmed by cause: grace off,
     address not vouched, token format), replays, invalid, and reuse per reason. They are logged
     at `info` every maintenance tick. Read them as: `ip_mismatch` ≈ 0 together with many
     replays suggests misresolved IPs; `key_unavailable` spikes after deploys. Exposing them in
     admin stats or the ADR-0016 monitor view (aggregate, allow-listed) is a follow-up.
   * Responses of `POST /v1/auth/refresh` (200 and 401) carry `Cache-Control: no-store`
     (RFC 6749 §5.1). This is a present-day fix, see below.
   * Logs and audit rows never contain tokens, nonces, MACs, epoch keys, epoch ids or hashes.

Threats:
* **Stolen token replayed from another network inside the window:** (c) fails, so the family is
  revoked (as today).
* **Misconfigured proxy (D17-02):** without correct trust settings every request resolves to
  the proxy's address. A private proxy address is not vouched, so the window is not armed and
  a replay is reuse (`not_armed`), as today. The remaining gap is legacy `CSL_TRUST_PROXY=1`
  behind an extra public CDN hop: every client then resolves to the CDN egress, and (c) holds
  for everyone. This is why the default is `G = 0` and the runbook gate (5) exists.
* **Same-bucket thief replays after the user rotated and used `A1`:** (g) fails, so the family
  is revoked at once (`access_used`), as today.
* **Thief uses a stolen unused token first, user replays within G from the same bucket:** the
  thief has used `A1`, so (g) fails and the family is revoked at once, as today. The user never
  joins the thief's pair.
* **Accepted residual (for SECURITY.md).** A thief shares the user's pair only with all of:
  a refresh token presented within G of its first use; the same IPv4 address or IPv6 /64 as the
  first caller; and an `A1` not yet used by anyone (in practice a lost response, or a race of a
  few milliseconds between the response and its first use). The thief then shares at most one
  access lifetime (≤ 15 min). If either holder refreshes, the second refresh is refused by (f)
  and the family is revoked. If the thief only uses `A1` and never refreshes, no reuse is
  detected (exposure ≤ one access lifetime), but the replay leaves an `auth.refresh_grace`
  audit row. Today the family would be revoked at once.
* **Shared addresses (RC-8, D17-08):** (c) does not distinguish users behind one IPv4 address
  (CGNAT, mobile carriers, campus or corporate NAT, VPN exits, Tor) or one /64 (some public
  Wi-Fi and hosting networks). The residual above applies to them. A dual-stack (Happy
  Eyeballs) or roaming retry changes the bucket, fails (c) and revokes, as today. Buckets are
  not widened (/24, /48), because that widens the residual for every user; the counters in 7
  measure the effect.
* **Database (including backups, WAL and replicas) plus `CSL_SECRET_KEY` plus any token, used
  or not (D17-01):** nothing. The derivation key never leaves process memory and is gone after
  at most 2G, so no successor can be derived offline and a family's chain cannot be followed.
  A database read alone is useless as before.
* **Process memory read:** yields the current and previous `K_e`. It also yields every token in
  flight and `CSL_SECRET_KEY`, so it is already a full compromise; the window adds nothing.
* **Multi-instance deployments (RC-8):** the key ring is per process. A retry that reaches
  another instance, or straddles a restart or deploy, is treated as reuse (`key_unavailable`),
  which is today's behaviour. The deployment is single-instance by design (F-08d). A
  multi-instance deployment gets the window only with sticky routing or a shared key ring, and
  that decision belongs to F-08d.
* **Stale duplicate after use (cost of (g)):** if a client's abandoned first attempt is processed
  by the server *after* its retry succeeded and `A1` was used (a request stalled 10–30 s inside
  the server), the late attempt fails (g) and revokes the family, which is today's behaviour.
  The client rules (short timeouts, single flight) keep this rare.
* **Flooding:** replays are answered from existing rows, audited once per token and stay under
  `AuthIp`.

Alternatives:
* **No window, client-only fixes:** rejected as the sole fix. A lost response cannot be repaired
  by the client, which never received `R1`, so the only recovery is a new sign-in. The client
  rules below are still required.
* **Accept the previous token and mint a new sibling pair** (the "reuse interval" or "grace
  period" of hosted identity providers): rejected. It forks the family, and a thief replaying
  inside the window gets an independent long-lived branch that reuse detection never links back.
* **Mint a new pair and invalidate the first successor ("supersede"):** rejected; it stays the
  documented fallback. It needs no key material, no instance affinity and no amendment of
  ADR-0010's random tokens. It is not idempotent: if a client's abandoned attempt is processed
  after its retry (client timeouts, the 30 s `TimeoutLayer`, connection resets: the m-9
  scenario itself), the later processing invalidates the pair the client kept and signs it out.
  It also needs a "superseded" state that later counts as reuse, and it writes rows on every
  replay. If the in-memory key ring is ever withdrawn, supersede applies with (g), the armed-
  address rule of (c), the lock order of 6, the audit and counters of 7 and the gate of 5
  unchanged, and "a superseded `R1` presented later is reuse (reason `superseded`)".
* **Derive from the persistent `CSL_SECRET_KEY`** (the first version of this ADR): rejected
  after review (D17-01). With that key, the database history (WAL, PITR, replicas, dumps keep
  the nonces after `prune`) and any one token of a family, an attacker could follow the chain
  offline and use every new access token without presenting a refresh token.
* **Keep the successor encrypted for G seconds:** rejected. Database plus key alone would recover
  live tokens, which contradicts hashed-at-rest.

Consequences: no wire change: same endpoint, request, response and 401 cases (with `G = 0`, the
default, the behaviour is exactly today's). ADR-0010 is amended: rotated tokens of an armed
rotation are HMAC-derived under an ephemeral in-memory key, but still opaque, unpredictable and
hashed at rest. A replay that straddles a restart, or reaches another instance, is treated as
reuse (today's behaviour); a multi-instance deployment needs sticky routing or a shared key ring
(F-08d). There is one migration, two config variables, a new branch in `rotate_refresh` and one
conditional write per access token in `authenticate_token`. `CSL_SECRET_KEY` hygiene (HKDF
subkeys, key versioning, D17-10) is a separate follow-up, as is proof of possession for refresh
(DPoP-style, CNG/TPM key on the desktop), which needs its own ADR. SECURITY.md (Agent 11)
records the residual above.

**Present-day fixes that do not depend on the window** (being fixed now: T2.48 backend,
T2.49 desktop; they ship with `G = 0` and are required whatever happens to the window):
* **D17-04 (i), backend (T2.48):** in `rotate_refresh`, re-read the family after the row lock
  (`clamp_staff_family` returns `revoked_at`) and decide (d) on that value, not on the joined
  row of the locking `SELECT`, which can be the stale snapshot version.
* **D17-11, backend (T2.48):** token responses carry `Cache-Control: no-store`
  (`POST /v1/auth/refresh` 200 and 401, and `POST /v1/auth/device/token`).
* **D17-09, desktop (T2.49):** `set_tokens` must not keep the old refresh token when the
  credential store fails. Adopt the received pair in memory, log, and retry the store at the next
  refresh. Never go back to the old token while a newer pair is held.

**Implementation checklist, Agent 08:**
1. Migration `…_adr0017_refresh_retry_window.sql`:
   ```sql
   ALTER TABLE refresh_tokens
       ADD COLUMN successor_id        uuid    REFERENCES refresh_tokens (id) ON DELETE SET NULL,
       ADD COLUMN successor_armed     boolean NOT NULL DEFAULT false,
       ADD COLUMN successor_nonce     bytea   CHECK (successor_nonce IS NULL OR octet_length(successor_nonce) = 32),
       ADD COLUMN successor_key_epoch bigint  CHECK (successor_key_epoch IS NULL OR successor_key_epoch >= 0),
       ADD COLUMN used_ip_mac         bytea   CHECK (used_ip_mac IS NULL OR octet_length(used_ip_mac) = 32),
       ADD COLUMN replayed_at         bigint,
       ADD CONSTRAINT refresh_tokens_window_all_or_none CHECK (
           (successor_nonce IS NULL AND successor_key_epoch IS NULL AND used_ip_mac IS NULL)
        OR (successor_nonce IS NOT NULL AND successor_key_epoch IS NOT NULL AND used_ip_mac IS NOT NULL
            AND successor_armed));
   CREATE INDEX refresh_tokens_successor_idx ON refresh_tokens (successor_id);
   CREATE INDEX refresh_tokens_nonce_idx ON refresh_tokens (used_at) WHERE successor_nonce IS NOT NULL;
   ALTER TABLE access_tokens ADD COLUMN first_used_at bigint;
   ```
2. `crypto.rs` gains an `EpochKeyRing { current, previous }` on `AppState` (keys zeroized on
   drop, `Debug` redacted, rotated by a timer or lazily on access as in 3),
   `derive_successor(key, epoch, nonce, prev) -> (access, refresh)` with the RC-7 encoding, and
   `ip_mac(key, bucket)`. `issue_tokens` (random: device flow, unarmed rotations) is split from
   `issue_successor_tokens`. A `vouched_ip(ip, proxies, allow_local) -> bool` helper implements
   the arming rule of (c).
3. `rotate_refresh(state, token, client_ip)`:
   * Follow the lock order and fresh family read of Decision 6.
   * Add `RefreshOutcome::Replayed { pair, user_id, family_id }` and follow the decision table
     and reason order of Decision 4.
   * Arm only when G > 0, the address is vouched and `R0` is 43 base64url bytes; otherwise store
     no nonce, epoch or MAC and leave `successor_armed` false.
   * In the transaction that rotates `R1`, erase `successor_nonce`, `successor_key_epoch` and
     `used_ip_mac` on its predecessor (`WHERE successor_id = R1.id`, `SKIP LOCKED`). Do the same
     for every token of the family in `revoke_family`, `revoke_user_families` and the reuse
     branch.
   * PostgreSQL's `UPDATE` has no `SKIP LOCKED` clause; every erasure uses the
     `WHERE id IN (SELECT id … FOR UPDATE SKIP LOCKED)` form (RE-1).
   * In the (d) branch (family revoked or expired, or token expired: 401 without revocation),
     run the family-wide erasure (the same `SKIP LOCKED` statement as `revoke_family`) and
     commit instead of rolling back. Nothing else is written (RE-2).
   * `authenticate_token` selects `first_used_at`; when it is NULL it runs
     `UPDATE access_tokens SET first_used_at = $now WHERE token_hash = $1 AND first_used_at IS NULL`
     (one write per access token; the realtime upgrade goes through the same path).
   * Implementation notes (RE-4; Agent 11 checks them in the PR review):
     * a. The (f) read of the predecessor's `replayed_at` is a plain read with **no** lock
       (locking it would wait for a predecessor while holding `R0`). It is sound: a successful
       replay of the predecessor holds `R0 FOR SHARE` until it commits.
     * b. `authenticate_token`'s `first_used_at` write completes **before** the request is
       served, and an error fails the request closed. Never spawned or fire-and-forget.
     * c. A used row with `successor_id IS NULL` (used before the migration) evaluates (b) as
       vacuously true and is reuse with reason `not_armed`, never "successor unused".
     * d. `used_ip_mac` is compared with `subtle::ConstantTimeEq`. `vouched_ip` folds
       IPv4-mapped IPv6 to IPv4 before the address-class test (as `ip_bucket` does), so
       `::ffff:10.0.0.5` is not vouched, and treats Teredo `2001::/32` as not vouched.
     * e. The epoch ring redraws an epoch id equal to the previous key's.
     * f. `clamp_staff_family` on the refresh path uses `fetch_optional`: a family deleted under
       the refresh (cascade) is `Invalid` (401), not a 500.
4. Audit and counters as in Decision 7: `auth.refresh_grace` once per token with
   `{seconds_since_use}`; `auth.refresh_reuse` with `{reason}`; counters logged every
   maintenance tick. Never put tokens, nonces, hashes, MACs, keys or epoch ids in audit rows or
   logs.
5. Config: `CSL_REFRESH_GRACE_S` default 0, else 30..=120 and below `CSL_ACCESS_TTL_S`
   (startup error otherwise). `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP` default false, `warn!` when
   set. Document both in `.env.example` comments with the runbook gate.
6. `prune` (backstop, RE-1):
   ```sql
   UPDATE refresh_tokens
      SET successor_nonce = NULL, successor_key_epoch = NULL, used_ip_mac = NULL
    WHERE id IN (SELECT id FROM refresh_tokens
                  WHERE successor_nonce IS NOT NULL AND used_at < $1   -- now - G
                  FOR UPDATE SKIP LOCKED);
   ```
7. `Cache-Control: no-store` on token responses (present-day fix, T2.48).
8. API.md and README notes: request them from Agent 01.
9. Tests that must exist:
   * **Lost response:** a replay within G from the same vouched IP (or with
     `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP` in tests) gets 200, a byte-identical body, no revocation
     and no `Goodbye`. `A1` works and `R1` rotates normally afterwards.
   * **Concurrency:** two concurrent refreshes with one token, before any use of `A1`, both get
     200 with identical pairs.
   * **Race:** a rotation of `R1` concurrent with a replay of `R0` ends with either a replay
     before the rotation, or `successor_used`; never a pair whose `R1` is already used. Run the
     matrix rotate × replay × logout × revoke-all × prune (the nonce erasure of 6), in both
     orders, repeatedly, and assert no 40P01 among them (RE-3).
   * Revoke with each reason: `outside_window` (G = 30, clock advanced), `successor_used`
     (`R0`→`R1`→`R2`, then `R0`), `not_armed` (first use from 10.0.0.5 without the override;
     and a used row with `successor_id IS NULL`, RE-4c), `no_nonce` (nonce erased by hand
     inside the window), `key_unavailable` (clear the ring between rotation and replay),
     `ip_mismatch`, `consecutive_replay` (replay `R0`, rotate `R1`, then replay `R1` inside its
     window), `derivation_mismatch` (corrupt `successor_nonce`) and `access_used` (one
     `GET /v1/me` with `A1`, then replay `R0`). Each revokes the family, closes its sockets and
     writes a reuse audit row with that reason.
   * A replay into a revoked family gets 401 and does not revive it (including a revocation
     committed while the replay waited on the row lock).
   * Erasure: after rotating `R1`, and after a revocation, the nonce, epoch and MAC columns are
     NULL. A replay that holds `R0` (and `R1` share-locked) while a logout commits ends with
     401, and afterwards no token of the family has a nonce, epoch or MAC (RE-2).
     `auth.refresh_grace` is written once for repeated replays of one token.
   * G = 0 (the default) reproduces today's `refresh_rotates_and_detects_reuse`.
   * Config: 1..=29, 121 and a value ≥ `CSL_ACCESS_TTL_S` are startup errors.
   * Lifetimes, `last_refreshed_at` and the staff clamp are unchanged by a replay.
   * Derivation unit tests: deterministic; access and refresh labels differ; the epoch, the
     nonce and `R0` each change the output; the output is 43-character base64url; a non-43-byte
     `R0` is not armed; a dropped key cannot be looked up.
   * Refresh responses (200 and 401) carry `Cache-Control: no-store`.
   * No audit row or captured log line contains a token, nonce, MAC, key or hash.

**Agent 07 (desktop), required with or without the window:**
* Keep the single flight and persist-before-use (`set_tokens` stores the refresh token before the
  pair is used). Pin both with tests.
* Give `POST /v1/auth/refresh` its own timeout: connect 5 s, total 10 s, not the 60 s default.
* On a transport error, timeout, **408**, 5xx or 429, retry with the **same** refresh token at
  most twice (after about 1 s and 4 s). Stop 30 s after the first send (`REFRESH_RETRY_BUDGET`,
  at most the smallest allowed G). After that keep the token and show "offline", not
  "signed out".
* 401 means signed out (as today) and is never retried.
* If storing a received pair fails, keep using it in memory, log, and retry the store at the next
  refresh. Never go back to the old token while a newer pair is held (present-day fix D17-09,
  T2.49).
* Test: a mock API that rotates but drops the first response (and one that answers 408 after
  rotating). The retry must get the same pair and the session must survive.

**Agent 09 (admin):**
* The same retry budget (`AbortController`, 10 s per attempt, 30 s total), the same retry set
  including **408**, and 401 handling.
* Duplicated tabs: because of (g), the window does **not** cover a duplicated tab whose sibling
  has already used `A1` (the normal case), so only cross-tab coordination fixes it. Recommended:
  * Single-flight refreshes across tabs with Web Locks (`navigator.locks.request`), lock name
    = hex `SHA-256` of the current refresh token.
  * Share the rotated pair over a `BroadcastChannel` as `{ for: SHA-256(old refresh token),
    pair }`. Only a tab whose current refresh token hashes to `for` adopts it, so a tab signed
    in as another admin never does. Never send the old token itself.
  * A tab that acquires the lock and finds its token already superseded by a broadcast pair
    uses that pair instead of refreshing.
  * Without this, a duplicated tab behaves as today (the second refresh signs both out).

**Agent 13 (deploy runbook, RC-9):**
* State that the window is meaningful only when client-IP resolution is right. Under Caddy or
  Fly, legacy `CSL_TRUST_PROXY=1` is correct. With Cloudflare or any extra edge, set
  `CSL_TRUSTED_PROXIES` to the edge ranges plus `CSL_CLIENT_IP_HEADER`, and lock the origin to
  the edge.
* Gate: verify once per deployment that an audit row shows the operator's real public IP before
  setting `CSL_REFRESH_GRACE_S` (recommended 60) in production. Until verified, ship with
  `CSL_REFRESH_GRACE_S=0`. Re-verify after any change of proxy or edge.
* Deploys and restarts drop the key ring: expect a short `key_unavailable` blip in the counters.

**Agent 11:** update the SECURITY.md rows (status "planned") to the residual and threats above
(`access_used`, `not_armed`, `key_unavailable`, the misconfigured-proxy gap and the gate), and
re-verify them against the implementation.

## ADR-0018 — Running more than one API instance (F-08d) · Accepted by the lead 2026-12-07 (amended in T2.69, T2.72 and T2.74 after Agent 11 reviews T2.68, T2.70 and T2.73; amended in T2.87 from the phase-0 implementation T2.86; amended in T2.96 from phase 1, T2.89 and T2.93, and the review T2.94; amended in T2.99 from the review T2.97; amended in T2.103 from the phase-2a implementation T2.100; amended in T2.110 from the phase-2b implementation T2.104, the review T2.105 and the fixes T2.107/T2.108) · 2026-12-07

Review status: T2.68 Agent 11: approve with RC-1..RC-6 — applied in T2.69; T2.70 Agent 11: approve with RE-9..RE-12 — applied in T2.72; T2.73 Agent 11: approve with RE-18..RE-20 — applied in T2.74. T2.94 Agent 11 (implementation review of phases 0 and 1a): phase 0 accepted, 1a accepted with code fixes R94-01..R94-14; its ADR points are taken into the T2.96 amendment. T2.97 Agent 11 (implementation review of phase 1b and the R94 fixes): accepted with the blocker code fix R97-01; its ADR points R97-03..R97-07 are taken into the T2.99 amendment. T2.105 Agent 11 (implementation review of phase 2b): accepted with fixes; the blocker R105-01 (release build) and R105-02..R105-06 and R105-11 in part are fixed in T2.107, with the CI release gate in T2.108; its ADR points (R105-02, R105-07..R105-10, the positions on Agent 08's six T2.104 ambiguities) are taken into the T2.110 amendment.

Lead decision (2026-12-07): accepted. I checked the T2.74 text of RE-18, RE-19 and RE-20 against addendum B.6 of the review; it matches. The default stays `CSL_CLUSTER_MODE=single` and the deploy files keep exactly one instance until phase 3, whose gate is review §12 items 1-16 plus an Agent 11 implementation review of each phase. Open point carried into the phase-2 implementation review (not a condition): a flagged `hb` delayed more than about 55 s after the queue drains can let catch-up steps 2-3 miss an un-notified `hl`/`in` (T2.74 report); `rf` is unaffected. Agent 08 should either make the receiver use a `t_lost` no later than the sender's first un-notified commit, or Agent 11 accepts the backstops in that review.

Review note: Agent 11 reviewed the first version
(`docs/reviews/adr-0018-design-review-2026-12-07.md`, findings D18-01..D18-15, code read at
`53922be`) and approved it with required changes RC-1..RC-6 and recommended changes RE-1..RE-8.
This text includes RC-1..RC-6 in full and the recommendations RE-1..RE-5, RE-7 and RE-8. RE-6 is
adopted in part; declined part, in one line: an instance that cannot reach the database keeps
its sockets, because nothing reaches them meanwhile and closing every socket in a cluster-wide
database outage only causes a reconnect storm (Decision 2, "Listener outage"). The review's
section 12 is the checklist for the implementation reviews of phases 1 and 2.

Agent 11's confirmation review (same file, addendum A.0–A.8, ADR read at `4a03b7a`, findings
D18-16..D18-23) approved the amendment with required changes RE-9..RE-12. This text includes
them in full and adopts the recommendations RE-13..RE-17 without exception: RE-9 (a full
notification queue never aborts a fact), RE-10 (readiness and the RE-6 `Goodbye` react only to a
fault local to the instance), RE-11 (one statement form for fenced upserts), RE-12 (a handler's
database error is a loss), RE-13 (`CSLSINGL` checked without taking it), RE-14 (`hb` on the
leader session, `t_lost` in database time, `bigint` ms horizons), RE-15 (10 min horizon for
`in`), RE-16 (leader presence excludes squatters; missing and disabled jobs; F-77 reaper in
Decision 5) and RE-17 (`config_fp` never covers a secret). The review's A.8 adds items 8–11 to
the §12 checklist.

Agent 11's re-check (same file, addendum B.0–B.8, ADR read at `2c5f9bd`, findings
D18-24..D18-30) approved the T2.72 amendment with required changes RE-18..RE-20. This text
includes them in full and adopts the recommendations RE-21..RE-23: RE-18 (an `hb` flag `c`
announces facts committed without their notification), RE-19 (the `hb` is its own
non-durable transaction, and only the lease statement, a connection failure or the client
timeout decide leadership), RE-20 (a full queue does not stop startup), RE-21 (a pending loss
keeps its captured `t_lost`), RE-22 (the engine leader feeds gap-free from the outbox, per
server) and RE-23 (catch-up indexes). RE-24 (optional) is declined, in one line: the doubled
fact transactions last only for a full-queue incident, which the alerts and the runbook end
within minutes, and a second sender mode adds state to test for little gain at N ≤ 3. The
review's B.8 adds items 12–16 to the §12 checklist.

Amendment (2026-12-07, from T2.86; Agent 01, T2.87): the phase-0 implementation
(`services/api/src/cluster.rs`, migration `20261219100001_adr0018_cluster.sql`, Agent 08 report
T2.86 items 1–7) found three defects in this text and resolved four ambiguities. The defects
are fixed in place below, each marked "(T2.87)"; phases 1 and 2 are built against the fixed
text. No decision changes, no wire or contract change (ADR-0003).
1. **Every `pg_locks` query that is not filtered by `pid = pg_backend_pid()` also filters
   `database = (SELECT oid FROM pg_database WHERE datname = current_database())`.**
   Advisory locks are per database, but `pg_locks` lists those of every database of the
   server, so without the condition a `single` instance, a leader or a squatter on another
   database of the same server (a second deployment, a test database) is counted here. Fixed
   in Decision 1 (the `CSLSINGL` existence check), Decision 4 (key layout, squatter check)
   and Decision 7 (leader present). The Decision 4 ownership predicate is already safe: it
   filters `pid = pg_backend_pid()`, a backend of this database.
2. **A range predicate on an indexed timestamp never compares with an inline
   `clock_timestamp()`.** It is volatile, so the planner cannot use it as an index bound and
   scans the table (T2.86: `EXPLAIN` of catch-up step 2 written that way shows a sequential
   scan of `realtime_outbox`, not `realtime_outbox_created_idx`). The cutoff is a bound
   parameter computed from database time the instance has already read (`t_lost`; `S` is read
   with its own statement before step 1), or a stable expression of bound parameters
   (`$1::timestamptz - interval '60 seconds'`). Fixed in catch-up step 2. The same rule applies
   to the 10 min prune of `realtime_outbox` and `api_instances` (Decision 5); there `now()`
   (stable, the transaction start) is precise enough. A single-row check by primary key (the
   `in` handler's 10 min horizon) is unaffected.
3. **The guard proves its session every tick.** It runs `SELECT pg_backend_pid()` first on
   every tick and compares the result with the pid it read when the session opened, also when
   it already holds every lock it wants (otherwise it sends nothing and never notices a dropped
   connection). Any error, timeout or mismatch ends the session: close, reconnect with backoff,
   compete again; never a retry on the same session. A mismatch also catches a
   transaction-mode pooler that moved the session to another backend, which then holds none
   of the guard's locks. Fixed in Decision 1.

Clarifications (4–6 change no behaviour of the earlier text; 7 adds one phase-2 requirement):
4. **Usable session URL:** a `postgres://` or `postgresql://` URL that sqlx parses (sqlx
   itself accepts any scheme and would fail only at connect time). A set
   `CSL_DATABASE_SESSION_URL` must be usable in either mode, because the `single`-mode guard
   connects with it; `postgres` mode also requires the effective session URL (the main URL by
   default) to be usable. Both are startup errors whose messages never echo a URL. There is no
   pooler detection by host name or port: the phase-1 startup probe and the guard's pid check
   (3) are the checks for a transaction pooler.
5. **The guard connects with the session URL in both modes** (the earlier text named it only
   for the listener and the leader session). With the default it is the main URL, so existing
   deployments need no new setting. In `postgres` mode the `CSLSINGL` check moves onto the
   leader session in phase 1, as Decision 1 and the connection budget say; the phase-0 guard
   runs it on its own connection only because `postgres` mode cannot start before phase 2.
6. **`realtime_outbox` column types:** `id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY`,
   `created_at timestamptz NOT NULL DEFAULT clock_timestamp()`, `server_id uuid`,
   `secret_epoch integer`, `seqs bigint[]`, `touched uuid[]` (match ids whose live state
   changed, `IngestOutcome.touched`) and `ended jsonb` (a JSON array of `[match id, winner team
   key or null]`, `IngestOutcome.ended`); no foreign keys. `api_instances` and
   `maintenance_runs` carry no foreign keys either (`UNLOGGED` or pruned). Phase 1 found that
   `telemetry_events.match_id` is not provably equal to `IngestOutcome.event_matches`, so
   migration `20261220100001_adr0018_outbox_event_matches.sql` adds a nullable
   `event_matches uuid[]` parallel to `seqs` (T2.96, amendment item 9).
7. **Keepalive options and the guard.** The phase-0 guard does not set the Decision 4 TCP
   options (`tcp_keepalives_*`, `tcp_user_timeout`); they are specified for the leader
   session, which holds the `postgres`-mode roles from phase 2. So after a silent loss of the
   guard's host the server releases the guard's locks only after its own TCP defaults (hours).
   That is harmless in phase 0, where no `postgres` instance can wait for them. It is not
   harmless from phase 2: a `single` guard still holds `CSLLDENG` and `CSLLDMNT` (Decision 1),
   and a `postgres` instance started at the mode switch would wait for them. **With phase 2 the
   `single`-mode guard therefore sets the same four options and checks them with `SHOW`** (they
   are user-settable and cost nothing), so its locks are released about 25 s after a silent
   loss on a direct connection, as the leader session's are.

Lead decision on the T2.87 amendment (2026-12-07): accepted, including the phase-2 requirement in
item 7 (the `single`-mode guard sets and `SHOW`-checks the four TCP options from phase 2 on); a
wait of hours at the mode switch is not acceptable. The phase-0 prune (`maintenance.rs`) still
compares with an inline `clock_timestamp()` and moves to `now()` with an `EXPLAIN` test in phase 1.

Amendment (2026-12-07, from T2.89/T2.93/T2.94; Agent 01, T2.96): the phase-1 implementation
(`services/api/src/cluster/{bus,txn,runtime,handlers}.rs`, migration
`20261220100001_adr0018_outbox_event_matches.sql`; Agent 08 reports T2.89 "ADR
ambiguities/defects" 1–12 and T2.93 "Ambiguities and decisions") raised the points below, and
Agent 11's implementation review T2.94 (`docs/reviews/review-2026-12-07-adr0018-phase0-1a.md`,
§4 and R94-01..R94-14) gave a verdict on most of them. Where Agent 11 took a position, this text
adopts it and says so. Items 1–14 record how phase 1 is built and settle readings the earlier
text left open; they change no decision. Item 15 resolves the open point of the lead decision
above with a phase-2 task (task 19), and item 16 makes R94-07 a task line (task 11). In-place
edits are marked "(T2.96)". No public wire or contract change (item 17).

*Bus and commit helper*
1. **The startup probe is an `hb` with `n = 0`** and `i` = the own instance id, without `c`,
   sent over the main pool and matched by its random `m` (T2.89 item 1). The periodic `hb`
   counts from 1, so `n = 0` is never taken for an echo. Other instances ignore it (not their
   `i`, no `c`); a forged probe cannot match without `m`. Agent 11 agrees (T2.94 §4.1). Fixed
   in Decision 1.
2. **Commit helper API (T2.93).** The RE-9 helper has two entry points with one policy:
   `Bus::transact(pool, body)` (an `AsyncFnMut` body) and `Bus::transact_owned(pool, body)`,
   whose body receives an owned transaction handle `BusTx` and hands it back with its result.
   Producers inside axum handlers use `transact_owned`, because rustc cannot prove `Send` for
   the future of an `AsyncFnMut` body that captures references. In `single` mode both run the
   body once and send nothing. In `postgres` mode both re-run the body once from `BEGIN` on the
   same connection, without notifications, on a commit-time `54000`, and raise the RE-18 flag
   after the re-run commits. A body may run twice, so in-memory side effects (hub calls,
   counters, the refresh `Effect`) follow the helper's return (review §12 item 15). Fixed in
   Decision 2 ("A notification never decides …").
3. **An encoder error never aborts the fact (R94-06, built in T2.93).** `BusTx::send` and
   `Notifier::send` chunk `rf` themselves. Any other encode error is logged at `error` and
   counted, raises the RE-18 flag (the fact is un-notified, as after a `54000` re-run) and
   returns `Ok`. Fixed in Decision 2.
4. **Read-only early returns commit (T2.93).** `rotate_refresh` runs in `transact_owned`, so
   its early returns for an invalid or replayed token end with the `COMMIT` of a transaction
   that wrote nothing, where they rolled back before. Accepted, also in `single` mode: nothing
   was written, the row locks end with the transaction either way, and the response is
   unchanged, so the observable behaviour is today's (Constraints).
5. **The decoder treats any integer `c ≥ 1` as set (R94-09)**, and `c` absent or `0` as not
   set. Required in phase 1, before `postgres` mode can start, because item 15 sends `c > 1`
   from phase 2. Fixed in the `hb` row of Decision 2.

*Listener, heartbeat and catch-up*
6. **Echo registration and the first `hb` (T2.89 item 2).** A send is registered as awaiting
   its echo before its `COMMIT`, because the echo can arrive before the commit call returns; a
   failed send removes its entry. The first `hb` of a leader session waits, at most the connect
   timeout, until the listener has run `LISTEN`; otherwise its echo can be lost and, with a long
   interval, no later `hb` follows. Registrations made while the listener reconnects are
   cleared when `LISTEN` is re-established (R94-10), so they cannot make the watchdog drop the
   fresh listener. Agent 11 agrees (§4.2). Fixed in Decision 2 (Heartbeat).
7. **Losses around a reconnect (T2.89 items 3 and 6; R94-04).** After `LISTEN` is
   re-established the listener reports a second loss, so catch-up covers the gap up to the new
   `LISTEN`. Catch-up is never gated on the listener; it also runs while the listener is down.
   Every failed reconnect attempt is a loss too (R94-04), so catch-up polls every 5 s while
   only the listener is down, as it does while the leader session is down (every interval
   without a session counts as a failed `hb` send). Agent 11 agrees (§4.3, §4.6). Fixed in
   Decision 2 ("Every listener error is a loss").
8. **A handler error captures `t_lost` as of the message's receipt (R94-01).** For a handler
   error, RE-21's "when it is detected" means when the listener received the message: the
   dispatcher reads `t_lost` when it queues the message, and the failure captures the earlier of
   that value and the current `t_lost`. Otherwise a message that waited in the FIFO queue longer
   than the 60 s margin falls outside the window once its handler fails (demonstrated in
   T2.94). Fixed in Decision 2 ("Other losses").
9. **`realtime_outbox.event_matches` (T2.89 item 7, T2.93).** `telemetry_events.match_id`
   (pre-insert lookup plus fix-up) is not provably equal to `IngestOutcome.event_matches`: a
   `MatchStarted` upsert can resolve to another id (T2.94 §4.7). So the expand-only migration
   `20261220100001_adr0018_outbox_event_matches.sql` adds `event_matches uuid[]`, nullable and
   parallel to `seqs` (an element is NULL for an event without a match; a NULL column means no
   per-event match). Handlers take each event's match id from this column and never read
   `telemetry_events.match_id`; from phase 2 the engine leader's feed does the same (task 14).
   Fixed in Decision 2 (outbox) and T2.87 item 6.
10. **A minimal `api_instances` row in phase 1 (T2.89 item 4).** Readiness condition 2 reads
    other instances' `echo_at`, so phase 1 already upserts `id`, `started_at`, `last_seen_at`,
    `version`, `leader_pid` and `echo_at` every 15 s, and `Cluster::shutdown` deletes the row.
    Phase 2 (task 16) extends this upsert and adds no second writer. Agent 11 agrees (§4.4).
    Fixed in Decision 2 (Readiness) and task 16.
11. **Readiness details (T2.89 items 11 and 12; R94-02, R94-03, R94-14).**
    * The 503 is decided on each `/health/ready` request, not by a timer; Agent 11 agrees for
      Fly. The "cluster bus degraded" log comes from the watchdog, so it does not depend on who
      polls (R94-14). With N > 1 behind Caddy, `health_uri` must be `/health/ready` (Agent 13,
      phase-3 deploy docs).
    * The hysteresis never overrides condition 2 (R94-02): while latched, the instance
      re-evaluates condition 2 and answers 200 as soon as no other instance's bus works.
    * The latch is released when an echo has arrived and a catch-up that started after the
      latest listener reconnect has finished, whatever losses are pending by then (R94-03): a
      flood or a peer's repeated `c` can keep a loss pending indefinitely.
    * The 503 body is `{"code":"unavailable","message":"cluster bus unavailable"}` with
      `Retry-After: 5`, the shape of the database case. Agent 11 agrees (§4.12). API.md's
      `/health/ready` row says so (additive, `postgres` mode only).
    Fixed in Decision 2 (Readiness).
12. **Settings read-back and the listener's pool (T2.89 items 5 and 10).** The leader session
    reads its four TCP options back from `pg_settings`, which is the same session state as
    `SHOW` and meets Decision 4. The listener cannot read back (`PgListener` has no query API);
    it uses the same startup options on the same URL, so the leader session's check stands in
    for it, with a code comment saying so. The listener runs on a private one-connection pool
    (`max_lifetime` and `idle_timeout` off, dropped on every loss); that is the listener
    connection of the budget, not an extra one. Agent 11 agrees (§4.5, §4.10).
13. **Listener outage (T2.93).** The RE-6 rule is checked by a 1 s poll, so the
    `Goodbye{server_shutdown}` goes out 30–31 s after the listener failed. It is sent once per
    outage (a new outage begins only after the listener has listened again). The instance keeps
    serving and the hub is not marked closing, unlike a graceful shutdown; readiness steers new
    clients away. Fixed in Decision 2 (Listener outage).
14. **Phase-1 producers, `cq`, and the test hooks.**
    * Phase 1 sends `rf`, `cq`, `in` and `hb`. The `hl` producer is the engine leader's fenced
      highlight insert (tasks 13–14), so until phase 2 `run_highlights` and the direct
      `HighlightDetected` delivery are unchanged, and in `postgres` mode every instance would
      still feed its own engine. That is harmless only because `serve` refuses `postgres` until
      phase 2, and phase 2 lifts the refusal only together with tasks 13–14. The `hl` handler
      and catch-up step 3 exist from phase 1. Fixed in Migration and rollout.
    * **`cq` has no local delivery and no catch-up in `postgres` mode (T2.93).** As for every
      kind but `rf`, the origin delivers `cq` through its own listener. A quarantine notice is
      therefore lost when the quarantine commits through a `54000` re-run, or when the owner's
      instance loses the notification (listener gap, overflow, handler error). Consequence: the
      desktop does not mark the clip failed or tell the player at that moment. The server state
      is unaffected and authoritative: the object is already deleted, and the clip carries
      `quarantined_at`, reads as not uploaded, and an upload attempt gets 409 `reason:
      quarantined`, which the desktop treats as a permanent failure. That is today's outcome
      for an owner who is offline at quarantine time, and no security property depends on the
      notice. **Accepted; no catch-up path is added.** If F-41 ever needs reliable delivery,
      the path would be a catch-up step over `clips.quarantined_at` like step 3 (partial
      index, 10 min horizon). Fixed in Decision 2 (end of catch-up).
    * The test hooks gated by `cfg(debug_assertions)` (T2.89 item 9) are adequate, because the
      release image is built without debug assertions (R94-13). A `cluster-test-hooks` feature,
      guarded like `dev-memory-store`, is optional before phase 3. **(T2.110)** Adequate only
      with a release compile gate: R105-01 was a hook field whose initialiser lacked the
      attribute, so only the release build failed. Since T2.107 every integration test target
      that drives a debug-only hook is `#![cfg(debug_assertions)]`, and since T2.108 CI checks
      the release profile; see the T2.110 amendment, item 12.

*Phase-2 decisions*

15. **A flagged `hb` delayed more than about 55 s (open point of the lead decision above;
    T2.89 item 8): resolved, as phase-2 task 19, with one change to Agent 11's proposal (T2.94
    §4 item 8).**
    * *Problem.* A receiver that decodes `c` captures its current `t_lost`, and steps 2 and 3
      look back 60 s from it. If the sender's flagged `hb` goes out more than about 55 s after
      its first un-notified commit, that fact is older than the window. `rf` is still found
      (step 1 has no window; revalidation), `hl` and `in` are not. Realistic triggers: a
      full-queue incident ends while the sender's leader session is down or reconnecting (its
      session endpoint unreachable while its main pool commits), or the sender is paused.
    * *Proposal evaluated:* `c` carries the whole seconds since the first un-announced re-run,
      and receivers widen their window by that much. It is sound: the window then follows the
      fact's measured age instead of the `hb`'s timeliness. It needs no new field and no
      timestamp in the payload, and it is additive to the internal bus payload: a receiver that
      treats `c ≥ 1` only as a flag (item 5) stays correct and merely does not widen. Agent
      08's alternative ("a `t_lost` no later than the sender's first un-notified commit") is
      the same rule, stated at the receiver.
    * *Change:* the age is measured in **database time**, not on the sender's monotonic clock.
      A VM pause is one way a flagged `hb` gets late, and `CLOCK_MONOTONIC` may not advance
      across a pause (Decision 4), so a monotonic age would fall short by exactly the delay it
      must cover.
    * *Sender.* When the RE-18 flag goes from clear to set, the instance records as its anchor
      the database time of its last successful lease statement (Decision 4), which is no later
      than the re-run's commit up to the commit latency; with no successful lease statement
      yet, the anchor is unknown. While the flag stays set the anchor is kept, also when a
      flagged send announces only part of the re-runs (conservative). Each flagged `hb` carries
      `c = min(600, max(1, ⌈T_L − anchor⌉))` seconds, where `T_L` is the database time of the
      lease statement just before this `hb`, and `c = 600` when the anchor is unknown. 600 s is
      the outbox lifetime: steps 2 and 3 find nothing older.
    * *Receiver.* On decoding an `hb` with `c ≥ 1` (any sender, its own included), the
      instance clamps `c` to 600 and reports a loss whose captured value is `t_lost − c`
      seconds, instead of `t_lost`. Merged losses keep the earliest (RE-21), so the next run's
      window starts at `t_lost − c − 60 s`. Still no database call in the receive loop: its
      current `t_lost` is database time no later than the receipt.
    * *Why this covers the fact:* the receiver's `t_lost − c` ≤ receipt − c ≤ anchor + (receipt
      − `T_L`), and receipt − `T_L` is the `hb` transaction plus delivery (bounded by the 3 s
      client timeout plus delivery), well inside the 60 s margin; the anchor is at most the
      commit latency after the fact's `created_at`.
    * *Cost and spoofing.* Step 2 reads ids through the index and loads only unprocessed rows,
      and step 3 keeps its `$now_ms − 300000` bound. A spoofed `hb` with `c = 600` therefore
      costs one instance one index range over at most 10 min of outbox ids per 5 s, plus
      re-sends of the last 5 min of highlights to their owners, which the desktop drops
      (R94-11's optional delivered-here set removes even those). Security considerations
      updated.
    * *Compatibility.* `c` stays an optional integer of `v: 1`; its meaning widens from a flag
      to a flag with an age. No deployment runs `postgres` mode before phase 2, and item 5
      lands in phase 1, so no build that accepts only `c == 1` ever meets a sender of `c > 1`.
    With this the open point is resolved for `hl` and `in`; Agent 11 checks task 19 in the
    phase-2 implementation review instead of accepting the backstops.
16. **Connection budget and the guard in `postgres` mode (R94-07).** The budget stays
    N × (`CSL_DB_MAX_CONNECTIONS` + 2) in `postgres` mode: the listener (its private
    one-connection pool) and the leader session; the startup and background probes use the main
    pool. Phase 2 starts the phase-0 guard in `single` mode only, and runs the `CSLSINGL`
    existence check (`cluster::single_instance_live`) on the leader session at startup and every
    60 s (T2.87 item 5). The T2.89 report's "+2 plus the guard" is superseded; Agent 13 uses
    this figure. Fixed in the Performance budget and task 11.
17. **Bus payloads are not covered by `PROTOCOL_VERSION` or ADR-0003.** They are internal to
    `services/api` (both ends are the same binary, Decision 2), never reach the desktop, the
    plugin, the recorder or the admin app, and do not live in `csl-contracts`. Their
    compatibility across versions is governed by `v` and Decision 8 (an unknown `v` or `k` is
    ignored and counted; the backstops cover a newer sender), and a changed field meaning
    within `v: 1` must stay readable by the previous build, as item 15's `c` does. The public
    changes are the `/health/ready` 503 body in `postgres` mode (item 11, additive) and, from
    phase 2, the optional `cluster` health object (Decision 7).

Lead decision on the T2.96 amendment (2026-12-07): accepted. (a) Item 15 / task 19 with the
database-time anchor: a VM pause is one of the delays the flag must cover, and the monotonic clock
may not advance across it. This replaces the earlier option of accepting the backstops for that
case; Agent 11 checks task 19 in the phase-2 review. (b) Item 14: `cq` in `postgres` mode keeps no
local delivery and no catch-up; the server state stays authoritative and the desktop learns of the
quarantine from the 409 on its next upload, as an offline owner does today. (c) Item 4: the empty
`COMMIT` on refresh early returns. The R94-14 log move rides with the phase-1 review fixes if cheap,
otherwise with phase 2.

Amendment (2026-12-07, from T2.97; Agent 01, T2.99): Agent 11's implementation review of phase
1b and the R94 fixes (`docs/reviews/review-2026-12-07-adr0018-phase1b.md`, R97-01..R97-07, code
read at `a02e5f9`) asked for ADR decisions on R97-03, R97-04, R97-05 and R97-07. Items 1–4
decide readiness and the listener outage (new task 20), item 5 the repeated highlight pushes of
catch-up (new task 21), and item 6 the `single`-mode differences. Item 7 records that R97-01,
R97-02 and R97-06 are code fixes against the existing text, and states two helper rules
explicitly. In-place edits are marked "(T2.99)". No public wire or contract change, and the bus
payloads are unchanged.

*Readiness and the listener outage (R97-03, R97-04)*
1. **R97-03: an instance whose session endpoint is down answers 503 while another instance's
   bus works.**
   * *Problem.* An instance that cannot reach `CSL_DATABASE_SESSION_URL` while its main URL
     works (a broken route to a direct endpoint) has its listener and its leader session down.
     The outage rule sends `Goodbye{server_shutdown}` after 30 s, but readiness condition 1
     needs a successful `hb` send, so the instance stays at 200. The load balancer routes about
     1/N of the reconnecting clients back to it. No second `Goodbye` follows, and those clients
     get delivery only from catch-up (every 5 s) and revalidation for the rest of the outage.
   * *Options.* (a) Accept and call the `Goodbye` best-effort: rejected, because it leaves
     those clients degraded with no time bound. (b) Send the `Goodbye` only while readiness is
     503, and leave readiness unchanged: rejected on its own, because readiness never turns 503
     in this case. The `Goodbye` would never go out, and every client of the instance would stay
     degraded. (c) Answer 503 in this case, under condition 2, and send the `Goodbye` only while
     readiness answers 503: **chosen** (items 1–3).
   * *Rule.* Condition 1 holds when (a) this instance's own `hb` send succeeded and no echo came
     within 15 s (as before), **or** (b) its listener has not been listening for more than 15 s
     without interruption. (b) does not depend on an `hb` send, so a failed send alone is still
     never a readiness event (RE-10): a full queue and a flood leave the listener listening.
     Condition 2 must still hold (item 2), so no fault can leave the cluster without a ready
     instance. A leader session that is down while the listener listens satisfies neither (a)
     nor (b): the listener still delivers, so the instance stays at 200, as before.
2. **Condition 2 compares with this instance's own echo.** This was found while checking item 1
   against the R94-02 lesson (never 503 without a healthy peer).
   * *Problem.* With (b), a cluster-wide session-endpoint outage (the first cluster-wide fault
     that Readiness names) makes condition 1 true on every instance 15 s after the fault. But
     every peer's `echo_at` stays less than 30 s old until up to 30 s after the fault. So every
     instance would answer 503 for up to 15 s: the R94-02 failure mode, this time through
     condition 2 itself and not through the latch. Condition 1(a) already has the same
     transient when every listener goes half-open at once while the leader sessions still send.
     The phase-1 test `no_goodbye_when_every_instances_listener_is_down` avoids it only by
     shortening the peer window to 1.5 s.
   * *Rule.* Condition 2 holds when another live instance's `echo_at` is less than 30 s older
     than `clock_timestamp()` **and at least 10 s later than this instance's own `echo_at`**.
     The own value is the in-memory one, in database time. If the instance has no echo yet, any
     fresh peer counts. "Its bus works, so the fault is local" now means "its bus worked after
     ours stopped".
   * *Why at least one instance stays ready.* Take the instance X whose in-memory `echo_at` is
     the latest. A stored `echo_at` is never later than its instance's in-memory value, because
     the upsert writes the value the instance holds. So no peer's stored value is later than
     X's, let alone 10 s later. Condition 2 is false on X, and X answers 200 whatever has
     failed, as long as X serves. The 10 s lead (two `hb` intervals) also keeps the other
     instances at 200 when one fault reaches every instance at the same time, because their
     last echoes then lie within one `hb` interval (5 s) of each other.
   * *Cost.* A peer's stored `echo_at` advances only with its 15 s upsert. A local fault
     therefore turns readiness 503 between 15 s and about 30 s after its detection, not at
     15 s. Catch-up covers the gap meanwhile. A crashed peer's row still counts for up to 30 s
     (unchanged), which matters only together with a second, simultaneous fault.
   * The latch (R94-02) and the outage rule use the same condition 2. The 10 s lead is a field
     of the runtime configuration, so tests scale it as they scale the other windows.
3. **The outage `Goodbye` follows readiness and the echo (R97-03, R97-04).**
   * *Rule.* `Goodbye{server_shutdown}` is sent once per outage, when `/health/ready` has
     answered 503 (conditions 1 and 2, the latch included) at every evaluation of the 1 s poll
     for at least 15 s, and the main pool answers. An outage begins when condition 1 first
     holds. It **ends only when the echo of an own `hb` arrives**: a listener that reconnects
     (`LISTEN`) without an echo does not end it (R97-04). The clock of condition 1(a) starts at
     the first successful send still awaiting its echo. Only an echo resets it, also across
     listener reconnects (as built: R94-10 clears the registrations, not this clock).
   * *Timing.* The `Goodbye` goes out at least 30 s after the failure (15 s until condition 1
     holds, then 15 s of 503), and only while the instance is out of routing. It can take up to
     about 45 s when condition 2 waits for the peer's next upsert (item 2). This replaces
     "30–31 s after the listener failed" (T2.96 item 13). For a half-open listener, condition
     1(a) starts at the first successful send after the silent loss, at most one `hb` interval
     after it, and not when the watchdog drops the listener. So the `Goodbye` no longer waits
     the extra 12.5 s that R97-04 measured.
   * *Why 15 s of 503.* The load balancer must stop routing to the instance before its clients
     reconnect. With N > 1 the load balancer's `/health/ready` check interval is therefore at
     most 10 s (Agent 13, phase-3 deploy docs).
   * In a cluster-wide fault, the instance with the latest echo keeps answering 200 and never
     sends the `Goodbye` (item 2). If the fault reaches every instance at the same time, no
     instance sends it.
4. **Task 20 (a phase-1 follow-up, due with phase 2 and before phase 3 at the latest)**
   implements items 1–3 and lists its tests. Agent 11 checks tasks 20 and 21 in the phase-2
   implementation review.

*Catch-up repeats (R97-05, R94-11)*

5. **A delivered-here set for highlights (task 21).**
   * *Problem.* Since R94-04, catch-up runs every 5 s for the whole of a listener-only outage,
     and step 3 re-sends every `detected` or `delivered` highlight of its window to the owner's
     local sockets on every run. That is about 13 pushes per highlight during the 65 s it stays
     in the window, each with a no-op `UPDATE`. A spoofed `hb` with `c = 600` (T2.96 item 15)
     makes one run re-send the last 5 min of highlights the same way. The desktop drops the
     repeats, so nothing is wrong. The repeats are cheap to remove, so they are **not
     accepted**.
   * *Rule.* Each instance keeps a delivered-here set of pairs (highlight id, local connection
     id). A pair is added when the `hl` handler or step 3 hands `HighlightDetected` to that
     connection, and only if the hub accepted the message. Both send a highlight only to the
     owner's local connections that have no pair for it, and run the `status = 'delivered'`
     update only when they sent. An entry is dropped after 6 min, or when its connection
     closes. Both paths ignore rows older than 5 min, so an expired entry never causes a
     re-send. Like step 2's processed set, the set lives in memory. A restart loses it, and the
     resulting re-send is harmless.
   * The set is keyed by connection and not by user. A socket that connects after the delivery
     (a reconnect after a `Goodbye`, or a client that moved from another instance) still gets
     the highlight from the next run, as step 3 intends. `delivered` rows stay in step 3 for
     that reason.
   * Size: at most one entry per highlight of the last 6 min and local socket of its owner
     (at most 8 sockets per user).

*`single` mode (R97-07)*

6. **Benign `single`-mode differences: accepted, and one log fix.** The Constraints sentence
   "behave exactly as today" means observable behaviour: HTTP responses, committed rows,
   realtime messages and their order, and what the logs say. It does not mean the statements on
   the PostgreSQL wire. Accepted as they are:
   * `BEGIN`, `COMMIT` and `ROLLBACK` go over the extended protocol (`sqlx::query`), where
     `pool.begin()` sent simple queries. The semantics are the same, and each pool connection
     caches three more statements. If the R97-01 fix opens the transaction through sqlx's
     transaction manager, this difference disappears.
   * The verifier's no-op path (`quarantine_tx` returns `None` when nothing changed) now
     `COMMIT`s a transaction that only locked the collection rows, where it rolled back before.
     This is the same as T2.96 item 4 for refresh: nothing is written, and the locks end at the
     `COMMIT` instead of the deferred `ROLLBACK`. Item 4 now covers the verifier too.
   * `rotate_refresh`'s invalid paths bump their counter after the `COMMIT`. If that `COMMIT`
     fails (connection lost), the client gets 500 instead of 401, and its retry then gets the
     401. This is negligible.
   * Log fix (Agent 08, with the R97-01 fix): in `postgres` mode, `quarantine_from` logs
     `delivery = "bus"` instead of `notified_sockets = 0`, because the listener delivers there.
     `single` mode keeps `notified_sockets = n`.

*Code fixes against the existing text (R97-01, R97-02, R97-06)*

7. **These need no ADR decision. Decision 2 now states the helper rules explicitly.**
   * R97-01 (blocker, `single` mode included): the commit helper is cancel-safe. If its future
     is dropped while its transaction is open (the request timeout, a client disconnect), the
     connection is closed and never returned to the pool, so the server rolls the transaction
     back. A `COMMIT` whose outcome is unknown (I/O error, cancellation) also closes the
     connection. The Constraints already required this, and the T2.93 helper broke it. As the
     review says, the fix is due before the next release of `services/api`, independent of
     phase 2.
   * R97-02: the R94-12 policy is the policy of both entry points. A body is re-run on a
     commit-time `54000` only if its failed attempt sent a notification.
   * R97-06: an encode error raises the RE-18 flag only after the fact has committed, like the
     `54000` re-run. A flagged `hb` then never announces a fact that is not yet visible, and a
     rolled-back body leaves no flag.

Lead decision on the T2.99 amendment (2026-12-07): accepted, all four points. (1) R97-03
option (c): readiness also turns 503 after 15 s without listening, and the `Goodbye` goes out only
after 15 s of 503 while the main pool answers. (2) The tightened condition 2 (a peer counts only if
its `echo_at` is fresh and at least 10 s later than this instance's own): it makes "no instance
ready" impossible, including today's transient, at the cost of a local fault reaching 503 within
30 s instead of 15 s; that trade is right. (3) Task 21, the delivered-here set, is built (not the
repeats). (4) The three R97-07 differences are accepted, and "exactly as today" means observable
behaviour. Gates: R97-01 (with the R97-07 log fix) before the next `services/api` release; R97-02
and R97-06 before phase 2 lifts the `serve` refusal; task 20 with phase 2; task 21 before phase 3.

Amendment (2026-12-07, from T2.100; Agent 01, T2.103): the phase-2a implementation
(`services/api/src/cluster/{leader,runtime}.rs`, `tests/adr0018_phase2a.rs`; Agent 08 report
T2.100, "ADR ambiguities" 1–11) raised four points that need a ruling (items 1–4) and seven
readings to record (items 5–11). Items 1 and 4 change `postgres`-mode behaviour, item 2
simplifies the latch, and item 3 states the commit rules of the highlight transaction on the
leader session. In-place edits are marked "(T2.103)". No public wire or contract change, the bus
payloads are unchanged (an `hb` is an `hb` whichever connection sends it), and `single` mode is
untouched: it has no listener, no leader session and no bus.

*Rulings*

1. **The pool `hb` is adopted.**
   * *Problem.* The echo watchdog tests the listener only through a send awaiting its echo, and
     only the leader session sends `hb`. While the leader session is down, nothing tests the
     listener. A silent break of the route to the session endpoint takes both down: the leader
     session notices within one interval plus the 3 s timeout (its lease statement fails), but
     the listener never writes, and sqlx has no client-side keepalive, so it still reads as
     listening. Then neither 1(a) (no successful send) nor 1(b) (listening) holds, and the
     instance stays at 200 without a `Goodbye` for the whole outage. This is R97-03 with a
     half-open listener instead of a closed one; the task 20 relay test is this case.
   * *Rule.* While the leader session has been down for at least two `hb` intervals (10 s) and
     the listener is listening, the instance sends its `hb` over the main pool instead, at most
     once per interval. It has the same form (own `i`, the next `n` of the same counter, never
     `c`), runs in a transaction of the RE-19 form (`synchronous_commit = off`,
     `lock_timeout = '1s'`) on a pool connection, under the 3 s client timeout. Its send time is
     the database time read on the pool just before it (it stands in for the lease statement).
     It is registered before its `COMMIT` like any `hb`, and its echo is an echo: it resets the
     1(a) clock and advances `echo_at`. A successful send starts the 1(a) clock, and no echo
     within 10 s is a loss that drops the listener. A failed or timed-out pool `hb` removes its
     registration and is nothing else: not a loss of the listener and not a readiness event (a
     failing main pool is a database fault, which condition 2 and the outage rule handle).
   * *Why the 10 s gate.* A normal leader-session reconnect (demotion, backoff from 1 s) ends
     before it, so the pool `hb` runs only during a real leader-session outage and never doubles
     the heartbeat.
   * *Why never `c`.* The age in `c` is anchored on lease statements (task 19), which a down
     leader session does not run. A flag raised meanwhile waits for the leader session, and
     task 19's age covers that delay as it covers a paused sender. So the pool `hb` never clears
     the RE-18 flag.
   * *RE-14 still holds.* The heartbeat is on the leader session so that main-pool saturation
     never looks like a listener loss. A saturated pool makes the pool `hb` time out, which is
     not a loss, and a send that commits within 3 s still leaves 7 s of the 10 s echo window.
   * *Cost.* Per instance, and only while its leader session has been down for 10 s and its
     listener listens: one `SELECT clock_timestamp()` and one non-durable `NOTIFY` transaction
     on a pool connection every 5 s, which the N listeners decode inline and drop. It replaces
     the `hb` that the leader session does not send, so the budget's N/5 heartbeats per second
     is unchanged; otherwise it costs nothing. **It never runs in `single` mode**, which has no
     listener and no bus, and it never touches the leader session or the roles.
   * *Timing.* When the leader session goes down with the listener (the silent route break),
     condition 1(a) starts at the first pool `hb`: up to about 8 s to detect the leader
     session's loss, the 10 s gate, and one watchdog period. Readiness then answers 503 about
     35 s after the break, and the `Goodbye` goes out about 50 s after it, instead of the
     30–45 s of T2.99 item 3 for a lost listener next to a working leader session. An endpoint
     that closes or resets the connections still takes the faster 1(b) path.
   * Built in T2.100 except the transaction form: the pool `hb` is still a default (durable)
     transaction. Agent 08 moves it to the RE-19 form in phase 2b. Until then a WAL or standby
     stall only times the send out, which is harmless. Fixed in Decision 2 (Heartbeat,
     Readiness, Listener outage), the Performance budget and task 20.
2. **The latch releases on the own echo, and the catch-up gate is dropped (confirmed).**
   * Agent 08's reading is right. When the echo of an own `hb` arrives, the in-memory `echo_at`
     becomes that send's database time, at most a few seconds old. No peer's stored `echo_at`
     can be 10 s later than that until 10 s have passed, so condition 2 turns false at the next
     evaluation and the latch releases; it never overrides condition 2 (R94-02). The gate "the
     post-reconnect catch-up has finished" (R94-03; T2.96 item 11) could only matter while
     condition 2 still held after an own echo, that is, more than 10 s after it with the own
     echoes stopped again. Then either condition 1 holds again, and the 503 is right without
     the latch, or it does not, and the instance should answer 200.
   * *Rule.* After a 503 the instance returns to 200 when condition 2 is false, or when the echo
     of an own `hb` (leader session or pool) has arrived since the 503 and condition 1 does not
     hold. Catch-up is not a readiness input: it still runs after every reconnect and is never
     gated, and a client routed to the instance meanwhile gets the gap's highlights from it, as
     any reconnecting client does.
   * What the latch still does: between a `LISTEN` that clears 1(b) and the first echo, the
     instance stays at 503, so a listener that reconnects but does not deliver (R97-04) does
     not flip readiness to 200.
   * Agent 08 removes the catch-up term of the latch release in phase 2b. It changes behaviour
     only in the case above, where 200 is right. The phase-1a half-open test's expectation
     (200 after the first echo) is correct. Fixed in Decision 2 (Readiness) and tasks 6 and 20.
3. **The fenced highlight transaction runs on the leader session, with the helper's rules.**
   `BusTx` and `Bus::transact*` work on pool connections, so the leader-session loop runs the
   highlight transaction itself, serialized with the lease statement, the `hb` and the election
   (no `hb` is sent while a highlight transaction is open). The commit-helper policy of Decision
   2 applies there as follows:
   * *Form.* The lease check, then `BEGIN`, the fenced `INSERT … SELECT … WHERE <predicate> ON
     CONFLICT (id) DO NOTHING`, `hl` only if it inserted a row, and `COMMIT`; the attempt runs
     under the 3 s client timeout.
   * *0 rows: replay or ownership loss.* An insert of 0 rows is either a replay (the id exists:
     ids are deterministic and a restore re-detects) or a session that does not hold
     `CSLLDENG`. The loop tells them apart with the ownership predicate on its own (`SELECT
     <predicate>`) in the same transaction. Its answer equals the predicate's value at the
     insert, because only the session itself can release a session lock
     (`pg_advisory_unlock*` or its end), the loop runs neither in between, and a terminated
     backend fails the query. True: a replay, so `COMMIT` without `hl`, keep the role. False:
     an ownership loss, so demote and close, as for a 0-row snapshot or stats write. The second
     query runs only on the rare 0-row path; `ON CONFLICT DO NOTHING` cannot tell the cases
     apart by itself.
   * *`54000` (RE-9, R94-12, R97-02).* The transaction is re-run once from `BEGIN` without `hl`
     only when the `54000` came from the `COMMIT` of an attempt that sent `hl`. A failed
     `COMMIT` ends the transaction (rolled back), so the session stays usable and the role is
     kept. A `54000` from the insert is a row error (item 4). A failure of the re-run follows
     item 4.
   * *Flag after commit (R97-06).* The RE-18 flag is raised only after the re-run has
     committed, and, for an encode error of `hl`, only after the attempt has committed.
   * *Cancel safety (R97-01): required.* Whenever a transaction on the leader session may be
     left open, the instance demotes and closes the session, and never reuses it. That covers
     the client timeout during the attempt (or during the `ROLLBACK` of item 4); any error
     other than the commit-time `54000` above and the row errors of item 4; a `COMMIT` whose
     outcome is unknown (I/O error, timeout); and the loop's future being dropped (shutdown,
     panic, supervision), where dropping the `PgConnection` closes it. A caller that stops
     waiting (its reply channel dropped) does not cancel the transaction: the loop owns the
     connection and finishes the attempt or closes the session.
   * *An unknown outcome is safe.* If the `COMMIT` did commit, its `hl` went out with it. If
     not, the next leader's restore re-detects the highlight with the same id and inserts it.
     Either way the row exists once.
   * As built in T2.100, with one code fix for phase 2b: today any `54000` of an attempt with
     notifications on is re-run, also one from the insert or after a 0-row insert that sent no
     `hl`. Tests (task 13): a client timeout injected inside the transaction leaves no backend
     `idle in transaction` and the role moves; a 0-row replay keeps the role; a `54000`
     raised by the insert is not re-run. Fixed in Decision 2 (helper bullets), Decision 4
     (Fencing) and task 13.
4. **"Any error demotes" is narrowed: a row error is skipped, not a demotion.**
   * *Problem.* Strict demotion turns a deterministic error of one row into demote flapping.
     The instance demotes and drops its engines without flushing. A leader, often the same
     one, restores from the last snapshot, replays the telemetry, finalizes the same highlight
     with the same id and fails again. Each cycle costs a restore, and meanwhile no server gets
     highlights. Realistic causes: the owner's account was deleted between detection and insert
     (`23503` on `user_id`), a value that `jsonb` or `text` rejects (`22P05`, `22021`), an index
     row over the size limit (`54000`). Today's `single` mode logs such a failure and goes on
     (`highlights::publish_all`), so demotion would be a regression.
   * *What demotes* (demote first, then close the session): any error or client timeout of the
     lease statement, `BEGIN`, `COMMIT` (except the commit-time `54000` of item 3), the
     ownership query and `pg_notify`; a connection failure (I/O, TLS, protocol, SQLSTATE
     classes 08 and 57, `57P01` included); the client timeout of any statement; an unknown
     `COMMIT` outcome; an ownership loss (a 0-row fenced write whose predicate is false); and
     any server error of a fenced write that is not a row error (classes 25, 40, 42, 53, 55,
     58, XX and the rest). Those are faults of the session, the server or the build, not of one
     row, and a new session or another instance is the right response.
   * *Row errors.* A server error (an `ErrorResponse`) of the fenced write statement itself
     (the highlight insert, a snapshot upsert, the stats upsert) with SQLSTATE class 22 (data
     exception), 23 (integrity constraint violation) or 54 (program limit exceeded) is a row
     error. The loop sends `ROLLBACK` if a transaction is open; if that fails or times out
     (3 s), it demotes and closes. Otherwise it keeps the session and the role, and:
     * highlight: the row is skipped (no `hl`). The loop logs `error` once with the highlight
       id, the server id, the SQLSTATE and the constraint or column name (never the body, the
       title or a user id), and counts it (`fenced_row_errors`, per instance). The caller gets
       its own result, neither `Fenced` nor `Database`, and does not retry;
     * snapshots: the batch is retried row by row once in the same flush, so one server's bad
       snapshot does not stop the others. Rows that fail again are skipped, logged at most once
       per server per 60 s, and counted;
     * stats row: the write is skipped, logged and counted. The served stats then age, which
       `engine_stats_age_s` shows (Decision 7).
   * *How a poison row ends.* A skipped highlight is lost, as it is today in `single` mode; the
     engine does not re-emit a finalized highlight within one tenure. After a failover the
     restore may re-detect it (same id), and the new leader skips it again, once per tenure,
     without flapping. A skipped snapshot row is retried every flush and succeeds once that
     server's engine state no longer holds the bad value (the match ends or expires). Until
     then a failover restores that server from its last good snapshot and a longer replay, and
     loses nothing the replay covers. There is no quarantine table: a row that cannot be
     inserted would often fail there in the same way (the same `jsonb` or `text` value), and
     the log line carries the ids needed to investigate.
   * *Backstop for an unexpected class.* An error outside classes 22, 23 and 54 that is
     nevertheless tied to one row (an `XX000` on one value) would still flap. So each instance
     remembers, in memory for 10 min and for at most 1,024 entries, the fenced writes whose
     server error demoted it (not a connection failure, a timeout or an ownership loss), keyed
     by the highlight id, or by the write kind and the SQLSTATE for snapshots and the stats
     row. A second server error with the same key on that instance is a row error. The set
     survives demotion (it is not engine state). Each instance therefore demotes at most once
     per key, and the cluster at most N times.
   * *Alerting.* `fenced_row_errors` that grows means a code or validation defect. The runbook
     (Agent 13) matches the `error` line. No health field is added, so the `cluster` contract
     of T2.101 stays as it is.
   * Fixed in Decision 4 (Leader session, Fencing), the Failure modes and task 13.

*Clarifications (5–11 record how phase 2a reads the text; 6 changes one constant)*

5. **Squatter check: a 10 s grace and an immediate upsert (as built).** A role-lock holder whose
   backend started less than 10 s ago (`pg_stat_activity.backend_start`, database clock) is not
   reported: it may be a peer that has just won the lock and not yet written its new
   `leader_pid`. To keep that window short, an instance upserts its `api_instances` row at once
   when its leader session gets a new pid, not at the next 15 s upsert. A real squatter is
   still reported at the first check after its backend is 10 s old. Fixed in Decision 4 (Lock
   squatting) and task 12.
6. **One meaning of "live": seen within 60 s.** T2.100 counts a row as live for the squatter
   check when it was seen within 45 s (`instance_live`, three upserts). The T2.101 contract
   (`live_instances`, leader present) and Decision 7's summed panics use 60 s. Two numbers
   would let the health object report "engine leader present" for a holder that the elector
   logs as a squatter, for rows last seen 45–60 s ago. **Ruling: a row is live when its
   `last_seen_at` is within 60 s of the database clock** (four 15 s upserts, so three missed
   upserts in a row are tolerated), everywhere in this ADR: the summed counters,
   `live_instances`, leader present (RE-16), the configuration-mismatch check and the squatter
   check. The longer window lets a stalled instance's row vouch for its leader pid 15 s longer,
   and that pid holds a lock it took legitimately. Readiness condition 2 is a separate and
   stricter test (`echo_at` less than 30 s old, plus the 10 s lead) and is unchanged. Agent 08
   sets `instance_live` to 60 s in phase 2b. Fixed in Decision 4 (Lock squatting) and
   Decision 7.
7. **Condition 1(b)'s clock is eager.** It starts when the listener stops listening (the
   `PgListener` is dropped after a loss, or at startup before the first `LISTEN`) and is
   cleared when `LISTEN` is established; it does not wait for a failed reconnect. A half-open
   listener counts as listening until the watchdog drops it. Until then condition 1(a) covers
   it, through the leader-session `hb` or the pool `hb` (item 1).
8. **Condition 2 is bounded by the 3 s client timeout.** Its main-pool query runs under
   `op_timeout`, and a timeout counts as "cannot be evaluated", that is, false. So
   `/health/ready` in `postgres` mode answers within about 3 s even when the database stalls.
   The load balancer's health-check timeout must exceed that (Agent 13: at least 5 s, with the
   interval of at most 10 s from T2.99 item 3).
9. **TCP read-back with `SHOW`.** Phase 2a reads the four options back with `SHOW` on the
   leader session and on the `single`-mode guard. That is the Decision 4 wording; the
   `pg_settings` read of T2.96 item 12 is equivalent. The listener still cannot read back and
   relies on the leader session's check.
10. **Fencing uses the `pg_locks` predicate, not an epoch row.** Decision 4 let Agent 08 choose.
    Phase 2a uses the in-statement ownership predicate for all three fenced writes: it needs no
    table and no write at acquisition, and a session replaced behind the elector fails it
    without extra state. The epoch-row alternative is withdrawn from the text, so reviewers
    check one mechanism. Fixed in Decision 4 (Fencing).
11. **The "no guard in `postgres` mode" test.** Until phase 2b lifts the `serve` refusal, the
    R94-07 test calls `cluster::start_guard` (which returns `None` in `postgres` mode) and
    counts backends in `pg_stat_activity`. Accepted for phase 2a. With phase 2b, the task 11
    test goes through `serve`'s own start-up path (or the function it calls) in `postgres`
    mode, so a later change to `serve` cannot reopen a guard unnoticed. The leader task's use
    of `sqlx::query` per statement instead of `raw_sql` (a rustc `Send` limit) is code-level
    and covered by T2.99 item 6.

Lead decision on the T2.103 amendment (2026-12-07), taken together with Agent 11's phase-2a
review (T2.102, docs/reviews/review-2026-12-07-adr0018-phase2a.md): accepted, all four rulings and
the clarifications. (1) The pool `hb` is adopted (Agent 11 confirmed it is required); a `Goodbye`
about 50 s after a silent break of the whole session route is the accepted bound, which settles
R102-07; R102-04 (once per interval) is fixed in phase 2b. (2) The latch releases on the own echo.
(3) The highlight transaction rules, including the commit-time-only `54000` re-run (R102-05's
origin defect). (4) Narrowed demotion with row errors of classes 22, 23 and 54 from the fenced
statement skipped and counted and the demote-once backstop; Agent 11 proposed 22/23 only, and 54
is kept because an insert-raised `54000` must not be treated as a queue-full commit. (5) One 60 s
"live" window. Before the role loops of phase 2b merge: R102-01 and R102-02 fixed with their demo
tests un-ignored; R102-03 and R102-06 with them. Before the `serve` refusal is lifted: everything
in review §6, including the end-to-end `serve` test in `postgres` mode and Agent 11's phase-2b
review. R102-08: the TCP options move from the startup `options` parameter to `SET` statements
after connect, so a session-mode pooler that rejects unknown startup parameters still works.

Amendment (2026-12-07, from T2.104/T2.105/T2.107; Agent 01, T2.110): this amendment takes in
the phase-2b implementation (`services/api/src/cluster/engine.rs`, the maintenance split, the
health fields, `serve` in `postgres` mode; Agent 08 report T2.104 step 2), Agent 11's review of
it (`docs/reviews/review-2026-12-07-adr0018-phase2b.md`, R105-01..R105-11, code read at
`3e6e406`) and the fixes T2.107 and T2.108. Items 1–6 record Agent 08's six T2.104 readings
with Agent 11's positions (review §3, all agreed). Items 7–11 rule on R105-02 and
R105-07..R105-10. Item 12 records the release gate. In-place edits are marked "(T2.110)".
There is no wire or contract change (ADR-0003): in `csl-contracts` only two doc comments change
(`ClusterHealth::notify_queue_ppm`, `HighlightEngineCounters`), and no type. `single` mode gains
one statement per ingest batch (item 7) and no observable change.

*Readings from T2.104 (Agent 08's ambiguities 1–6)*

1. **The pool `hb` waits until the leader session has been down for 2 × the `hb` interval.**
   This is T2.103 ruling 1. The lead's decision on it settles the consequence: a `Goodbye`
   about 50 s after a silent break of the whole session route (R102-07, accepted). As built,
   the pool `hb` runs at most once per interval (R102-04), in the RE-19 transaction form with
   `lock_timeout = '1s'`, and never carries `c`. No change.
2. **Watermark 0 for a server without a snapshot.** The restore sets `watermark_S` only for
   the servers it restored from a snapshot, to their highest outbox id in the restore's own
   snapshot. Every other server starts at 0, so the tenure's first feed gives the engine every
   retained outbox row of that server, in id order. That is right: there is no state to replay
   onto, so the engine starts from the oldest row that still exists.
   * *Bound: outbox retention.* Prune deletes rows older than 10 min at every prune run
     (default interval 600 s), so the feed covers at most about 20 min of rows. It is unbounded
     only while prune does not run: interval `0`, or no maintenance leader, which alerts after
     2 min (Decision 5).
   * A highlight that an earlier leader already stored is re-detected with the same
     deterministic id, so its insert is a 0-row replay (commit without `hl`, keep the role).
     Rows that old mostly end as `ignored_late` (behind the engine's frontier). They are
     counted, because this is the live feed, not the restore replay.
   * Fixed in Decision 4 (Engine leader): "a server without a snapshot" replaces "a server
     without rows".
3. **Scope of row errors.**
   * *Snapshots and the stats row: yes.* Each is one autocommit statement, so its implicit
     commit belongs to the statement, and a class 22, 23 or 54 error of it is a row error. A
     skipped snapshot row is marked dirty again and retried at the next flush (R105-03, fixed
     in T2.107). A skipped stats write leaves the served stats to age (`engine_stats_age_s`).
   * *Highlights: the insert stage only.* A `COMMIT` error other than the commit-time `54000`
     re-run (T2.103 item 3) demotes and closes the session. The code does exactly this. Agent
     08's report ("commit-stage errors") reads wider than the code, and the code is the rule.
   * *The backstop.* The demote-once backstop (T2.103 item 4) makes the second identical
     demoting error on one instance within 10 min a row error. That includes `40P01` or `53100`
     when they recur on the same key. This is intended: leadership must not flap, and a
     database-wide fault shows elsewhere (readiness, stats age, the database's own alerts).
   * *Alert.* The phase-3 alert on `fenced_row_errors` is the runbook's match on its `error`
     line (Agent 13). No health field is added (T2.103 item 4).
4. **`notify_queue_ppm` is server-wide.** `pg_notification_queue_usage()` reports the single
   notification queue of the PostgreSQL server, which every database on it shares. The value
   therefore includes other databases' traffic (another deployment, a test database) and
   cannot be attributed to this deployment. It is still the right alert input: a queue filled
   from any database fails this deployment's `NOTIFY` commits with `54000` too (RE-9). The
   runbook finds the blocking PID in the PostgreSQL log, whatever its database. Fixed in
   Decision 7 (the RE-7 list), the `ClusterHealth::notify_queue_ppm` doc comment and API.md.
   The test brackets the value between two direct readings (R105-06, T2.107).
5. **The engine's catch-up runs after step 3.** Agreed. Step 4 (feed above the watermarks)
   follows steps 1–3 in the same run. A step-4 failure fails the run: `t_lost` stays, and the
   retry repeats every step. The delivered-here set (task 21) suppresses repeated step-3
   sends, and `feed_outbox` is idempotent under the watermark. No change.
6. **Stats cadence, and an age bound of 60–85 s.** The leader writes the row every snapshot
   tick (5 s). Every instance, the leader included, reads the row into a cache every 5 s and
   serves the cache. The served counters are 60–75 s old when written (the ring keeps a sample
   every 15 s). The write adds up to 5 s and the cache up to 5 s more, so the bound is
   **60–85 s**, not 60–80 s. The SEC-307 lower bound is unchanged: the leader writes only
   delayed counters, and a new leader writes the empty result until its ring is 60 s old.
   `engine_stats_age_s` is the age of the write only (under about 5 s while healthy), and its
   alert threshold of 2 min (Agent 13 task 5) is unchanged; the "stats age > 85 s" in review §7
   item 4 is this 60–85 s bound for the counters, not a threshold for that field. Fixed in
   Decision 7 and API.md.

*Rulings from the review T2.105*

7. **R105-02: a per-server transaction lock `CSLSRV` in the seq guard, in both modes (as
   built in T2.107).**
   * *Problem.* The seq guard's row lock is per `(server_id, secret_epoch)`, and ingest reads
     the epoch before its transaction. Around a secret rotation, two batches of one server
     could therefore run at once, and their outbox ids could commit out of id order. The
     leader's watermark could then pass a row that committed later, and that row was never fed
     (demonstrated by `r105_02_…`).
   * *Rule.* The first statement of `seqguard::check_and_record_batch`, and so of every ingest
     transaction, is
     `SELECT pg_advisory_xact_lock(hashtext('CSLSRV'), hashtext($server_id::text))`. The lock is
     released at commit or rollback. The `54000` re-run is a new transaction and takes it again.
     So all batches of one server are serialised from their first statement to their commit,
     whatever epoch they read. A server's outbox ids commit in id order, and every lower id of
     S has committed or rolled back when X commits. That is the invariant the gap-free feed
     (RE-22) rests on.
   * *Lock order.* `CSLSRV` first, then the seq-state row lock. No path takes them the other
     way round (`seqguard::prune` takes no `CSLSRV`), so they cannot deadlock.
   * *An internal lock.* It is not a role lock. No `pg_locks` query of this ADR looks for it,
     and no health field reports it.
   * *Both modes.* Every caller goes through the seq guard, so the guard takes the lock in
     `single` mode too. There it is uncontended (one plugin per server sends its batches one
     after another), so it adds one statement per batch and changes no observable behaviour
     (T2.99 item 6). The cost is not measured: Agent 10's ingest p99 measurement covers it (the
     10 % budget), in both modes.
   * *Key space.* `CSLSRV` uses the two-`int4` key form, which `pg_locks` lists with
     `objsubid = 2`. Bigint keys have `objsubid = 1`, and PostgreSQL keeps the two key spaces
     apart. So it cannot collide with `CSLSINGL`, `CSLLDENG`, `CSLLDMNT`, `CSLUPCAP`, `CSLMONCR`
     or the `hashtextextended` keys. The ADR's `pg_locks` queries (guard check, fence, squatter
     check, leader present) all filter `objsubid = 1` and never see it. Two servers whose ids
     hash to the same `int4` share the lock, so their batches serialise against each other.
     That costs latency only, and is rare.
   * The deploy note "secret rotation (R105-02 until fixed)" in review §7 item 5 is no longer
     needed. Fixed in Decision 2 (outbox bullet), Decision 4 (key list, RE-22 invariant), the
     Performance budget and task 10.
8. **R105-07: the lease check guards fenced writes and job starts, not the engine's in-memory
   work. The text is amended to match the code.**
   * *As built.* The tenure ticks, feeds and publishes without `check_lease`. The leader-session
     loop checks the lease before every fenced write (snapshots, stats, highlight), and
     `maintenance::gate` checks it before every job.
   * *Ruling: keep the code.* The engine's in-memory work reaches nothing outside the process
     except through the fenced writes: a highlight reaches anyone only through its fenced insert
     and the `hl` sent with it. A lease check on the tick would therefore protect nothing that
     the write's own lease check and fence do not. A stale leader's extra work is at most one
     tick of duplicate detection, which the lease check and then the fence drop. Its reads
     (outbox, events) are harmless.
   * `check_lease(Role::Engine)` at the top of each loop arm is allowed but not required. It
     would only demote a few milliseconds earlier, and nothing may depend on it.
   * Fixed in Decision 4 (Heartbeat, lease check) and task 12.
9. **R105-08: fix required (one line, before phase 3).** `check_lease` bumps `demote_tx`
   before it calls `demote_all`, so a leader tick between the two always sees the change and
   cannot re-elect on the session that is about to close. Safety holds meanwhile: a role
   re-elected in that window fails the lease check of its writes, and the session closes.
10. **R105-09: accepted, no fix required.** It is safe to clear the engines before taking the
    watermark lock, and not to tie the tenure to a lock generation:
    * the fence refuses a stale write;
    * `on_in` and `feed_all` do nothing while the role is not held, so the watermark does not
      advance in a gap;
    * a demote and re-acquire that the roles watch coalesces continues gap-free from that
      watermark (within outbox retention), and the interim leader's detections are
      deduplicated by id;
    * the next real loss restores.

    Clearing under the lock and a generation counter are optional cleanups.
11. **R105-10: events that arrive while no engine leader exists are not counted. Accepted
    with a bound; no phase-3 task.**
    * *What is not counted.* Take a server restored from a snapshot. Its events received after
      that snapshot's `taken_at` and before the new leader's restore reach the new engine only
      through the restore replay, which RE-22 keeps out of `EngineStats`. The old leader
      counted any of them only in memory. So these events are in no served counter, and the
      replay does not write the `ignored_stale` `warn` line either. A server without a snapshot
      is fed live from the outbox (item 2), so its events are counted.
    * *Bound per handover, on a direct connection:*
      * graceful stop (final fenced flush, then unlock): about 5 s (one election poll) plus
        the restore;
      * crash with a clean close, or a terminated backend: up to 5 s since the last snapshot,
        plus about 5 s, plus the restore;
      * silent loss: up to 5 s, plus the 40 s failover target.

      So at most about 45 s of each server's ingest per failover. Behind a proxy the window
      lasts until the proxy's client timeout, but the engine-leader-present alert fires after
      2 min.
    * *Why accepted.* The counters already break at every handover: a new leader serves the
      empty result until its ring holds data 60 s old (Decision 7), so a poller sees a reset
      and its rate thresholds must skip that window anyway. SEC-307 is unaffected: counters can
      only come out low, never high, and never younger than 60 s. A condition that
      `ignored_stale` alerts on (a plugin replaying spilled telemetry) spans many batches and
      is counted after the window.
    * Counting the replay of rows that the snapshot did not cover would be exact, but it needs
      a per-server map from the snapshot to the events. It is deferred and not scheduled.
      Reopen it if the alert poller needs exact counts across failovers.
    * Fixed in Decision 4 (Restore replay is not counted), Decision 7 and the
      `HighlightEngineCounters` doc comment.

*Recorded*

12. **Debug-only hooks and the release gate (R105-01; T2.107, T2.108).** The cluster test hooks
    stay behind `cfg(debug_assertions)` (T2.96 item 14). That gate alone let a release-only
    compile error (E0560) reach the Dockerfile's `cargo build --release`.
    * *Test targets.* Since T2.107 every integration test target that drives a debug-only hook
      is `#![cfg(debug_assertions)]` (`adr0018_phase0`, `_phase1a`, `_phase1b`, `_phase2a`,
      `_phase2b`, `_phase2b_fenced`, `_review_t2102`, `_review_t2105`), so
      `--release --all-targets` compiles. In a release-profile test run those targets are empty
      and run nothing: the hook tests run in the debug profile, as CI's `rust-linux` and `e2e`
      jobs do.
    * *CI gate.* Since T2.108 the `rust-release-check` job, which `ci-ok` requires, runs
      `cargo check --release --workspace --all-targets --locked` (a superset of the Dockerfile
      build) and the Windows release check.
    * *R94-13* (a test-hooks feature that `compile_error!` refuses in release builds) stays
      optional, because the gate catches the defect class it was meant to prevent. The lead
      decides. Adding the release check to the CLAUDE.md verification list is also the lead's.
    * Fixed in T2.96 item 14 (in place).

Lead decision on the T2.110 amendment (2026-12-07): accepted. R105-07: the text follows the code
(the lease check guards every fenced write and every maintenance job start; no per-batch check in
the engine loop). R105-08: the one-line fix (bump `demote_tx` before `demote_all`) is required
before phase 3. R105-09: accepted without a fix. R105-10: the uncounted leaderless gap (about
45 s of a server's ingest per failover) is accepted without a phase-3 task. R105-02: `CSLSRV` stays
in both modes; Agent 10 measures its ingest cost. R94-13: `cfg(debug_assertions)` plus the CI
release gate stays; a dedicated test-hook feature remains optional.

Context (code at `b8f0cb1`). `services/api` is deployed as exactly one process
(`infra/deploy/fly.toml.example`: "run exactly ONE machine"; the compose stack has one `api`
service). Several pieces of state live in process memory and several jobs run on a timer in
every process. The inventory below is complete for `services/api/src` at that commit (Agent 11
re-checked every reference). Rows 1–15 break or change with N > 1 instances. Row 16 is already
cluster-safe and listed so nobody re-solves it. Rows 17–20 were added after the review (D18-11,
D18-12): they need no new mechanism, but they constrain operation or bound a security property.

| # | State or job | Where | What happens with N > 1 |
|---|---|---|---|
| 1 | Rate limiter (13 classes, sliding minute, sharded `HashMap`) | `state.rs:23,72`; `ratelimit.rs:165-239`; class table `ratelimit.rs:37-51` | Each instance counts only the requests it serves. A client whose requests are spread over all instances gets up to N × every budget. |
| 2 | Realtime socket caps (per user 8, per IP bucket 64, SEC-021) | `hub.rs:63,82-86,142-162`; `realtime.rs:107-123` | Caps are per instance: up to N × 8 sockets per user and N × 64 per IP bucket. |
| 3 | Realtime connection map and delivery | `hub.rs:59` (`conns`), `hub.rs:325-350` (`send_filtered`) | A message reaches only sockets on the instance that produced it: (a) the ingest fan-out `realtime::publish_ingest` (`realtime.rs:472`; `publish_inner` filters by the *local* `connected_users`/`connected_staff`, `realtime.rs:446,578-581`) reaches only players connected to the instance that received the plugin's batch; (b) `HighlightDetected` (`highlights.rs:503-516`) reaches the owner only if their socket is on the instance that finalized it, and there is no redelivery path, so a miss is a lost auto-clip (with N = 2 and random routing, about half); `status = 'delivered'` is set only on a local delivery; (c) `ClipQuarantined` (`verifier.rs:573`) reaches only sockets on the instance whose verifier ran. |
| 4 | Pushed revocation `Goodbye{session_revoked}` (F-31) | `hub.rs:253` called from `auth/mod.rs:351` (`revoke_family`), `auth/mod.rs:407` (`revoke_user_families`), `auth/refresh.rs:325` (reuse) | Only sockets on the revoking instance close at once; the others close at their next revalidation (`realtime.rs:312`, `CSL_WS_REVALIDATE_S`, default 60 s). `Hub::revoke_user` (`hub.rs:263`) has no production caller. |
| 5 | Graceful shutdown `Goodbye{server_shutdown}` | `lib.rs:98`, `hub.rs:272` | Local by design; already correct for N > 1 (clients reconnect elsewhere, m-5). |
| 6 | Highlight engines, one per game server | `highlights.rs:98` (`engines`), `:397` (`process`), `:419` (`tick`), `:348` (`save_snapshots`), `:286` (`restore`, run at start `main.rs:207-213`), driver `:522` (`spawn_background`, `main.rs:215`) | Each instance runs engines for the batches it happens to receive, so one server's event stream is split across instances: multi-kills, clutches and windows are mis-detected or missed. Highlight ids are deterministic (`crates/csl-highlights/src/id.rs:25-43`), which deduplicates *identical* detections only. Every instance restores *all* snapshots at start and ticks them; snapshot rows are last-writer-wins with partial state, so a later restore loses events. |
| 7 | Delayed engine stats ring (SEC-307) | `highlights.rs:101,180-212` | `GET /v1/admin/stats/telemetry` (`admin.rs:918`) and `GET /v1/monitor/telemetry` (`monitoring.rs:62`) answer with whichever instance's partial engine the request reached. |
| 8 | Maintenance main loop: prune, pending deletions, retention; since then also the F-77 upload reaper | `maintenance.rs:355-411`; `prune` `:122-172`; deletions `:175` → `account.rs:492-501` (no claim); retention `:180` → `account.rs:574-689`; reaper `uploads.rs:515-575` (merged after `b8f0cb1`) | Runs N times concurrently. Correct but redundant; see the per-job table in Decision 5. |
| 9 | sha256 verifier and file-audio recheck loop | `maintenance.rs:282-320`; claims `verifier.rs:187-250` (`FOR UPDATE SKIP LOCKED` + lease), `:718-734` | Designed to share the queue; N instances give N × `CSL_MAINT_SHA256_CONCURRENCY` parallel object reads. |
| 10 | Maintenance job panic counter | `maintenance.rs:266` (`JOB_PANICS`, static) → `maintenance_job_panics` in `admin.rs:1039` and `monitoring.rs:49` | Per process: the alert poller sees the counter of whichever instance it reached. |
| 11 | ADR-0017 epoch key ring and its timer | `crypto.rs:160-175`; `state.rs:28,64`; tick `maintenance.rs:370-373,392` | Per process by design (RC-1). A retry window armed on instance A is unusable on B: `key_unavailable`, i.e. reuse and family revocation (today's behaviour with the window off). |
| 12 | ADR-0017 refresh counters | `auth/refresh.rs:90-100`; `state.rs:30`; logged in the prune arm `maintenance.rs:389` | Per process; fine as logs. Coupled to prune: if prune ran on one instance only, the others would stop logging their counters. |
| 13 | Hub `dropped_slow` counter | `hub.rs:62,341` | Per process, logs/tests only. No change needed. |
| 14 | Environment-derived policies (`LazyLock`) | `ratelimit.rs:379` (proxies), `quota.rs:91`, `account.rs:552` (retention), `auth/browser.rs:72`, `admin.rs:895` | Not state, but every instance must run the same environment (and the same version, outside a rolling deploy). See row 17. |
| 15 | Dev in-memory object store | `main.rs:39`, `dev_store.rs:59-71` | Objects exist in one process only. Must never run with N > 1. |
| 16 | Already cluster-safe (database-backed) | seq guard row lock `seqguard.rs:200`; upload capacity `pg_advisory_xact_lock` `uploads.rs:69,88`; monitoring-credential create lock `monitoring.rs:30` and audit throttle `auth/monitor.rs:154,191`; Steam nonces; device flow; refresh rotation locks (ADR-0017 Decision 6); per-request token checks (`auth/mod.rs:106-119`); game-server secrets read per batch (`telemetry.rs:84-113`); socket revalidation; startup migrations (`CSL_AUTO_MIGRATE`, default on, `config.rs:240`, `main.rs:187`: sqlx's migrator takes an advisory lock) | No change. |
| 17 | `Config` as a whole and `CSL_SECRET_KEY` | `config.rs`; `SecretBox` for game-server secrets (`telemetry.rs:94-99`); CSRF key (`auth/browser.rs:127-129`) | Must be identical on every instance, and a mismatch is a security fault, not only a correctness one. A different `CSL_SECRET_KEY` breaks game-server secret decryption and CSRF tokens between instances. A different `CSL_TRUSTED_PROXIES`/`CSL_TRUST_PROXY` makes one instance resolve every client to the proxy (the D17-02 failure, which also merges rate-limit buckets). `CSL_REFRESH_GRACE_S` on the maintenance leader decides the ADR-0017 prune erasure for all instances. Checked by the configuration fingerprint (Decision 7). |
| 18 | Process wall clock in security checks | `now_ms()` (`state.rs:97`): token and family expiry, Steam nonce age, the ±300 s telemetry skew window, the ADR-0017 window | Each check compares against the clock of the instance that serves the request, so skew between instances moves those edges. NTP is required on every instance for these checks, not only for catch-up (Decision 8). |
| 19 | F-45 per-socket access-token timer | `realtime.rs:228-232` | Local and correct for N > 1. It is the unconditional upper bound for a revoked socket (Decision 2, "Revocation bound"). |
| 20 | Socket `staff` flag and `family` captured at upgrade | `realtime.rs:156-160` | Cluster-safe through revocation only: a role change revokes the user's families (`admin.rs:1332`), which closes the sockets on every instance (Decision 2). An admin who changes their own roles keeps the current family (`keep`), so their socket keeps the old `staff` flag. Pre-existing, and harmless under ADR-0012a (staff get the player view). |

Constraints: PostgreSQL 16 is the only shared service the project has (ADR-0008). No breaking wire
change (ADR-0003). With the default configuration a single instance must behave exactly as today.
"Exactly as today" means observable behaviour: HTTP responses, committed rows, realtime messages
and their order, and what the logs say. It does not mean the statements on the PostgreSQL wire
(T2.99, amendment item 6). ADR-0012/0012a, ADR-0016, ADR-0017 and SEC-307 must hold unchanged.

Decision:
1. **Cluster mode is opt-in.** `CSL_CLUSTER_MODE=single` (default) keeps every code path of
   today: direct hub calls, in-process engine, maintenance in the process. `postgres` turns on
   Decisions 2–8. Any other value is a startup error, and so is `postgres` with the dev memory
   store (row 15). In `postgres` mode `CSL_WS_REVALIDATE_S > 60` is also a startup error (it is
   the revocation backstop, Decision 2); `single` mode keeps today's `1..=3600`. All instances
   of one deployment use the same mode.
   * **The mode is switched at N = 1 only.** Rollout: deploy the new version in `single` mode,
     switch that one instance to `postgres`, then scale. Rollback: scale to one instance, then
     set `single`. While `single` and `postgres` instances run side by side, the `single` one's
     revocations and batches are not pushed and its engine writes are not fenced; the guard
     below logs it and the role locks keep the `postgres` instances from adding a second engine
     or maintenance loop.
   * `CSL_DATABASE_SESSION_URL` (optional, default `CSL_DATABASE_URL`) is used for two dedicated
     connections per instance: the listener (2) and the leader session (4). Both need a real
     session: `LISTEN` and session advisory locks do not work through a transaction-mode pooler
     (PgBouncer `pool_mode=transaction`, the pooled endpoints of hosted Postgres). The guard
     below connects with it too, in both modes (T2.87). A set `CSL_DATABASE_SESSION_URL` must be
     usable in either mode, and in `postgres` mode the effective session URL must be: a
     `postgres://` or `postgresql://` URL that sqlx parses; otherwise startup fails, and the
     message never echoes the URL (T2.87). At startup in
     `postgres` mode the instance runs `LISTEN` on the listener connection, sends a probe
     notification **over the main pool**, and fails startup if it does not arrive within 5 s.
     The probe is an `hb` with `n = 0`, its own `i` and no `c`, matched by its random `m`; the
     periodic `hb` counts from 1, and other instances ignore it (T2.96).
     The probe must use a different connection: through a transaction pooler, a `LISTEN` and a
     `NOTIFY` sent on the listener's own connection can run on one server connection, and a
     backend receives its own notifications. The probe says nothing about the leader session;
     there the in-statement ownership check of Decision 4 fails closed.
     **A full queue does not stop startup (RE-20).** A `54000` on the probe is not a probe
     failure. The instance logs `error` ("notification queue full; startup probe skipped") and
     starts. It then repeats the probe in the background every 60 s until it passes, logging
     `error` on each failure. A probe that is sent but does not arrive still fails startup.
   * **Mixed-mode guard.** Every instance, in either mode, tries the session lock `CSLSINGL`
     (`0x4353_4C53_494E_474C`). In `single` mode it holds it; failing to get it logs `error`
     every 60 s ("another csl-api instance in single mode uses this database; realtime, rate
     limits and highlights are wrong; see ADR-0018"; expected for a few seconds during a deploy).
     In `postgres` mode it checks the lock **without taking it** (RE-13), on the leader session,
     at startup and then every 60 s:
     ```sql
     SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory'
                      AND database = (SELECT oid FROM pg_database
                                       WHERE datname = current_database())
                      AND classid = x'43534C53'::bigint::oid AND objid = x'494E474C'::bigint::oid
                      AND objsubid = 1 AND granted)
     ```
     The `database` condition is required (T2.87): `pg_locks` lists the advisory locks of every
     database of the server, so without it a `single` instance of another deployment or a test
     database on the same server would count as live here.
     `true` means a `single` instance is live and logs the same error. Taking and releasing the
     lock instead would make two `postgres` instances that check at the same moment each see the
     other's brief hold as a `single` instance (verified in review A.4). Warn only, never refuse
     to start (rolling deploys overlap). Details:
     * In `single` mode the guard runs on a dedicated `PgConnection`, never a pool connection:
       sqlx recycles pool connections (idle timeout, max lifetime), which would silently drop a
       session lock. It is held for the life of the process.
     * In `single` mode the guard connection also tries `CSLLDENG` and `CSLLDMNT` (Decision 4)
       every 60 s and holds what it gets, so a `postgres` instance next to it cannot start a
       second engine or maintenance loop. The `single` instance runs today's code paths whether
       or not it holds them.
     * The guard is started only from the binary's `serve` path. `build_state`, the test suite
       and library users see no change, and parallel test states never contend for `CSLSINGL`.
     * **Liveness statement every tick (T2.87).** Each tick first runs `SELECT pg_backend_pid()`
       and compares the result with the pid read when the session opened, also when the guard
       already holds every lock it wants (otherwise it would send nothing and never notice a
       dropped connection). Any error, timeout or mismatch ends the session: the guard closes
       the connection, reconnects with backoff and competes again, never retrying a statement
       on the same session (Decision 4, re-entrant locks). A mismatch means the session was
       moved to another backend (a transaction-mode pooler), which holds none of its locks.
     * A guard connection failure logs `warn` with backoff and never affects serving.
     * From phase 2 the `single`-mode guard also sets and checks (`SHOW`) the four TCP options
       of the leader session (Decision 4), because it still holds the role locks that a
       `postgres` instance started at the mode switch waits for (T2.87; phase 0 runs without
       them).
     * The cost in `single` mode is one idle connection.
2. **Cross-instance delivery: `LISTEN/NOTIFY`, payloads are ids only and only hints.**
   * One channel, `csl_cluster_v1`. Every instance holds one `LISTEN` connection
     (`sqlx::postgres::PgListener` on the session URL) for its whole life, reconnected on loss.
   * Payload: compact JSON `{"v":1,"k":<kind>,"m":<message id>,…}`, built only from the typed
     enum below. `m` is a random UUID per message, so PostgreSQL never folds two distinct
     messages of one transaction. The encoder rejects anything over **7,000 bytes** (PostgreSQL's
     hard limit is 8,000 bytes per payload; an `rf` with 150 UUIDs and `m` measures 5,915
     bytes). These payloads are internal to `services/api` (same binary on both ends, versioned
     by `v`), not shared contracts, so they live in `services/api`, not `csl-contracts`.

     | `k` | Fields | Sent by | Every listener does |
     |---|---|---|---|
     | `rf` | `f`: family ids, at most 150 per message (chunked) | **inside the revoking transaction, before `COMMIT`**, in `revoke_family`, `revoke_user_families` and the reuse branch. After the commit the revoking instance also closes its own sockets directly (below). | If a local socket has one of these families: `SELECT id FROM token_families WHERE id = ANY($1) AND revoked_at IS NULL AND expires_at > $now`, and close (`Goodbye{session_revoked}`) every listed local socket whose family is **not** returned. A missing row counts as revoked: account deletion removes the families by cascade right after revoking them (`account.rs:320,380`, `init.sql:27`), and prune deletes old ones. This is the predicate of `family_alive` (`realtime.rs:169`). |
     | `hl` | `h`: highlight id | in the transaction that inserts the highlight, on the leader session (Decision 4; `ON CONFLICT DO NOTHING`, no notification when nothing was inserted) | If any local socket exists: load `user_id, body, status, created_at` by `h`. Ignore the row unless `status IN ('detected','delivered')` and `created_at > $now_ms − 300000` (`created_at` is `bigint` ms from the writer's clock, `init.sql:267`; RE-14). Deliver `HighlightDetected` to the local sockets of the row's `user_id` (from task 21 only to those without an entry for it in the delivered-here set; T2.99, amendment item 5); if one was sent, `UPDATE … SET status='delivered' WHERE id=$1 AND status='detected'`. |
     | `cq` | `c`: clip id | inside the quarantine transaction (`verifier.rs:568-579`), so a rolled-back quarantine sends nothing | If any local socket exists: load `owner_id, quarantined_at` by `c`. Ignore the row unless `quarantined_at > $now_ms − 600000` (`bigint` ms, migration `20261209100001`; RE-14). Send `ClipQuarantined` to the local sockets of the row's owner. |
     | `in` | `o`: outbox row id | in the ingest transaction (`telemetry::persist_batch`), right after the outbox row | Realtime: if any local socket exists, skip `o` if it is in the processed set; otherwise load the outbox row (its `server_id` is authoritative) and, outside catch-up, ignore it unless `created_at > clock_timestamp() − 10 min` (RE-15: the row can outlive the processed set by up to one prune interval); then load its events and run today's `publish_inner` against the local hub (ADR-0012 views computed per recipient exactly as now). Engine leader: also feed the engine (Decision 4). |
     | `hb` | `i`: instance id, `n`: counter (from 1; `n = 0` is the startup probe, T2.96), optional `c`: an integer ≥ 1 while the sender has a fact committed without its notification to announce (RE-18); phase 1 sends `1`, from phase 2 it is the age of the oldest such fact in seconds, 1..600 (T2.96, amendment item 15) | every 5 s by each instance, on its leader session, in its own short transaction (Decision 4; RE-14, RE-19) | Handled **inline in the receive loop**, at decode time and before any queue (RE-10): the sender records the echo of its own latest `n` (liveness, below). If `c ≥ 1` (any integer ≥ 1 counts as set, R94-09; T2.96), every instance that decodes it, the sender included, schedules catch-up (at most one run per 5 s; RE-18) and, from phase 2, captures `t_lost − c` seconds as the loss (amendment item 15). Otherwise other instances ignore it. |

     No payload names a user or a game server (RE-1): the routing owner and server come from the
     row, never the payload. Every instance with sockets therefore reads one row per `hl` and
     `cq` (a few per minute), and the per-user and per-server timing of messages is not exposed.
   * **Outbox for anything that does not fit.** A batch can hold 500 events
     (`MAX_BATCH_EVENTS`), and its accepted `seq`s alone can exceed 8,000 bytes, so the ingest
     fan-out always goes through a row: `realtime_outbox (id identity, created_at,
     server_id, secret_epoch, seqs bigint[], touched uuid[], ended jsonb, event_matches
     uuid[])` (`event_matches` from phase 1, T2.96), written in the same
     transaction as the events. A listener reloads the accepted events by the primary key
     `(server_id, secret_epoch, seq = ANY(seqs))` and the per-event match id from the outbox
     column `event_matches uuid[]` (`IngestOutcome.event_matches`, parallel to `seqs`; an
     element is NULL for an event without a match, a NULL column means no per-event match;
     expand-only migration `20261220100001`). It never reads `telemetry_events.match_id`, which
     is not provably equal (T2.96, amendment item 9). Column types as built in phase 0
     (T2.87): `id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY`, `created_at timestamptz
     DEFAULT clock_timestamp()`, `server_id uuid`, `secret_epoch integer`, `touched` the match
     ids whose live state changed (`IngestOutcome.touched`), `ended` a JSON array of `[match id,
     winner team key or null]` (`IngestOutcome.ended`); no foreign keys (rows live 10 min).
     * The outbox row is the **last statement** of the ingest transaction before the `in`
       notification: after the seq-guard row lock (`seqguard.rs:200`), so one server's outbox
       ids are in commit order, and with `created_at = clock_timestamp()`, so `created_at` is
       close to the commit. **(T2.110)** The ordering comes from the seq guard's per-server
       transaction lock `CSLSRV`, its first statement, in both modes (R105-02). The state-row
       lock alone is per `(server, epoch)`, so it did not serialise one server's batches across
       a secret rotation (T2.110 amendment, item 7).
     * Prune deletes rows older than 10 min, in both modes (a rollback to `single` leaves rows
       behind). Its cutoff is `now() - interval '10 minutes'` (stable) or a bound parameter, not
       an inline `clock_timestamp()`, so the delete can use the `created_at` index (T2.87).
   * **Atomicity and ordering.** `rf`, `hl`, `cq` and `in` are each sent inside the transaction
     that makes their fact true. A notification sent inside a transaction is delivered only at
     commit and never after a rollback. PostgreSQL delivers notifications in commit order, so
     two batches of one server arrive everywhere in the order they committed; within one
     instance the listener processes them in that order (one FIFO task). Revocations go to a
     separate priority queue so a slow ingest fan-out never delays a `Goodbye`. Each sender
     awaits its commit before sending the next message, which keeps today's order of
     "match update, then highlight" for one batch.
   * **A notification never decides whether its fact commits (RE-9).** PostgreSQL fails the
     commit of a transaction that sent a `NOTIFY` when its notification queue is full (SQLSTATE
     `54000`, "too many notifications in the NOTIFY queue"). Any role that can `CONNECT` can
     fill the queue within minutes (Security considerations). So:
     * If a commit fails with `54000`, the sender re-runs the same transaction once, on the
       same connection, without notifications, logs `error` and counts it. The failed commit
       rolled the first attempt back entirely, so the re-run starts from a clean state. Any
       other error, or a second failure, is returned as today. A body whose failed attempt
       sent no notification is not re-run: its `54000` has another cause and is returned
       (R94-12, at both entry points; T2.99, amendment item 7).
     * This applies to every `NOTIFY`-carrying transaction: revocation (`rf`, all three call
       sites, including the refresh-reuse branch), quarantine (`cq`), the highlight insert
       (`hl`) and ingest (`in`). Revocation and theft detection therefore never fail open
       because of the bus.
     * The helper is `Bus::transact` (an `AsyncFnMut` body) or, inside axum handlers,
       `Bus::transact_owned` (the body gets an owned `BusTx` and hands it back), with one
       policy. A body may run twice, so in-memory side effects follow the helper's return. An
       encode error is never a body error: `rf` is chunked by the sender, and any other encode
       error is logged and counted, the fact commits, and the RE-18 flag is raised once the
       commit has succeeded (R94-06) (T2.96, amendment items 2–3; the flag's timing, R97-06,
       T2.99).
     * **The helper is cancel-safe (R97-01; T2.99, amendment item 7).** If its future is
       dropped while its transaction is open (the request timeout, a client disconnect), the
       connection is closed and never returned to the pool, so the server rolls the
       transaction back. A `COMMIT` whose outcome is unknown (I/O error, cancellation) also
       closes the connection. This holds in `single` mode too (Constraints).
     * For the engine leader a `54000` on the highlight transaction is not a leader-session
       error and does not demote. That transaction runs on the leader session, not through
       `BusTx`, and the loop applies the same policy there: re-run without `hl` only on a
       commit-time `54000` of an attempt that sent `hl`, the flag raised after the commit, and
       the session closed (after demoting) whenever a transaction may be left open (Decision
       4, Fencing; T2.103, amendment item 3).
     * The revoking instance still closes its own sockets directly. Other instances find the
       committed facts by catch-up: while the queue is full their `hb` sends fail too, and a
       failed `hb` send schedules catch-up ("Missed notifications" below). Revalidation remains
       the backstop.
     * **Un-notified facts are announced on `hb` (RE-18).** After a `54000` re-run commits, the
       instance sets a flag. Its `hb` carries the flag as `c: 1` until an `hb` with the flag has
       been sent successfully. Every instance that decodes an `hb` with `c`, its own included,
       schedules catch-up (the 5 s limit applies). Without this, a fact that commits without its
       notification just before the queue drains is found only by revalidation (`rf`) or not at
       all (`hl`, `in`), because instances whose own `hb` sends succeed run no catch-up. A
       re-run that commits after a flagged send has started sets the flag again, so that send
       does not clear it.
   * **The origin delivers through the listener too, except revocation.** In `postgres` mode no
     code path calls the hub's delivery directly; there is exactly one delivery path, at the
     cost of one round trip. The exception: after a revocation commits, the revoking instance
     also calls `hub.revoke_families` for its own sockets, as today (`auth/mod.rs:351,407`,
     `auth/refresh.rs:325`). The second signal from its own listener is a no-op because the
     connection is already detached. So the origin's sockets close at once even while its own
     listener is down.
   * **Missed notifications.** Notifications are transient: those sent while the listener is
     disconnected are lost. A half-open connection (partition, NAT or conntrack expiry, a proxy
     idle timeout, VM migration) loses them with no error at all, because a `LISTEN` client
     never writes and sqlx 0.8.6 has no client-side keepalive. Loss is therefore detected
     actively:
     * **Heartbeat (RE-14).** Every 5 s each instance sends `hb` with its instance id and a
       counter on its leader session, in its own non-durable transaction (Decision 4, RE-19),
       not over the main pool, so main-pool saturation never looks like a listener loss; the
       listener is still a different connection, as the startup probe requires. It records
       the database time of each send (the `clock_timestamp()` of the lease heartbeat,
       Decision 4) and expects the echo of its own message on its listener within 10 s. The
       receive loop records an `hb` at decode time, before any queue, so a flood can neither
       delay nor drop the echo (RE-10). A spoofed echo can only arrive over a working listener
       connection, so it cannot hide a dead one. A send is registered as awaiting its echo
       before its `COMMIT` (the echo can arrive before the commit call returns), and a failed
       send removes its entry; the first `hb` of a leader session waits, at most the connect
       timeout, until the listener has run `LISTEN`; registrations made while the listener
       reconnects are cleared when `LISTEN` is re-established (R94-10) (T2.96, amendment
       item 6).
     * **Pool `hb` while the leader session is down (T2.103, amendment item 1).** Once the
       leader session has been down for two `hb` intervals (10 s) and the listener is
       listening, the instance sends its `hb` (same form, never `c`) over the main pool
       instead, at most once per interval, in a transaction of the RE-19 form under the 3 s
       client timeout. Its send time is the database time read on the pool just before it.
       Its echo is an echo, and a successful send with no echo within 10 s is a loss, so a
       half-open listener is still detected. A failed or timed-out pool `hb` is not a loss of
       the listener and not a readiness event. `postgres` mode only.
     * **`t_lost` is in database time (RE-14).** It is the database time of the send of the
       last `hb` whose echo arrived, or the database time at which the last completed catch-up
       started, whichever is later. Outbox `created_at` is the database clock too, so the
       catch-up window does not depend on instance clocks. The `bigint` ms columns
       (`highlights.created_at`, `clips.quarantined_at`) are written from instance clocks;
       comparisons with them convert `t_lost` to ms, and NTP plus the 60 s margin cover the
       skew.
     * **Every listener error is a loss and reconnects.** A missing echo (for an `hb` whose
       send succeeded), `Ok(None)` and **any** `Err` from `PgListener::try_recv` count as a
       loss. sqlx returns `Ok(None)` only for `ConnectionAborted`, `UnexpectedEof`, `TimedOut`
       and `BrokenPipe` (`sqlx-postgres-0.8.6/src/listener.rs:282-303`); `ConnectionReset` and
       a FATAL `57P01` from `pg_terminate_backend` come back as `Err`, and a loop that ends on
       `Err` would stop the listener for good. On a loss the listener drops the `PgListener`,
       reconnects, sets `t_lost`, and runs catch-up. These three are the only reasons to
       reconnect. After `LISTEN` is re-established the listener reports a second loss, so
       catch-up covers the reconnect gap; every failed reconnect attempt is also a loss
       (R94-04), so catch-up polls every 5 s while the listener is down. Catch-up is never
       gated on the listener (T2.96, amendment item 7).
     * **Other losses run catch-up without a reconnect (RE-10, RE-12).**
       * A queue overflow sets `t_lost` and schedules catch-up. It is not a reconnect and not a
         readiness event: the connection has just proved alive.
       * A handler whose database read or write fails does not drop its message: it sets
         `t_lost` and schedules catch-up, which retries when the database answers. For `rf`
         this is required, because revalidation also keeps the socket on a database error.
         The loss captures `t_lost` as of the message's receipt (read when it was queued), or
         the current value if that is earlier, not as of the failure (R94-01; T2.96, amendment
         item 8): a message can wait in the FIFO queue longer than the 60 s margin.
       * A failed `hb` send (any SQL error of the `hb` transaction, such as a full queue or a
         lock timeout, RE-19; or the leader session is down or reconnecting) sets `t_lost` and
         schedules catch-up, so while the bus is down every instance polls by catch-up every
         5 s. It is not a readiness event (below).
       * An `hb` with `c` (RE-18) schedules catch-up on every instance that decodes it. From
         phase 2 the loss captures `t_lost − c` seconds (T2.96, amendment item 15).
     * **Supervision.** The listener task is supervised: if it exits or panics it is restarted,
       and the restart runs catch-up.
     * The listener session sets the TCP settings of Decision 4, `tcp_user_timeout` included.
     * **Catch-up** runs on the same FIFO task as live delivery, so notifications received
       meanwhile queue behind it and a live `in` never overtakes a replayed one. At most one
       catch-up runs per 5 s; losses detected in between are merged into the next run.
       **How a pending loss keeps its `t_lost` (RE-21):**
       * A loss captures the current `t_lost` when it is detected. Merged losses keep the
         earliest captured value. A failed catch-up keeps that value for its retry, and an echo
         never moves a captured value.
       * Each run reads its start time `S` in database time before step 1. `t_lost` advances to
         `S` only after every step has succeeded. So during a long bus outage the window of the
         next run starts there and does not keep growing.

       Steps:
       1. revocations: read the families of *all* local sockets in one query with the `rf`
          predicate and close every local socket whose family is **missing, revoked or
          expired**;
       2. outbox: process rows with `created_at >= t_lost − 60 s` in id order, skipping ids in
          the processed set (kept for the outbox lifetime, 10 min). Both `t_lost` and
          `created_at` are database time (RE-14). The margin covers the time between the outbox
          insert and the commit (the insert is the transaction's last statement) and identity
          values that commit out of order across servers. The step first selects only the ids
          in the window (index `realtime_outbox (created_at)`, RE-23), drops the processed ones,
          and loads only the new rows, so a wide margin costs only an index read. The cutoff
          `t_lost − 60 s` is a bound `timestamptz` parameter (or the stable expression
          `$1::timestamptz - interval '60 seconds'` of one), computed from database time the
          instance has already read; it is never written with an inline `clock_timestamp()`,
          which is volatile, so the planner cannot use it as an index bound and scans the table
          (T2.87; T2.86 verified both plans with `EXPLAIN`);
       3. highlights: deliver rows with `status IN ('detected','delivered')` and
          `created_at >= max(t_lost_ms − 60000, $now_ms − 300000)` (`bigint` ms, RE-14) whose
          `user_id` has a local socket. The partial index
          `highlights (created_at) WHERE status IN ('detected','delivered')` (RE-23) serves this
          query (review B.4: 40 ms → 0.5 ms on 1.2 M rows).
          `delivered` rows are included because another instance may have delivered the
          highlight to the same user's socket there. Duplicates are harmless: the desktop drops
          a `HighlightDetected` id it has already seen
          (`apps/desktop/src-tauri/src/core.rs:794-800`). From task 21 the step sends a row
          only to the owner's local connections that have no entry for it in the instance's
          delivered-here set (highlight id, connection id; 6 min), and runs the `delivered`
          update only when it sent (R97-05, R94-11; T2.99, amendment item 5);
       4. engine leader only: feed every outbox row above each server's watermark (Decision 4,
          RE-22).

       Clip quarantine notices have no catch-up. A lost `cq` is like today's notice to an owner
       who was offline: the clip's state is in the clips list. In `postgres` mode `cq` is also
       the origin's only path (no direct local delivery), so a quarantine that commits through
       a `54000` re-run, or a `cq` lost on the owner's instance, is never pushed: the desktop
       learns it at the next upload attempt (409 `reason: quarantined`, a permanent failure).
       Accepted; no catch-up path is added (T2.96, amendment item 14).
     The in-process queues are bounded (4,096 entries). The receive loop never blocks on the
     database: on overflow it drops, sets `t_lost`, and schedules catch-up without
     reconnecting, so the server-side notification queue is always drained (a listener that
     stops reading blocks queue cleanup for the whole cluster; at the 8 GB queue limit every
     `NOTIFY` commit fails, which the `54000` re-run above makes non-fatal for the facts).
   * **Readiness (RE-10): only a fault local to the instance.** Each instance writes `echo_at`,
     the database time of the send of its last echoed `hb`, into its `api_instances` row with
     the 15 s upsert (Decision 7). In `postgres` mode `/health/ready` answers 503 only when both
     hold:
     1. (a) this instance's own `hb` send succeeded and no echo came within 15 s (the clock
        starts at the first successful send still awaiting its echo and is reset only by an
        echo, also across listener reconnects; a send over the leader session or, while it is
        down, a pool `hb`, T2.103), **or** (b) its listener has not been listening for more
        than 15 s without interruption (R97-03; T2.99, amendment item 1; the clock starts when
        the listener stops listening and is cleared by `LISTEN`, T2.103 item 7); and
     2. another live instance's `echo_at` is less than 30 s older than `clock_timestamp()`
        **and at least 10 s later than this instance's own `echo_at`** (its in-memory value;
        with no own echo yet, any fresh peer counts): its bus worked after ours stopped, so the
        fault is local (T2.99, amendment item 2).

     Otherwise it stays 200 and logs `error` ("cluster bus degraded"): HTTP serving (auth,
     uploads, ingest) is unaffected, and delivery falls back to catch-up and revalidation. A
     cluster-wide bus fault (the session endpoint down while the main URL works, a full
     queue, a notification flood) therefore never takes every instance out of routing: the
     instance with the latest own `echo_at` never satisfies condition 2, because no stored
     `echo_at` is later than its instance's in-memory value; and when one fault reaches every
     instance at the same time, the 10 s lead keeps all of them at 200 (T2.99). A failed `hb`
     send alone is never a readiness event, and a full queue or a flood leaves the listener
     listening, so condition 1(b) does not fire for them. A leader session that is down while
     the listener listens and echoes the pool `hb`s satisfies neither 1(a) nor 1(b); a
     half-open listener next to a down leader session satisfies 1(a) through the pool `hb`
     (T2.103, amendment item 1). If condition 2 cannot be evaluated (the main pool fails, or
     its query exceeds the 3 s client timeout), it counts as false (T2.103 item 8).
     Hysteresis (T2.103, amendment item 2): after a 503 the instance returns to 200 when
     condition 2 is false, or when the echo of an own `hb` has arrived since the 503 and
     condition 1 does not hold.
     * The hysteresis never overrides condition 2 (R94-02; condition 2 as amended in T2.99).
       With that condition 2 the own echo itself turns it false at the next evaluation (no
       stored peer `echo_at` can be 10 s later than a send a few seconds old), so in effect the
       latch releases on the first own echo. Its remaining job is to hold the 503 between a
       `LISTEN` that clears 1(b) and that echo (R97-04). Catch-up is not a readiness input: the
       earlier gate "the post-reconnect catch-up has finished" (R94-03) is dropped (T2.103);
       catch-up still runs after every reconnect.
     * The 503 body is `{"code":"unavailable","message":"cluster bus unavailable"}` with
       `Retry-After: 5`, the shape of the database case (API.md).
     * The decision is made on each `/health/ready` request; the "cluster bus degraded" log
       comes from the echo watchdog, so it does not depend on who polls (R94-14).
     * Phase 1 already writes a minimal `api_instances` row (`id`, `started_at`,
       `last_seen_at`, `version`, `leader_pid`, `echo_at`) every 15 s for condition 2 and
       deletes it on shutdown; phase 2 extends the same upsert (Decision 7, task 16).
     (T2.96, amendment items 10–11.)
   * **Listener outage (RE-6, adopted in part; condition from RE-10).** If `/health/ready` has
     answered 503 (Readiness conditions 1 and 2, the latch included) at every evaluation of a
     1 s poll for at least 15 s, and the main pool still answers, the instance sends
     `Goodbye{server_shutdown}` to its sockets once per outage, so clients reconnect to a ready
     instance (m-5). The load balancer has stopped routing to it by then (its `/health/ready`
     check interval is at most 10 s with N > 1). An outage begins when condition 1 first holds
     and ends only when the echo of an own `hb` arrives; a listener that reconnects without an
     echo does not end it (R97-03, R97-04; T2.99, amendment items 1–3). In a cluster-wide bus
     fault the instance with the latest echo never satisfies condition 2 (Readiness), so
     nobody closes sockets into a cluster without a ready instance. An instance that cannot
     reach the database at all keeps its sockets: nothing reaches them meanwhile, because every
     delivery path reads the database; catch-up step 1 closes the revoked ones as soon as the
     database answers; and closing every socket in a cluster-wide database outage would only
     cause a reconnect storm. The `Goodbye` goes out at least 30 s after the failure (15 s
     until condition 1 holds, then 15 s of 503), and up to about 45 s after it when condition 2
     waits for the peer's next 15 s upsert (T2.99, replacing "30–31 s"). When the leader
     session is lost together with a half-open listener (a silent break of the route to the
     session endpoint), detection waits for the pool `hb`, and the `Goodbye` goes out about
     50 s after the break (T2.103, amendment item 1). The instance keeps serving and the hub
     is not marked closing (T2.96, amendment item 13).
   * **Revocation bound.** After this design, `Goodbye{session_revoked}` reaches every instance
     within:

     | Condition | Bound |
     |---|---|
     | Bus healthy | p99 ≤ 1 s (target; Agent 10 measures it). The revoking instance's own sockets close at once, directly. |
     | A notification is lost on an instance (listener dropped or half-open, queue overflow, a handler's database error), or the notification queue is full (RE-9: the revocation commits without `rf`) | Catch-up on detection, ≤ about 15 s (heartbeat; a full queue makes every `hb` send fail, which schedules catch-up; a fact committed without its notification as the queue drains is announced by the `c` flag of its instance's next `hb`, RE-18). In any case ≤ `CSL_WS_REVALIDATE_S` (≤ 60 s in `postgres` mode), as long as the instance can query the database. |
     | The instance cannot reach the database | ≤ the socket's remaining access-token lifetime (F-45 timer, row 19; ≤ `CSL_ACCESS_TTL_S`, default 15 min). The socket receives nothing in the meantime, and catch-up step 1 closes it when the database answers again. |

     Revalidation keeps a socket on a database error (`realtime.rs:313`, only `Ok(false)`
     closes), so it bounds only an instance that can query the database; the F-45 timer bounds
     the rest. Agent 11 carries this table into the SECURITY.md "Revoked sessions" row at the
     implementation review.
   * **Redis is not needed.** The message rate is low (Performance budget), Redis pub/sub is
     at-most-once as well (the same catch-up would be needed), and it would add a stateful
     service, a secret and a failure mode. Reconsider if the measured notification rate exceeds
     the budget or N > 6.
3. **Rate limits and socket caps stay per instance (accepted approximation).** Every class keeps
   its configured budget per instance. A client whose requests reach all N instances can make up
   to N × the budget; an honest client is unaffected. No class is divided by N: per-request load
   balancing spreads one client's requests randomly, so a per-instance budget of `ceil(L/N)`
   would refuse honest clients near small limits (`AccountExportUser`, 2/min, would become 1
   per instance at N = 2, and a client's two exports land on the same instance half of the time).

   | Class (default/min) | N = 2 | N = 3 | Why acceptable |
   |---|---|---|---|
   | `AuthIp` 60 | 120 | 180 | Protects the DB; 180/min from one address is negligible load. Refresh, access and monitoring tokens are 32 random bytes, so guessing is infeasible at any rate. |
   | `DeviceStartIp` 10 | 20 | 30 | Rows pruned after 1 day; botnets and IPv6 /64 rotation dominate anyway. |
   | `CodeMissIp` 20 | 40 | 60 | 27^8 ≈ 2.8·10^11 user codes: at 60 guesses/min and 100 live codes, success chance per address per 10 min code lifetime ≈ 2·10^-7. |
   | `DevicePollIp` 600 | 1,200 | 1,800 | Cheap indexed read. |
   | `PresignUser` 120 | 240 | 360 | Authenticated; CPU-only signing. |
   | `UploadCreateUser` 30 / `UploadCompleteUser` 60 | 60 / 120 | 90 / 180 | Authenticated; capacity and quotas are enforced in the DB under an advisory lock (`uploads.rs:69,88`). |
   | `AccountExportUser` 2 / `AccountDeleteUser` 3 | 4 / 6 | 6 / 9 | Authenticated, per user; bounded work. |
   | `TelemetryIp` 1,200 | 2,400 | 3,600 | HMAC-authenticated game servers. |
   | `WsUpgradeIp` 120 / `WsUpgradeUser` 30 | 240 / 60 | 360 / 90 | These protect each instance's resources, so per instance is the right unit. |
   | `MonitorCredential` 30 (ADR-0016 already says per process) | 60 | 90 | Read-only aggregate counters. |
   | Socket caps per user 8 / per IP bucket 64 | 16 / 128 | 24 / 192 | Per-instance memory guard; ADR-0012 views do not depend on socket count. |

   The table holds for N ≤ 3, the largest N this ADR supports without revisiting. A shared
   store (a PostgreSQL `UNLOGGED` counter table behind a local pre-check, or Redis) is rejected
   for now: it costs a write per request, including unauthenticated ones, so it turns the
   limiter into a database load amplifier and makes every 429 depend on database health.
   Revisit if N > 3 or abuse is observed, for the named classes only. The first candidate is
   `CodeMissIp`, the only budget that bounds a guessing attack. N also multiplies the audit rows
   written on failure paths that are not throttled in the database (runbook note).
4. **Singleton roles by session advisory lock; safety by fencing, not timing.** Two roles, each
   its own lock so they can live on different instances: `engine` (`CSLLDENG`,
   `0x4353_4C4C_4445_4E47`) and `maintenance` (`CSLLDMNT`, `0x4353_4C4C_444D_4E54`). They share
   the bigint advisory key space with the existing transaction locks (`CSLUPCAP`, `CSLMONCR`,
   `hashtextextended` keys); the constants differ. **(T2.110)** The seq guard's per-server
   transaction lock `CSLSRV` (`pg_advisory_xact_lock(hashtext('CSLSRV'), hashtext(server id))`,
   R105-02) is an internal lock in both modes. It uses the two-`int4` key form (`objsubid = 2`
   in `pg_locks`), a key space that PostgreSQL keeps apart from the bigint keys
   (`objsubid = 1`), so it cannot collide with `CSLSINGL`, `CSLLDENG` or `CSLLDMNT`, and no
   query of this ADR, all of which filter `objsubid = 1`, sees it (T2.110 amendment, item 7).
   In `pg_locks` a bigint key appears as
   `classid` = high 32 bits (`0x4353_4C4C`), `objid` = low 32 bits, `objsubid = 1`, and
   `database` = the oid of the database the lock was taken in. `pg_locks` lists the advisory
   locks of **every** database of the server, so every `pg_locks` query that is not filtered by
   `pid = pg_backend_pid()` also filters `database = (SELECT oid FROM pg_database WHERE datname =
   current_database())` (T2.87).
   * **Leader session.** Each instance holds one leader-session connection on the session URL:
     one dedicated `PgConnection`, never a pool connection, and never reconnected while it
     holds a role. Any error or timeout on it demotes first (except a failed `hb` send, a
     `54000` at the commit of a highlight transaction, and a row error of a fenced write;
     Heartbeat and Fencing below, Decision 2; T2.103, amendment item 4) and then closes it;
     only then does the elector open a new session and compete again. No exception covers a
     connection failure, a client-side timeout or an unknown `COMMIT` outcome: those always
     demote and close. The session sets `tcp_keepalives_idle = 10`, `tcp_keepalives_interval = 5`,
     `tcp_keepalives_count = 3` and `tcp_user_timeout = 25000` (all user-settable), then reads
     them back with `SHOW` and logs `warn` if a value is 0 or differs (Unix sockets and some
     platforms ignore them).
   * **Election.** Every 5 s, on the leader session, `SELECT pg_try_advisory_lock($key)` for
     each role it does not hold. Session advisory locks are re-entrant: a retry after a
     client-side timeout would raise the hold count, and one `pg_advisory_unlock` would then not
     release the lock. So the elector never retries a lock call on the same session (a timeout
     is an error: demote and close), and roles are released only by closing the session or by
     `pg_advisory_unlock_all()`.
   * **Release bound, on a direct connection only.** With these settings the server drops a
     silent leader and releases its locks about **25 s** after the last packet it received
     (10 + 3 × 5 s), also when the server had unacknowledged data in flight (`tcp_user_timeout`;
     without it, retransmission rules for about 15 min). The 5 s heartbeat keeps the connection
     from going idle while it is healthy. This bound and the 40 s failover target hold only for
     a **direct TCP connection** to PostgreSQL. Behind a session pooler or a platform TCP proxy
     the settings act on the server-to-proxy socket, and the bound becomes the proxy's own
     client timeout (OS defaults: about 2 h 11 min). Safety is unaffected; liveness (engine,
     maintenance) is. Agent 13 documents a direct session endpoint per platform, or the proxy
     setting that matches.
   * **Heartbeat, lease check and self-demotion.** Every instance, leader or not, runs two
     steps on its leader session every 5 s, each with a 3 s client-side timeout: the lease
     heartbeat `SELECT clock_timestamp()` (its result is the database time of the `hb` send),
     and then the bus heartbeat `hb` of Decision 2 (RE-14). The leader session is therefore
     opened in phase 1, for `hb`, and election is added on it in phase 2.
     * **Only the lease statement decides leadership (RE-19).** The `hb` is sent in its own
       short transaction on the leader session:
       ```sql
       BEGIN;
       SET LOCAL synchronous_commit = off;
       SET LOCAL lock_timeout = '1s';
       SELECT pg_notify('csl_cluster_v1', $hb);
       COMMIT;
       ```
       Any SQL error of that transaction is a failed `hb` send (`54000`, `55P03`, or any other
       error that leaves the session usable): no demotion and no close, and catch-up is
       scheduled (Decision 2); the instance ends the transaction (`ROLLBACK` if it is still
       open) and logs it. Only a connection failure, or the client-side 3 s timeout, demotes.
       With these settings that timeout fires only when the session itself is stuck. This
       replaces the earlier `54000`-only exception.
     * Why `synchronous_commit = off`: a `NOTIFY` assigns a transaction id and writes a commit
       record (review B.4: 40 bytes of WAL; `SELECT clock_timestamp()` writes none), so with the
       default setting the `hb` would wait for the local WAL flush and for synchronous
       standbys, and a WAL or standby stall over 3 s would demote every leader in the cluster
       at once. The `hb` needs no durability. With the setting off its commit waits neither for
       the WAL flush nor for standbys, and the notification is still delivered after the
       commit (B.4). `lock_timeout` bounds the wait for the notify commit lock (measured worst
       `hb` wait under 12 concurrent 2 M-notification floods: 0.34 s).
     * On an error or a timeout of the lease statement, and on a connection failure or a
       client-side timeout of the `hb` transaction, a leader demotes at once: it stops the
       role's tasks, drops its in-memory engines *without* flushing them, closes the session,
       then reconnects and competes again. A non-leader closes and reconnects.
     * **Before every leader action** (every fenced write: a snapshot flush, a stats write, a
       highlight insert; and the start of a maintenance job; T2.110) the leader checks that its
       last successful lease heartbeat is less than 8 s old on the monotonic clock; otherwise
       it demotes. The engine's in-memory tick, feed and publish need no check of their own:
       they reach nothing outside the process except through those fenced writes (T2.110
       amendment, item 8, R105-07). Linux's
       `CLOCK_MONOTONIC` may not advance across a VM pause, so the lease check can miss a pause;
       that is acceptable only because the fence below, not the lease, carries safety.
   * **Overlap is possible; safety does not depend on timing.** Two leaders of one role can
     overlap briefly: a paused or frozen process (a VM pause, a stalled runtime) resumes
     believing it leads, or an operator's `pg_terminate_backend` releases the lock at once while
     the client learns of it only on its next statement, up to about 8 s later. Engine writes
     are therefore fenced, and maintenance jobs are safe to run concurrently (Decision 5).
   * **Fencing.** Every write that is only correct for the current engine leader runs on the
     leader session **and checks in the same statement that its own backend holds the engine
     lock**: snapshot upserts, the engine stats row (Decision 7), and the highlight
     `INSERT … SELECT … ON CONFLICT DO NOTHING` (its `hl` is sent only when a row was inserted).
     The predicate:
     ```sql
     … WHERE EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid()
                       AND classid = x'43534C4C'::bigint::oid AND objid = x'44454E47'::bigint::oid
                       AND objsubid = 1 AND granted)
     ```
     It needs no `database` condition: `pid = pg_backend_pid()` already restricts it to this
     session's own backend, which is connected to this database (T2.87).
     **Statement form (RE-11).** Fenced upserts are written
     `INSERT … SELECT … WHERE <ownership predicate> ON CONFLICT … DO UPDATE …` (batches:
     `INSERT … SELECT … FROM unnest(…) WHERE <ownership predicate> ON CONFLICT …`), and the
     highlight insert `INSERT … SELECT … WHERE <ownership predicate> ON CONFLICT DO NOTHING`.
     Never put the predicate only on `DO UPDATE … WHERE`: that fences the update path but not
     the insert path, so a stale leader would still insert rows for new keys (a snapshot for a
     server not yet saved, or the singleton stats row before it exists).
     Agent 11 verified both forms (review A.4): with the `SELECT … WHERE` form a non-holder
     wrote 0 rows for an existing key and 0 for a new key, the holder 1 and 1, and the holder's
     value survived; with the `DO UPDATE … WHERE` form a non-holder wrote 1 row for a new key.
     A session that was terminated or replaced behind the elector (an accidental pool, a
     reconnect-on-error wrapper, a transaction pooler) turns the fenced write into a no-op
     instead of a silent split brain. A fenced snapshot or
     stats write that affects 0 rows demotes the leader. A highlight insert of 0 rows is a
     replay when the ownership predicate, queried on its own in the same transaction, is true
     (commit without `hl`, keep the role), and an ownership loss when it is false (demote and
     close) (T2.103, amendment item 3). A `54000` at the commit of a fenced
     highlight transaction is not a fencing failure: the transaction is re-run without `hl`
     (Decision 2) and the leader keeps its role. The fence is the ownership predicate; the
     epoch-row alternative of the earlier text is withdrawn, because phase 2a built the
     predicate (T2.103 item 10).
     * **Errors of a fenced write (T2.103, amendment item 4).** A server error of the fenced
       statement itself with SQLSTATE class 22, 23 or 54 is a **row error**: `ROLLBACK` if a
       transaction is open (demote and close if that fails), keep the session and the role,
       skip the row (a highlight is lost, as in `single` mode today; a snapshot batch is
       retried row by row once), log `error` with ids and SQLSTATE but no content, and count
       it. Every other error, a timeout, an unknown `COMMIT` outcome and an ownership loss
       demote and close. A server error that demoted the instance is remembered for 10 min
       (highlight id, or write kind and SQLSTATE), and the same error again on that instance
       is a row error, so a poison row cannot make leadership flap.
     * **Cancel safety on the leader session (T2.103, amendment item 3).** Whenever a
       transaction on the leader session may be left open (client timeout, an error other
       than the commit-time `54000` and a row error whose `ROLLBACK` succeeded, an unknown
       `COMMIT` outcome, the loop's future dropped), the instance demotes and the session is
       closed, never reused. A caller that stops waiting does not cancel the transaction: the
       loop owns the connection.
   * **Maintenance needs no fencing:** every job is safe to run twice at once (Decision 5);
     leadership there only avoids redundant work. Its risk is *no* leader, which Decision 5's
     liveness check covers.
   * **Lock squatting.** Any role that may `CONNECT` can hold a role lock without any grant
     (Security considerations). Each instance records its leader-session pid
     (`pg_backend_pid()`) in its `api_instances` row. The elector logs `error` every 60 s when a
     role lock is held by a backend that is not the leader session of a live `api_instances`
     row (`pg_locks` joined with `pg_stat_activity`; the log names the holder's `usename` and
     `application_name`). The query filters `pg_locks.database` to the current database
     (T2.87), so a role lock held on another database of the same server (another deployment,
     a test database) is not reported. A `single` instance holding the roles (Decision 1) shows
     up there too, which is correct. A row is live when its `last_seen_at` is within 60 s of
     the database clock, as everywhere in this ADR. A holder whose backend started less than
     10 s ago is not reported (a peer that has just won may not have written its pid yet), and
     an instance upserts its row at once when its leader session gets a new pid (T2.103,
     amendment items 5–6).
   * **Engine leader.** In `postgres` mode, ingest no longer calls `sink.process`
     (`telemetry.rs:198,203-219`): it persists, writes the outbox row and sends `in`, and the
     plugin's ack returns after that commit (it no longer waits for the engine; ingest never
     failed on engine errors anyway). The engine leader feeds its engines from `in`
     notifications, runs `tick` and snapshots (`spawn_background`), and publishes finalized
     highlights through `hl`.
     * Events are loaded by outbox `seqs`, with match ids from the rows, and each event is fed
       with its stored `received_at`, as `restore` does (`highlights.rs:321-329`), not with the
       leader's clock, so `max_event_age_ms` keeps its meaning after a delay or a failover.
     * **Gap-free feed from the outbox, per server (RE-22).** The leader keeps a per-server
       watermark `watermark_S` of fed outbox ids.
       * On an `in` for server S with id X it loads S's outbox rows with
         `watermark_S < id ≤ X`, ordered by id, feeds them in that order and sets
         `watermark_S` to X. An `in` at or below the watermark is ignored. One server's ids are
         in commit order, and every lower id of S has committed or rolled back by the time X
         commits (the seq guard's per-server `CSLSRV` lock, Decision 2; T2.110), so the range
         has no gap that a later commit could fill.
       * A lost `in` (overflow, handler error, listener gap) is therefore fed, in order, with
         the server's next batch, about 1–2 s later and well before the engine's frontier
         (wall clock − 7 s), where a replay would mostly be dropped as `Late`.
       * In catch-up (step 4) it loads every row of each server above `watermark_S`. While its
         own `hb` sends fail, the leader runs this feed every 1 s (one indexed query on
         `realtime_outbox (server_id, id)`).
     * On acquiring the role it runs today's `EngineSink::restore` (snapshots, then replay of
       `telemetry_events` received since `taken_at - 120 s`). The restore reads each server's
       highest outbox id in the same snapshot as its `telemetry_events` replay; that is the
       starting `watermark_S`; it is 0 for a server without a snapshot, whose first feed then
       starts at its oldest retained outbox row, bounded by outbox retention (T2.110
       amendment, item 2). It already listens, so batches
       that commit during the restore are queued and fed afterwards from the watermark; the
       engine drops duplicate event ids, as in today's restore. The `telemetry_events` replay
       is used for this restore only, never on catch-up.
     * **Restore replay is not counted (RE-22).** In `postgres` mode events fed by the restore
       do not count into `EngineStats` (`received`, `ignored_clock`, `ignored_stale` and the
       rest); Agent 08 may count them into separate fields instead. The gap-free feed gives
       each outbox row to the engine once per tenure, so live counting stays as today and the
       SEC-307 stats and the alert poller are not inflated. **(T2.110)** The other side of
       this rule: events that arrive while no engine leader exists, for a server restored from
       a snapshot, reach the next leader only through that replay and are never counted. This
       is accepted with a bound of about 45 s of a server's ingest per failover on a direct
       connection (T2.110 amendment, item 11, R105-10).
     * Startup in `postgres` mode does not restore (`main.rs:207-213`); only the leader does.
     * Graceful shutdown: flush snapshots on the leader session (fenced), then
       `pg_advisory_unlock_all()` or close the session, so the next leader takes over within one
       5 s poll.
     * **One engine leader for all game servers.** Engine work is in-memory and small per
       event. Per-server sharding (`pg_try_advisory_lock` per server) is deferred until
       BENCHMARKS.md shows the engine above half a core.
   * **Failover cost.** Crash with a clean TCP close, or a terminated backend: a new leader
     within about 5 s plus the restore time. Silent loss on a direct connection: about 25 s plus
     5 s plus the restore time, target **≤ 40 s** (the tests use this figure). Behind a proxy:
     the proxy's client timeout instead of 25 s. No highlight finalizes during the gap. They
     finalize late, after the restore. A highlight whose window has left the player's replay
     buffer by then (default 150 s, `DEFAULT_REPLAY_BUFFER_SECONDS`) is lost, as with today's
     restarts and deploys.
5. **Maintenance: per-job verdict.** Agent 11 checked every job for two concurrent runs (review
   §4): all are safe, so leadership here avoids redundant work only.

   | Job | Concurrent runs today | Decision (`postgres` mode) |
   |---|---|---|
   | prune: expired access tokens, steam nonces, device requests, families, monitoring credentials | Idempotent `DELETE`s; concurrent runs block on the same rows and the loser deletes nothing. Two large concurrent deletes can deadlock (40P01), which aborts that run until the next interval. | Maintenance leader only. Prune also deletes `realtime_outbox` rows (> 10 min) and `api_instances` rows (unseen > 10 min), in both modes. |
   | prune: ADR-0017 nonce erasure (`maintenance.rs:134-144`) | `FOR UPDATE SKIP LOCKED`: safe. | Leader only, like the rest of prune. |
   | prune: `seqguard::prune` (`seqguard.rs:211`) | Idempotent `DELETE … USING`: safe. | Leader only. |
   | prune: `abort_stale_reservations` (`uploads.rs:478-492`) | `UPDATE … RETURNING` re-checks `state = 'creating'`, and each run resets only the clips it returned: safe. | Leader only. |
   | pending deletions (`account.rs:492-501`) | No claim: every instance selects the same keys and calls the store's `DELETE` for each (idempotent, `NotFound` handled); failures count `attempts` N times. Safe but N × object-store calls. | Leader only (no claim needed then). |
   | retention (`account.rs:574-689`) | `DELETE … IN (SELECT … LIMIT)` batches overlap: wasted work, no harm. The clip `HEAD` loop runs N times over the same clips (N × class-B object-store requests); inserts and deletes are idempotent. | Leader only. |
   | upload reaper (F-77, `uploads.rs:515-575`; default every 3,600 s, `CSL_MAINT_UPLOAD_REAPER_INTERVAL_S`) | One upload per transaction, claimed `FOR UPDATE SKIP LOCKED`; the row lock is held across the provider abort until commit, so a second run skips that row: safe (review A.5, D18-22). | Leader only, with its own `maintenance_runs` row. |
   | sha256 verifier and recheck (`verifier.rs`) | Built for sharing (`SKIP LOCKED` + lease). | **All instances**, unchanged. Operators size `CSL_MAINT_SHA256_CONCURRENCY` knowing N × it reads run at once. |
   | ADR-0017 key-ring tick (`maintenance.rs:392`) | Per process by design. | All instances, own ticker (a long retention run no longer delays it). |
   | Refresh counter log (`maintenance.rs:389`) | Coupled to the prune arm. | All instances: moves to its own ticker (same interval), so non-leaders keep logging. |
   | Highlight tick and snapshots (`highlights.rs:522`) | Unsafe (row 6). | Engine leader only (Decision 4). |

   **Maintenance liveness.** The risk with maintenance is not two leaders but none: a squatter
   on `CSLLDMNT`, or a leader whose job hangs in an object-store call while its heartbeat is
   fine, silently stops GDPR pending deletions and retention (SEC-009), the ADR-0017
   nonce-erasure backstop (`maintenance.rs:134-144`; SECURITY.md requires prune to run while the
   window is on), token, credential and nonce pruning, and the release of stuck uploads' quota
   (F-77). So:
   * The maintenance leader records `last_success_at` per job, cluster-wide, in
     `maintenance_runs (job text PK, last_success_at timestamptz, instance_id uuid)`, and the
     time it acquired the role in its `api_instances` row (`maintenance_since`).
   * A job's age is the time since its `last_success_at`. A job with no row yet (RE-16) has the
     age of the current leader's tenure (`now − maintenance_since`), so it counts as stale once a
     leader has held the role for 3 × the job's interval. A job whose interval is `0` is
     reported as disabled, never as healthy, and is left out of the age.
   * Agent 13 alerts when no instance holds `maintenance` for more than 2 min, and when a job's
     age is more than 3 × its interval (through the health fields of Decision 7). A squatter
     does not count as a holder (RE-16, Decision 7).
   * The elector's squatter check (Decision 4) logs the holder.
6. **ADR-0017: the retry window stays per instance.** The key ring is never shared.
   * A rotation armed on instance A can be replayed only on A. A replay that reaches another
     instance, or straddles a restart or deploy, is reuse with reason `key_unavailable`: the
     family is revoked, which is exactly today's outcome with the window off. With per-request
     balancing a retry returns to A with probability about 1/N, so the window covers about 1/N
     of lost responses. The default stays `CSL_REFRESH_GRACE_S=0`.
   * Recommendation for multi-instance deployments: keep `0` unless the proxy routes by client
     IP. Caddy's `lb_policy client_ip_hash` would do; Agent 13 validates it before documenting
     it. The `key_unavailable` counter (per instance, logged) measures the effect. The
     maintenance leader's `CSL_REFRESH_GRACE_S` decides the prune erasure for every instance, so
     the value must be identical everywhere (row 17).
   * The key-ring tick runs on every instance on its own ticker (Decision 5), so a
     non-leader still erases expired keys within one tick (SECURITY.md "at most 5 s").
   * **Shared key ring: rejected.** Storing epoch keys in PostgreSQL puts them in WAL, PITR,
     replicas and dumps, which RC-1 and D17-01 forbid. Sending them over `NOTIFY` is no better:
     the queue is kept on disk in `pg_notify/`, and any session that can connect may `LISTEN`.
     A key-distribution service is new infrastructure.
   * **Considered and deferred:** storing the arming instance's id on the token row and
     answering a misrouted replay with Fly's `fly-replay` header. It is platform-specific, and
     hosting is undecided.
7. **Health counters become cluster-wide; SEC-307 is preserved.**
   * `api_instances (id uuid PK, started_at, last_seen_at, version, roles text[], job_panics
     bigint, leader_pid int, maintenance_since timestamptz, echo_at timestamptz, config_fp
     bytea, key_check bytea)`, `UNLOGGED`: each instance upserts its row every 15 s (`echo_at`:
     Decision 2, Readiness; `maintenance_since`: Decision 5). In `postgres` mode
     `maintenance_job_panics` (admin and monitor storage views) is the sum over rows seen within
     60 s, which for one instance equals today's value. In `single` mode it is the local
     counter as today. "Live" means seen within 60 s on the database clock everywhere in this
     ADR: the summed counters, the health fields, leader present and the squatter check
     (T2.103, amendment item 6).
   * **Configuration fingerprint.** `config_fp` is SHA-256 over a canonical encoding of the
     security-relevant non-secret settings: proxy trust and header, refresh grace, token TTLs,
     revalidate interval, socket caps, retention, cluster mode. `key_check` is
     `HMAC-SHA256(CSL_SECRET_KEY, "csl-kcv|v1")` truncated to 8 bytes; a MAC over a fixed,
     domain-separated label reveals nothing usable about the key. When either differs from
     another live row, the instance logs `error` every 60 s, naming which one differs, and the
     health fields below show it.
   * **`config_fp` never covers a secret value (RE-17).** An unsalted SHA-256 over a
     low-entropy secret, such as a database password in a URL, would be a dictionary oracle for
     anyone who can read `api_instances`. Secrets are compared only through a keyed check like
     `key_check`. A unit test pins the exact list of fingerprinted settings, so adding one is a
     reviewed change.
   * The engine leader writes `delayed_stats()` (already at least 60 s old) every snapshot tick
     (5 s) into `engine_stats_snapshots (id smallint PK CHECK (id = 1), stats jsonb,
     written_at)`, fenced (Decision 4). On every instance in `postgres` mode, `sink.stats()`
     serves that row, so both telemetry-stats routes give the same answer everywhere.
   * The served data stays at least 60 s old (SEC-307). A newly elected leader writes the empty
     result until its own ring holds data at least 60 s old; it never writes younger counters.
     The upper bound grows from 60–75 s to 60–85 s for a steady poller (T2.110: the row is
     written every 5 s and every instance, the leader included, serves it from a cache read
     every 5 s; T2.110 amendment, item 6), within the ADR-0012a addendum's "thresholds tolerate
     the lag". Events that arrive while no engine leader exists are not counted (T2.110
     amendment, item 11). Before the first row exists the answer is the
     empty result, as before the first snapshot today.
   * **Cluster health fields (RE-7).** Agent 01 adds an optional `cluster` object to
     `StorageAnalytics` and `MonitoringStorageHealth` (additive and optional, ADR-0003; absent
     in `single` mode; aggregate health only, as ADR-0016 requires): live instance count,
     engine leader present, maintenance leader present, the oldest enabled job's age in seconds
     (Decision 5), the number of disabled jobs, engine stats age in seconds,
     `pg_notification_queue_usage()` in parts per million (server-wide: the PostgreSQL
     server's single queue, shared by every database on it, T2.110; an integer, because both
     types derive `Eq`; per mille would be too coarse for the growth alert of RE-9, one step
     being 8 MB of queue) and a configuration-mismatch flag. Agent 13's alerts read these over the
     existing monitor route instead of running SQL from the backup container.
     * **Leader present (RE-16)** means a live `api_instances` row lists the role **and** its
       `leader_pid` holds the role's lock in `pg_locks` (`granted`, and `database` = the
       current database, T2.87). A lock held by a squatter, or a row whose pid does not hold
       the lock, does not count.
     * **Contract (2026-12-07, Agent 01, T2.101).** Built as
       `csl_contracts::api::ClusterHealth`, field `cluster: Option<ClusterHealth>` on both types
       (`skip_serializing_if` absent; `/health` and `/health/ready` are unchanged). Wire names:
       `live_instances` u32, `engine_leader_present` bool, `maintenance_leader_present` bool,
       `oldest_job_age_s` optional u64, `stale_jobs` u32, `disabled_jobs` u32,
       `engine_stats_age_s` optional u64, `notify_queue_ppm` u32, `config_mismatch` bool.
       Choices where the text above is open: (a) **`stale_jobs` is added**, the count of enabled
       jobs whose age exceeds 3 × their own interval (Decision 5 rules): Agent 13's per-job alert
       cannot be computed from the oldest age alone, because the intervals differ per job.
       (b) "Live" is `last_seen_at` within 60 s, as for the summed panics. (c)
       `oldest_job_age_s` is omitted when no enabled job has an age (all disabled, or no row and
       no maintenance leader); a job without an age is not stale. (d) `engine_stats_age_s` is
       the age of `written_at`, not of the counters (which are 60 s older, SEC-307), and is
       omitted when there is no row. (e) The ppm value is rounded up, so a non-empty queue never
       reads 0. (f) `config_mismatch` is cluster-wide: any two live rows differ in `config_fp`
       or `key_check`. (g) The non-optional fields are required inside the object; unknown
       fields are ignored at both levels. All times on the database clock.
   * Refresh counters and `dropped_slow` stay per-instance log lines (they carry the instance
     id).
8. **Deploys.** Run `csl-api migrate` as the release step with `CSL_AUTO_MIGRATE=false`
   (concurrent auto-migration is serialized by sqlx's lock, but a release step fails earlier and
   once). Migrations must be expand/contract across one version, because old and new instances
   overlap during a rolling deploy. A `v` or `k` this build does not know is ignored and counted.
   The backstops (revalidation, catch-up) cover messages from a newer sender. NTP is required on
   every instance: catch-up windows and the security checks of row 18 compare instance clocks.
   Every instance runs the same configuration and `CSL_SECRET_KEY` (row 17).

Failure modes:

| Failure | Effect | Handling |
|---|---|---|
| Listener connection lost, or half-open | Notifications during the gap are lost on that instance | Missing heartbeat echo or any `try_recv` error: reconnect and catch-up within about 15 s (2); readiness 503 15–30 s after detection, only while another instance's bus worked after this one's stopped (RE-10; T2.99), and `Goodbye{server_shutdown}` after 15 s of 503 (T2.99); while the leader session is down too, the pool `hb` detects a half-open listener (`Goodbye` about 50 s after a silent break; T2.103); revalidation (≤ 60 s) backstop. |
| Session endpoint unreachable from one instance while its main URL works (T2.99, R97-03) | Its listener and leader session are down: no notification reaches it, and its `hb` sends fail | Catch-up polls every 5 s (2); readiness 503 once the listener has not listened for 15 s and another instance's bus worked after this one's stopped; `Goodbye{server_shutdown}` after 15 s of 503, so its clients reconnect to a ready instance (2; T2.99, amendment items 1–3). |
| Listener task exits or panics | No delivery on that instance | Supervised restart with catch-up (2). |
| A handler's database read or write fails | That message is not delivered on that instance | Counts as a loss: `t_lost` and catch-up, which retries when the database answers (2, RE-12). |
| Notification flood (any `CONNECT` role) | In-process queue overflows on every instance | Overflow schedules catch-up (at most one per 5 s), no reconnect; `hb` is handled before the queue, so readiness is unaffected (2, RE-10). |
| Cluster-wide bus fault (session endpoint down while the main URL works, full queue) | No instance receives notifications | Readiness stays 200 and logs "cluster bus degraded" (on the instance with the latest echo always, and on every instance when the fault reaches all at the same time; T2.99, amendment item 2); no `Goodbye{server_shutdown}` from an instance that answers 200; failed `hb` sends make every instance poll by catch-up every 5 s; facts committed without their notification are announced by the `hb` flag `c` once a send succeeds (RE-18); revalidation backstop (2, RE-10). |
| A flagged `hb` is late (the sender's leader session is down or the sender is paused as a full-queue incident ends) | Its un-notified facts are older than the receivers' catch-up window | From phase 2 `c` carries the age of the oldest un-announced fact, in database time, and receivers widen the window by it (2; T2.96, amendment item 15); `rf` is also covered by step 1 and revalidation. |
| WAL flush or synchronous-standby stall | Durable commits wait | The `hb` commits with `synchronous_commit = off` and `lock_timeout = '1s'`, and any SQL error there is only a failed send; only the lease statement, a connection failure or the 3 s client timeout demote, so a stall does not demote every leader at once (4, RE-19). |
| Crash between a revocation's commit and its notification | None: `rf` is sent inside the transaction | The origin's own sockets close directly after the commit (2). |
| Listener stalls (process frozen, connection alive), or any session (any role that can `CONNECT`) that `LISTEN`s inside a long transaction | The server-side queue cannot be cleaned up. A `CONNECT`-only role can fill it in minutes (review A.4: about 3·10^5 notifications/s, about 4 min to 8 GB). Once full, every commit that sent a `NOTIFY` fails with `54000`; `pg_notify/` holds about 8 GB of disk at the limit | The fact's transaction is re-run once without notifications, so revocation (including theft detection), quarantine, highlights and ingest still commit; the engine leader keeps its role (2, RE-9); the `hb` flag `c` announces the un-notified facts (RE-18). New instances still start: a `54000` on the startup probe logs `error` and the probe repeats in the background every 60 s (1, RE-20). Receive loop never blocks. Agent 13 alerts at queue usage > 1 % and on any growth for 5 min. Runbook: from half full, PostgreSQL's log names the PID that blocks queue cleanup; terminate it. Size the database volume for the 8 GB `pg_notify/` worst case, or alert on disk. |
| Payload over 7,000 bytes | The encoder refuses | Revocations are chunked; ingest always uses the outbox; a test covers the largest cases. Never truncated. |
| Engine leader crashes | No highlights until the takeover | Lock released on close or after about 25 s (direct connection); new leader restores (≤ 40 s target); late highlights may miss the replay buffer (as on a restart). |
| Engine leader partitioned from PostgreSQL | It cannot write | Demotes within about 8 s (heartbeat, lease check); fenced writes write nothing; the server releases the lock after about 25 s (direct connection). |
| A fenced write fails on one row (owner deleted meanwhile, a value `jsonb` rejects, an oversized index row) | That highlight, or that server's snapshot, is not written | Row error (SQLSTATE class 22, 23 or 54): rolled back, skipped, logged with ids and counted; the leader keeps its role, as `single` mode logs and goes on today. A server error that demoted once is a row error on its second occurrence, so leadership never flaps on a poison row (4; T2.103). |
| Two leaders overlap (paused process, terminated backend) | The stale leader believes it leads | Its fenced writes, including inserts of new keys (`INSERT … SELECT … WHERE`, RE-11), write nothing and a 0-row write demotes it; the lease check demotes it before its next action; maintenance jobs are safe concurrently (4, 5). |
| Leader session replaced behind the elector (pool, reconnect wrapper, transaction pooler) | Writes would run without the lock | The in-statement ownership predicate makes them no-ops (4). |
| Session pooler or platform proxy in front of the leader session | Lock release after a vanished leader takes the proxy's timeout (hours by default) | Direct session endpoint documented per platform (Agent 13); leader-presence alert (5, 7). |
| A role lock held by a non-instance (squatter) or a `single` instance | No engine or no maintenance | Elector logs `error` naming the holder; leader-presence (a squatter does not count, RE-16) and job-success alerts; dedicated role and `REVOKE CONNECT … FROM PUBLIC` (phase-3 prerequisite). |
| A maintenance job hangs while the leader's heartbeat is fine | That job stops | `last_success_at` alert (5). |
| Maintenance leader dies mid-run | The run stops | Jobs are idempotent and bounded; the next leader runs them at its next interval. |
| PostgreSQL down | Everything down (as today) | Re-election and catch-up when it returns; sockets stay open meanwhile (2). |
| Transaction pooler in the session URL | `LISTEN` and session locks silently broken | Startup probe over the main pool fails startup when sent but not received (1; a `54000` on the probe does not, RE-20); fenced writes fail closed (4); the guard's per-tick pid check ends a session moved to another backend (1, T2.87). |
| A `single`-mode instance next to others | Its revocations and batches are not pushed. While it holds `CSLLDENG`, the batches the `postgres` instances receive reach no engine (they no longer call `sink.process`), so those highlights are lost until the mode is fixed (correctness only; review A.2) | Guard lock logs `error` every 60 s (the `postgres`-mode check reads `pg_locks` and never takes the lock, RE-13); it holds the role locks so no second engine starts (1); the engine-leader-present alert fires (7). |
| Configuration or `CSL_SECRET_KEY` differs between instances | Secret decryption, CSRF or proxy trust differ (row 17) | Fingerprint mismatch logs `error` and shows in health (7). |
| Mixed versions during a deploy | Unknown kinds ignored | Counter, backstops, expand/contract migrations (8). |
| Duplicate delivery after catch-up | Repeated `HighlightDetected`, `ClipQuarantined`, `MatchUpdate`, feed events | Desktop drops seen highlight ids; the others are state updates or idempotent in the UI (Agent 07 confirms for `feed_event`). |
| Instance clock skew | Catch-up windows and security-check edges move by the skew | NTP required (8); `t_lost` and the outbox window are in database time (RE-14); 60 s catch-up margin with a processed set covers the `bigint` ms columns written from instance clocks. |

Security considerations:
* **No secrets or token material in payloads, ever.** Payloads carry only `v`, `k`, the message
  id `m`, UUIDs (families, highlights, clips) and an outbox row id; `hb` carries an instance id,
  a counter and the optional catch-up flag `c` (RE-18; from phase 2 an age in whole seconds,
  1..600, T2.96). They never carry tokens, token hashes,
  nonces, MACs, epoch keys or epoch ids, IP addresses, user or server ids, telemetry content or
  round state.
  * Reason: PostgreSQL has no per-channel privileges, payloads pass through the on-disk
    `pg_notify/` queue, and they can appear in server logs (`log_statement`), so they are
    visible to database operators.
  * Family ids are not credentials. Tokens are 256-bit random values stored hashed
    (`crypto.rs:21-28`), and no route accepts a family id as proof of anything.
  * The encoder accepts only the typed enum (no free text), and a test asserts that every
    encoded payload consists of `v`, `k`, `m` and ids (`hb`: an instance id, a counter and
    the optional `c`).
* **The trust boundary is `CONNECT`, which is wider than read access.** Any role that may
  `CONNECT` can `LISTEN` (and see every id, plus the timing of `in` messages and of `hl` messages
  during a live round), `NOTIFY`, and hold any advisory lock, without any grant (Agent 11
  verified this with a role that has only PUBLIC's `CONNECT`). Payloads are therefore hints, and
  every handler re-reads the deciding facts from the tables:
  * A spoofed `rf` closes only sockets whose family the database says is missing, revoked or
    expired. It can never close a live session.
  * A spoofed `hl` or `cq` can only re-send a recent real highlight (≤ 5 min) or quarantine
    notice (≤ 10 min) to its rightful owner (owner from the row, never the payload). From
    task 21 a spoofed `hl` reaches only the owner's connections that have not had that
    highlight from this instance (delivered-here set; T2.99, amendment item 5).
  * A spoofed `in` can only repeat the ADR-0012 views of a batch at most 10 min old (RE-15);
    the processed set and the engine leader's per-server watermark keep it from re-feeding the
    engine.
  * A spoofed `hb` echo arrives only over a working listener, so it cannot hide a dead one.
  * A spoofed `hb` with `c` is equivalent to a spoofed overflow: at most one catch-up per 5 s
    per instance (RE-18). From phase 2 a spoofed `c = 600` widens that run to the outbox
    lifetime: one index range over at most 10 min of outbox ids (processed rows are not
    reloaded) and re-sends of the last 5 min of highlights to their owners, which the desktop
    drops (T2.96, amendment item 15). From task 21 those re-sends go only to connections that
    have not had the highlight from this instance (T2.99, amendment item 5).
  * A flood costs each instance with sockets one read per `in`, `hl` or `cq`; queue overflow
    triggers at most one catch-up per 5 s and never a reconnect or a readiness change, because
    `hb` is handled before the queue (RE-10).
  * Pinning the queue (a `LISTEN` inside a long transaction) and flooding it fills the
    notification queue in minutes (review A.4). That is non-fatal for the facts: every
    `NOTIFY`-carrying transaction is re-run without notifications on `54000` (Decision 2,
    RE-9).

  The worst a connected attacker achieves is extra reads and repeated messages, the timing
  metadata above, holding an advisory lock forever (no engine or no maintenance leader; the
  elector logs the holder and Agent 13's alerts fire), or filling the notification queue
  (Decision 2 makes this non-fatal for the facts; the bus is down, and instances fall back to
  catch-up polling and revalidation, until the pinning session is terminated).
* **Phase-3 prerequisite (not only a runbook item):** the API uses a dedicated database role;
  `REVOKE CONNECT ON DATABASE … FROM PUBLIC`; and every other role that can connect (backup,
  monitoring, a `pg_monitor` role for queue checks) is listed in the runbook and trusted at the
  database-read level. Agent 13 documents it with a query that lists the roles able to connect.
* **ADR-0012/0012a unchanged:** recipient views are computed by the delivering instance from the
  database, as today, and no payload *content* holds live-round information. The *existence and
  timing* of messages does: an `hl` says that some player's highlight was just finalized, which
  the desktop withholds until `RoundEnded` (ADR-0012), and `in` timing follows event activity at
  the plugin's 2 s flush resolution. Payloads name no user or server (RE-1), so a listener learns
  only aggregate timing. Roles with `SELECT` on `highlights`, `telemetry_events` or
  `game_servers.last_seen_at` already see more; the phase-3 prerequisite limits who can listen.
* **ADR-0017 unchanged:** key material never leaves the process (6).
* **SEC-307 unchanged:** stats served are at least 60 s old, also right after a failover (7).
* **ADR-0016 unchanged:** monitoring routes, credential and audit are unchanged. Only the limit
  multiplies (3), as ADR-0016 already states. The new health fields are aggregate only (7).
* **Revocation:** the bound is stated in Decision 2 ("Revocation bound").
* **Clocks and configuration:** security checks compare instance wall clocks (row 18, NTP
  required) and rely on identical configuration and `CSL_SECRET_KEY` (row 17, fingerprint).
  `config_fp` covers no secret value; secrets are compared only through the keyed `key_check`
  (7, RE-17).
* **Outbox rows** reference events already stored in `telemetry_events` (same retention) and
  live 10 min.
* **No new credentials.** The session URL uses the same role and secret store as
  `CSL_DATABASE_URL`.

Performance budget (targets; Agent 10 measures them and records the method in BENCHMARKS.md
before multi-instance is documented as supported; nothing here is a measured claim):
* Notifications: at most 100/s sustained (expected peak: 16 servers × 1 batch/s plus a few
  highlights/min, plus N/5 heartbeats/s; a pool `hb` replaces a leader-session `hb` that is
  not sent, so it adds nothing, T2.103); payloads typically under 200 bytes. Commits that
  `NOTIFY` are serialized by PostgreSQL, so measure ingest throughput at 2× the expected peak.
  Disk: the notification queue can grow to 8 GB in `pg_notify/` while a session pins it
  (Failure modes); the database volume is sized for it or alerted on.
* Ingest: one extra `INSERT` (outbox) and one `pg_notify` per batch; p99 ack latency grows at
  most 10 % over `single` mode. Both modes also take the seq guard's per-server `CSLSRV`
  transaction lock, one statement per batch (T2.110, R105-02); Agent 10 measures ingest with
  it.
* Fan-out: per batch and instance *with local sockets*: one outbox read plus one primary-key
  event read, plus today's `publish_inner` queries; one primary-key read per `hl` and `cq`.
  Instances without sockets read nothing.
* Catch-up while the bus is down (every 5 s per instance): step 2 reads the window's ids
  through `realtime_outbox (created_at)` and loads only new rows, step 3 uses the partial
  `highlights (created_at)` index (RE-23), and the engine leader's outbox feed is one indexed
  query per second (RE-22). Agent 11's estimate for N = 3 without these (review B.2 b) was
  already under 10 % of ingest's statements.
* Latency: cross-instance `Goodbye{session_revoked}` p99 ≤ 1 s (the F-31 bound);
  `HighlightDetected` adds at most 300 ms p99 over `single` mode (two notification hops);
  engine failover ≤ 40 s on a direct connection.
* Connections: N × (`CSL_DB_MAX_CONNECTIONS` (20) + 2) in `postgres` mode (listener and leader
  session; the guard check uses the leader session), which must fit PostgreSQL's
  `max_connections` with reserve (N = 3: 66 of the default 100). `single` mode: one more for
  the guard. The listener's private one-connection pool is the listener connection, the
  probes use the main pool, and the phase-0 guard is not started in `postgres` mode (R94-07;
  T2.96, amendment item 16).

Migration and rollout:
* **Phase 0, `single` unchanged.**
  * One forward-only migration adds `realtime_outbox` (with indexes on `(created_at)` and
    `(server_id, id)`), `api_instances`, `engine_stats_snapshots` and `maintenance_runs`;
    `single` mode never writes them (prune deletes stale outbox and instance rows in both
    modes). It also adds the partial index `highlights (created_at) WHERE status IN
    ('detected','delivered')` (RE-23), the only change `single` mode sees (one more index to
    maintain on highlight writes, a few per minute).
  * Add `CSL_CLUSTER_MODE`, `CSL_DATABASE_SESSION_URL` and their startup errors, the guard lock
    (with the role locks in `single` mode), and the separate key-ring and refresh-counter
    tickers.
* **Phase 1, transport.** Bus with the `54000` re-run, listener with heartbeat and supervision,
  catch-up and readiness behind `postgres` mode, for `rf`, `hl`, `cq`, `in` and `hb`. The
  leader-session connection is opened here to carry `hb` (RE-14); election uses it in phase 2.
  Phase 1 has the `hl` handler and catch-up step 3 but no `hl` producer: `run_highlights` and
  the direct `HighlightDetected` delivery stay as they are until the engine leader (tasks
  13–14), and phase 2 lifts the `serve` refusal of `postgres` only together with them (T2.96,
  amendment item 14). Phase 1 also writes the minimal `api_instances` row for readiness
  (amendment item 10).
* **Phase 2, singleton roles.** Leader session and election, fencing, lease check, engine
  leader, maintenance leader with `last_success_at`, the cluster-wide counters, the
  configuration fingerprint and the cluster health fields.
* **Phase 3, supported.** All of:
  * The two-instance test suite is green in CI, including the frozen-listener test, the
    leader-overlap test, the full-queue (`54000`) test and the flood and all-listeners-blocked
    readiness tests.
  * Agent 10 has measured the budget, and Agent 11 has reviewed the phase 1 and 2
    implementations against review §12 (items 1–16, with the A.8 and B.8 additions).
  * The RC-5 deployment prerequisites are documented: dedicated role, `REVOKE CONNECT … FROM
    PUBLIC`, the list of roles that can connect, and a direct session endpoint per platform.
  * The leader-presence, job-success, queue-usage and disk alerts are live, and the runbook has
    the full-queue step.
  * Then the deploy docs allow N = 2 (Fly two machines; compose two `api` replicas only after
    Agent 13 validates Caddy with several upstreams). N = 3 is allowed after a load test at N = 3.
* **Mode switch at N = 1** in both directions (Decision 1).
* **Rollback:** scale to one instance and set `single`. The new tables are ignored, and prune
  clears the outbox and instance rows; no data migration is needed.
* **Until phase 3:** the deploy files keep "exactly ONE machine".

Alternatives:
* **Redis pub/sub and a Redis limiter:** rejected for now (2, 3).
* **Shared PostgreSQL rate-limit table:** rejected for now (3).
* **Polling the outbox instead of `NOTIFY`:** rejected. Every instance would poll several times
  per second even when idle, and latency would equal the poll interval. Polling stays as
  catch-up only.
* **Sticky routing per user instead of fan-out:** does not work. Events originate on whichever
  instance received the game server's batch or ran the job, not on the user's instance.
* **Per-instance engines with telemetry routed by server:** rejected. It needs load-balancer
  routing on a request header, which neither Caddy's current config nor the Fly example has. The
  engine leader needs none.
* **Logical decoding (`wal2json`) as the bus:** rejected. It needs replication slots and
  privileges, and a stalled slot retains WAL.
* **Shared ADR-0017 key ring:** rejected (6).
* **Fencing by timing alone ("demotion before release"):** rejected after review. A paused
  process cannot demote, and a terminated backend releases at once (4).

Consequences:
* No breaking wire or contract change, `PROTOCOL_VERSION` unchanged. The only contract change is
  the optional `cluster` health object (7), additive under ADR-0003. The default `single` mode
  keeps today's behaviour; its only additions are one idle connection for the guard lock and
  the seq guard's `CSLSRV` lock statement per ingest batch (T2.110 amendment, item 7).
* In `postgres` mode:
  * Revocations, highlights, quarantine notices and the match fan-out reach every instance, with
    the revocation bound of Decision 2.
  * At most one engine writes (fenced), and one maintenance loop runs.
  * Monitoring counters are cluster-wide, and leader and job liveness are visible.
  * `CSL_WS_REVALIDATE_S` is capped at 60.
* Rate limits and socket caps are N × per client; the table in 3 is the accepted bound for
  N ≤ 3.
* The ADR-0017 window covers about 1/N of lost responses.
* Highlights arrive later during an engine failover.
* Each instance holds two more database connections.
* Deploying N > 1 requires a dedicated database role and `CONNECT` revoked from `PUBLIC`.
* F-08d is resolved by this design once phases 0–3 are done.
* API.md (Agent 01) is updated with the implementation: the "process-local (F-08d)" notes on
  realtime limits, revocation push and telemetry stats, and the `cluster` health object.

**Implementation tasks.** Each task is one small change with its own tests. Agent 11 reviews the
phase 1 and phase 2 PRs against the review's §12 checklist, items 1–16 (A.8 adds 8–11, B.8 adds
12–16).

The full-queue tests (RE-9) use a test-only deferred constraint trigger that raises SQLSTATE
`54000` (or, for the RE-19 tests, `55P03`) at commit. The bus's test hook arms it by writing a
row to a test-only table, only in transactions that carry a notification, so the re-run without
notifications commits. Because the `hb` is an explicit transaction (RE-19), the hook can also arm
it there; whether it does is chosen per test. It exists only in the test harness, never in a
migration.

*Agent 08 (backend):*
1. Config (1): `CSL_CLUSTER_MODE`, `CSL_DATABASE_SESSION_URL`, and the startup errors (unknown
   mode; `postgres` with the memory store; `postgres` with `CSL_WS_REVALIDATE_S > 60`). Tests:
   parsing; each startup error; `single` still accepts `CSL_WS_REVALIDATE_S=3600`.
2. Guard in `single` mode (1): a dedicated `PgConnection`, started only from `serve`, holding
   `CSLSINGL` and trying `CSLLDENG`/`CSLLDMNT` every 60 s; connection failure logs `warn` with
   backoff; a `SELECT pg_backend_pid()` liveness check against the session's pid on every tick
   (T2.87). Tests: a second `single` guard on the same database logs `error` and gets no role
   lock; `build_state` takes no lock; a dropped guard connection does not affect serving and,
   with every lock held, is noticed at the next tick and the locks are taken again after the
   reconnect; a `single` instance on another database of the same server is not a conflict
   (done in T2.86).
3. Migration `…_adr0018_cluster.sql` with the four tables (2, 5, 7; `api_instances` with
   `echo_at` and `maintenance_since`; `realtime_outbox` with indexes on `(created_at)` and
   `(server_id, id)`, RE-22, RE-23), the partial index `highlights (created_at) WHERE status
   IN ('detected','delivered')` (RE-23), and prune of `realtime_outbox` and `api_instances` in
   both modes. Tests: `single` mode leaves the tables empty after the existing suite; prune
   deletes rows older than 10 min; `EXPLAIN` of catch-up steps 2 and 3 uses the new indexes.
4. `cluster::bus`: the typed message enum with `m`, encoder and decoder (7,000-byte cap, `v`
   check, unknown kinds ignored and counted), `rf` chunking, a `LocalBus`/`PgBus` split so
   `single` mode keeps the direct hub calls, and the commit helper for every
   `NOTIFY`-carrying transaction (RE-9): on SQLSTATE `54000` at commit it re-runs the
   transaction body once on the same connection without notifications, logs `error` and counts
   it, and sets the RE-18 flag after the re-run commits. Tests: cap; 1,000 families chunk into
   notifications of ≤ 150 ids and ≤ 7,000 bytes; every payload contains only `v`, `k`, `m` and
   ids (`hb`: `i`, `n` and the optional `c`); with the test trigger the helper commits on the
   re-run, sends nothing and sets the flag; any other error is returned unchanged and not
   re-run.
5. `cluster::listener`, connection and loop: `PgListener` on the session URL with the TCP
   settings; the startup probe sent over the main pool; a `try_recv` loop in which `Ok(None)`
   and every `Err` are a loss (drop, reconnect, catch-up); `hb` decoded and recorded inline in
   the receive loop, before any queue (RE-10); bounded queues (priority revocations, FIFO for
   the rest) whose overflow sets `t_lost` and schedules catch-up **without** reconnecting.
   A `54000` on the startup probe logs `error`, lets the instance start and repeats the probe
   in the background every 60 s (RE-20). Tests: `pg_terminate_backend` on the listener's pid
   (`Err` 57P01) leads to reconnect and catch-up and the task keeps running; the probe fails
   startup when notifications do not arrive; with the test trigger armed on the probe, startup
   succeeds and logs the error, and the background probe passes once the trigger is disarmed;
   an overflow runs catch-up and keeps the same listener connection.
6. Listener heartbeat, supervision and readiness (RE-10, RE-14): the leader-session connection
   (Decision 4, opened in this phase) runs `SELECT clock_timestamp()` and then the `hb`
   transaction (`synchronous_commit = off`, `lock_timeout = '1s'`, RE-19) every 5 s; any SQL
   error of that transaction is a failed send (catch-up, no close); the `c` flag carried until
   a flagged `hb` is sent successfully, and catch-up on decoding `c`, own `hb` included
   (RE-18); loss on no echo within 10 s for a send that succeeded; `t_lost` and `echo_at` in
   database time; the task restarted with catch-up if it exits or panics; readiness 503 only
   under conditions 1 and 2 of Decision 2, back to 200 when condition 2 is false or an own
   echo has arrived and condition 1 no longer holds (T2.103: catch-up is not a readiness
   input). Tests: the flag stays set after a failed flagged send and after a
   re-run that commits while a flagged send is in flight, and clears after a successful one;
   an instance whose own sends succeed runs catch-up on another instance's `hb` with `c`; a
   listener behind a TCP relay that stops forwarding is detected within 15 s and readiness
   turns 503 within 30 s while the other instance is healthy (condition 2 as amended, T2.99);
   with no healthy other instance it stays 200
   and logs "cluster bus degraded"; readiness stays 503 until an own echo arrives (T2.103); an
   injected panic restarts the task and runs catch-up; a saturated main pool does not affect
   the echo.
7. Catch-up (2): on the FIFO task, at most one run per 5 s; each loss captures `t_lost`,
   merged losses keep the earliest, a failed run keeps it for the retry and echoes never move
   it; each run reads its start `S` in database time before step 1, and `t_lost` advances to
   `S` only after every step succeeded (RE-21); step 1 with the fail-closed predicate; step 2
   with the 60 s margin and a 10 min processed set, selecting ids first and loading only new
   rows (RE-23), its cutoff a bound parameter, never an inline `clock_timestamp()` (T2.87;
   test: `EXPLAIN` of the statement as sent, with the cutoff bound, uses
   `realtime_outbox_created_idx`); step 3 over `detected` and `delivered` rows within 5 min,
   compared in `bigint` ms (RE-14); a handler's database error, a failed `hb` send and an `hb` with `c` schedule
   catch-up (RE-12, RE-18). Tests: a handler error during a 90 s database outage while echoes
   keep arriving still delivers the lost `hl` and `in` rows on the retry; a run whose step 3
   fails leaves `t_lost` unchanged; a family row deleted during the gap closes the socket; an
   outbox row committed during the gap is processed once; a highlight delivered by another
   instance is delivered to the local socket; two losses within 1 s give one run; during a 60 s
   outage of `hb` sends the outbox window does not grow beyond one run interval plus the
   margin.
8. Revocation via `rf` (row 4 call sites): the notification inside the revoking transaction
   (chunked) through the task 4 commit helper, the direct local `hub.revoke_families` after
   the commit, and the fail-closed handler. Tests: a raw `NOTIFY` for a live family closes
   nothing; an `rf` for a family whose row is gone closes the socket; a rolled-back revocation
   sends nothing; the origin's own sockets close with its listener stopped; with the test
   trigger, logout, `revoke_user_families` and the refresh-reuse revocation all commit (the
   family is revoked) and the origin's sockets close; an `rf` handled while the pool is failing
   closes the socket by catch-up once the pool recovers, before the next revalidation (RE-12).
9. `cq` inside the verifier's quarantine transaction through the task 4 commit helper, and the
   `hl` and `cq` handlers (owner from the row, age horizons as `$now_ms − 300000` and
   `$now_ms − 600000`, RE-14). Tests: a forged `hl` for another user's highlight reaches only
   its owner; `hl` older than 5 min and `cq` older than 10 min are ignored; a rolled-back
   quarantine sends nothing; with the test trigger the quarantine commits (object deleted, key
   in the quarantine list).
10. Ingest outbox and `in` (2): the outbox row as the last statement after the seq-guard lock,
    with `clock_timestamp()`, through the task 4 commit helper; `in` carries only `o`; the
    handler runs `publish_inner` on the local hub, skips processed ids and, outside catch-up,
    ignores outbox rows older than 10 min (RE-15). Tests: the golden sequence of messages per
    socket is identical in `single` and `postgres` mode for a scripted match; concurrent
    batches of one server get outbox ids in commit order, also across a secret rotation
    (`CSLSRV`, T2.110; R105-02's test); a repeated `in` is processed once; an
    `in` for an 11 min old row is ignored; with the test trigger the batch commits and the plugin
    gets its ack.
11. `cluster::leader`, election (4): a dedicated leader `PgConnection`, never reconnected while
    holding a role; keepalive settings and `tcp_user_timeout` checked with `SHOW`; 5 s
    `pg_try_advisory_lock` without retry on the same session; release by close or
    `pg_advisory_unlock_all()`; the pid recorded in `api_instances`; the `CSLSINGL` check every
    60 s as a read-only `pg_locks` existence check that never takes the lock (RE-13), filtered
    to the current database (T2.87; reuse `cluster::single_instance_live`); a `watch` of roles;
    the four TCP options also on the `single`-mode guard (T2.87). **Connection budget (R94-07;
    T2.96):** in `postgres` mode `serve` does not start the phase-0 `Guard`; the `CSLSINGL`
    check runs on the leader session at startup and every 60 s, so an instance holds at most
    `CSL_DB_MAX_CONNECTIONS` + 2 connections (pool, listener, leader session). Tests: two
    electors give one leader per role; a `postgres`-mode `serve` opens no guard connection
    (`pg_stat_activity` shows only pool connections, the listener and the leader session,
    T2.96); killing the leader's session moves the role within 40 s; a lock taken twice is
    released by `pg_advisory_unlock_all()`; a `SHOW` mismatch logs `warn`, on the leader
    session and on the `single` guard; two `postgres` instances checking `CSLSINGL` at the same
    moment (repeated many times) never log the guard `error`.
12. Heartbeat, lease check and squatter check (4): the 5 s/3 s lease heartbeat
    (`SELECT clock_timestamp()`); demote then close on any error or timeout of the lease
    statement, and on a connection failure or the 3 s client timeout of the `hb` transaction;
    any SQL error of the `hb` transaction is only a failed send (RE-19); a lease check (< 8 s
    since the last lease heartbeat, monotonic clock) before every fenced write and every
    maintenance job start, not in the engine's in-memory tick (T2.110, R105-07); the `error`
    log for a role lock held by a backend that is not a live instance's leader session (live:
    seen within 60 s; holders whose backend is younger than 10 s spared; the own row upserted
    at once on a new leader pid; T2.103, amendment items 5–6); the pool `hb` while the leader
    session is down (T2.103, amendment item 1). Tests: with the heartbeat stalled for 9 s
    (injected clock), the next action demotes instead of running; a foreign session holding
    `CSLLDMNT` is logged with its `usename`, and one holding it on another database of the
    same server is not (T2.87); a `55P03` and a `54000` in the `hb` transaction keep the roles
    and the session; `SHOW synchronous_commit` inside the `hb` transaction reads `off`.
13. Fenced writes (4): the ownership predicate on snapshot upserts, the stats row and the
    highlight insert (`hl` only when a row was inserted), each written
    `INSERT … SELECT … WHERE <predicate> ON CONFLICT …` (batches over `unnest`), never with the
    predicate only on `DO UPDATE … WHERE` (RE-11); the highlight transaction on the leader
    session with the task 4 helper's policy (re-run only on a commit-time `54000` of an
    attempt that sent `hl`, flag after commit, session closed whenever a transaction may be
    left open; a 0-row insert is a replay or an ownership loss by the predicate queried on its
    own; T2.103, amendment item 3); a 0-row snapshot or stats write demotes; row errors (class
    22, 23 or 54) are rolled back, skipped, logged and counted without demoting, a snapshot
    batch is retried row by row, and a demoting server error seen again on the same key is a
    row error (T2.103, amendment item 4). Tests: the same statement from a
    non-holder session writes 0 rows, for snapshots and for the stats row, both for an
    **existing key and for a new key** (the stats row before it first exists); after
    `pg_terminate_backend` of the leader session, the old leader's next fenced write writes
    nothing, before it demotes; with the test trigger the highlight row commits without `hl`
    and the engine leader keeps its role. From T2.103: a highlight whose `user_id` no longer
    exists (`23503`) is skipped and counted, the role and the session are kept, and the next
    highlight is inserted; a `54000` raised by the insert is not re-run; one bad snapshot row
    does not stop the other servers' snapshots; the same injected `XX000` twice for one
    highlight id demotes once, then skips; a client timeout injected inside the highlight
    transaction demotes, leaves no backend `idle in transaction`, and the role moves; a 0-row
    replay keeps the role.
14. Engine leader (4): ingest stops calling `sink.process` in `postgres` mode; the leader feeds
    gap-free from the outbox per server (`watermark_S < id ≤ X`, in id order) with each event's
    stored `received_at` and its match id from `event_matches` (T2.96), restores on
    acquisition (starting watermarks read in the restore's snapshot), feeds above the
    watermarks in catch-up and every 1 s while its `hb` sends fail, keeps the restore replay
    out of `EngineStats` (RE-22), and writes the stats row;
    non-leaders' `sink.stats()` reads the row. Tests: SEC-307, the stats row never holds
    counters younger than 60 s, and a newly elected leader writes the empty result until its
    ring ages; a delayed feed still detects with `max_event_age_ms` measured from
    `received_at`; a dropped `in` for server S is fed, in order, with S's next batch; a rolled
    back batch of S leaves no gap; a restore leaves the `EngineStats` counters unchanged.
15. Maintenance split (5): the four jobs (prune, pending deletions, retention, the F-77 upload
    reaper) run only under `CSLLDMNT`, with a lease check before each job; `last_success_at`
    per job in `maintenance_runs`; `maintenance_since` in `api_instances`; the verifier runs
    everywhere; the key tick and the refresh-counter log get their own tickers. Tests: on an
    instance that is not the maintenance leader, the key ring still erases expired keys within
    one tick; `last_success_at` advances only on success; the jobs do not run on a
    non-leader; two concurrent reaper runs reap each stuck upload once.
16. `api_instances` heartbeat and cluster health (7): the 15 s upsert with `echo_at` (phase 1
    already writes a minimal row; this task extends that upsert and adds no second writer,
    T2.96), the summed `maintenance_job_panics`, `config_fp`/`key_check` with the mismatch
    `error` every 60 s, and the values of the `cluster` health object: leader present only when
    a live row lists the role and its `leader_pid` holds the lock (RE-16), job ages with the
    missing-row and disabled-job rules of Decision 5, queue usage in parts per million. Tests:
    the summed counter; a different `CSL_TRUSTED_PROXIES` or `CSL_SECRET_KEY` on a second state
    logs the mismatch and names which one; a unit test pins the list of fingerprinted settings
    and that none is a secret (RE-17); a squatter on `CSLLDENG` gives "engine leader present"
    false; a job without a row is stale after 3 × its interval of leader tenure; a job with
    interval `0` is reported disabled.
17. Listener outage (2, RE-6 in part, condition from RE-10): `Goodbye{server_shutdown}` once
    after 30 s of listener failure while the pool answers and another live instance's
    `echo_at` is less than 30 s old. Tests: closed in that case; not closed when the database is
    unreachable, when no other instance is live, or when every instance's listener is down.
    Amended by task 20 (T2.99): the `Goodbye` follows 15 s of readiness 503, and an outage
    ends only at an echo.
18. Module docs in `hub.rs`, `ratelimit.rs`, `realtime.rs` and `highlights.rs`, and README
    "Operations notes". Send API.md wording requests to Agent 01.
19. Catch-up age in `c` (phase 2; T2.96, amendment item 15; needs R94-09 from phase 1). Sender:
    when the RE-18 flag goes from clear to set, record as anchor the database time of the last
    successful lease statement (unknown if there is none); keep it while the flag stays set;
    each flagged `hb` carries `c = min(600, max(1, ⌈T_L − anchor⌉))` seconds, `T_L` being the
    database time of the lease statement before that `hb`, or `600` with an unknown anchor.
    Receiver: an `hb` with `c ≥ 1` reports a loss that captures `t_lost − min(c, 600)` seconds.
    Tests: with the leader session of A blocked for 90 s (relay) after a `54000` re-run of an
    `in` and an `hl` on A, while B's echoes keep arriving, B delivers both once A's flagged
    `hb` arrives, and that `hb` carries `c ≥ 90`, computed from database times only (no
    monotonic clock is read for it); an unknown anchor sends `600`; a spoofed `c = 600000` is
    clamped and the run reloads no processed outbox row; a phase-1 decoder (`c ≥ 1` as a flag)
    reads every new `c` as set.
20. Readiness and the listener outage (a phase-1 follow-up, due with phase 2 and before phase 3
    at the latest; T2.99, amendment items 1–3; R97-03, R97-04). Condition 1(b): the listener
    has not been listening for more than 15 s without interruption. Condition 1(a)'s clock
    (the first successful send still awaiting its echo) is reset only by an echo. Condition 2:
    another live instance's `echo_at` is less than 30 s old **and** at least 10 s later than
    the own in-memory `echo_at` (a bound parameter; any fresh peer if the instance has none),
    with the 10 s lead a `ClusterConfig` field. The same condition 2 is used by the latch and
    the outage rule. The outage `Goodbye` goes out once per outage, after `/health/ready` has
    answered 503 at every 1 s poll for at least 15 s, while the main pool answers. An outage
    begins when condition 1 first holds and ends only when an own echo arrives. The "cluster
    bus degraded" log covers 1(b) too. Tests (windows scaled as in the phase-1 suites):
    * A's session URL through a relay that stops (listener and leader session down), its main
      URL direct, B healthy: the pool `hb` detects A's half-open listener, A answers 503 about
      35 s (scaled) after the cut (T2.103, amendment item 1), sends the `Goodbye` once, only
      after at least 15 s (scaled) of 503, and after the relay resumes returns to 200 at its
      first own echo (T2.103, amendment item 2);
    * the same cut for every instance at once: every instance answers 200 at every poll for
      twice the outage delay, and none sends the `Goodbye`; the cuts staggered (A's earlier
      than B's by more than the lead): at least one instance answers 200 at every poll;
    * a listener that reconnects through the relay (`LISTEN` succeeds) but never echoes,
      repeatedly: one `Goodbye`, not reset by the reconnects; an echo then ends the outage,
      and a later outage sends one again;
    * only the leader session down (listener up): 200 and no `Goodbye`;
    * a unit test over generated `echo_at` sets, including stored values that lag the
      in-memory ones: condition 2 is false on the instance with the latest in-memory value;
    * `no_goodbye_when_every_instances_listener_is_down` passes without its shortened peer
      window.
21. Delivered-here set for highlights (phase 2, before phase 3 at the latest; T2.99, amendment
    item 5; R97-05, R94-11). Pairs (highlight id, local connection id), added when the `hl`
    handler or catch-up step 3 hands `HighlightDetected` to a connection and the hub accepts
    it; both paths send only to the owner's connections without a pair and run the
    `delivered` update only when they sent; entries are dropped after 6 min and when their
    connection closes. Tests: during a listener-only outage of A spanning about 12 catch-up
    runs, a highlight of a user with a socket on A, committed at its start, reaches that socket
    exactly once, and the `delivered` update runs once; a second socket of the same user that
    connects on A after the delivery gets it once from the next run; a spoofed `hl`, and a
    spoofed `hb` with `c = 600`, send nothing to a connection that already has the highlight;
    entries older than 6 min are dropped (injected clock), and closing a connection drops its
    entries.

*Agent 13 (deploy):*
1. `env.example` and `check-env-reference.sh`: the two new variables, and the note that
   `CSL_WS_REVALIDATE_S` must be ≤ 60 in `postgres` mode.
2. An `infra/deploy/README.md` section "Running more than one instance":
   * every instance in `postgres` mode, with identical configuration and `CSL_SECRET_KEY`;
   * switch the mode at N = 1 (rollout and rollback order);
   * a session URL that is a direct TCP connection, or a session-mode pooler, never transaction
     mode; for Fly Postgres (flycast), Neon and Supabase, the direct session endpoint, or the
     proxy's client-timeout setting that matches the 25 s bound;
   * `max_connections` sizing;
   * `csl-api migrate` as the release step with `CSL_AUTO_MIGRATE=false`, and expand/contract
     migrations;
   * NTP, for catch-up and for the security checks (row 18);
   * ADR-0017 guidance (6);
   * N multiplies the audit rows of failure paths not throttled in the database;
   * a full notification queue (RE-9): from half full PostgreSQL logs a warning naming the PID
     that blocks queue cleanup; terminate that backend (`pg_terminate_backend`) and check that
     queue usage falls; the facts keep committing meanwhile, but cross-instance delivery runs
     on catch-up and revalidation only; new instances start without the probe and log
     "notification queue full; startup probe skipped" (RE-20);
   * size the database volume for the 8 GB `pg_notify/` worst case, or alert on free disk;
   * with N > 1 the load balancer checks `/health/ready` at most every 10 s (Caddy
     `health_uri` and `health_interval`; the Fly `http_service` check `interval`), because
     the listener-outage `Goodbye` waits only 15 s of 503 (T2.99, amendment item 3);
   * rollback.
3. Phase-3 prerequisite (RC-5): a dedicated API role, `REVOKE CONNECT ON DATABASE … FROM
   PUBLIC`, and the list of other roles that can connect (backup, monitoring), with a query
   that lists them. Check: run that query against the TESTING.md database before and after the
   `REVOKE` and record that `PUBLIC` no longer appears.
4. Fly and compose, after phase 3 only:
   * `fly.toml.example`: two machines and `kill_timeout` ≥ 30 s for the snapshot flush and
     unlock.
   * Compose: validate Caddy with several `api` upstreams (and `client_ip_hash` if offered for
     6) before documenting it.
5. Alerting from the `cluster` health fields (7): no engine leader or engine stats older than
   2 min; no maintenance leader for more than 2 min (a squatter does not count); a job's age
   above 3 × its interval (a job without a row counts from the leader's tenure); notification
   queue usage above 1 % (10,000 ppm), and any growth of queue usage sustained for 5 min;
   configuration mismatch; database volume free disk below the 8 GB `pg_notify/` worst case
   (unless the volume is sized for it). Also report disabled jobs, which are not healthy.

*Agent 12 (QA):* a two-instance harness: two `AppState`s served on two ports in one test process
(or two `csl-api` processes), `postgres` mode, **one PostgreSQL database** (TESTING.md URL), a
helper to open a socket on a chosen instance, and a small TCP relay that can stop forwarding.
Tests:
1. Revocation: a socket on B; logout, refresh reuse, a role change and account deletion
   (`DELETE /v1/me`) on A each produce `Goodbye{session_revoked}` on B within 1 s; A's own
   sockets close with A's listener stopped.
2. Highlight: telemetry posted to A for a player connected to B. B delivers `HighlightDetected`
   once; the row is `delivered`; exactly one highlight row exists, also after a forced engine
   failover and replay.
3. ADR-0012: a match whose batches alternate between A and B. Sockets on both instances receive
   the same sequence: no mid-round feed, and each round's dump before its `RoundEnded`.
4. Leadership: exactly one engine leader and one maintenance leader. Terminating the leader's
   backend moves the roles within 40 s, and the old leader's next fenced write writes nothing,
   before it demotes. Overlap: freeze the leader for longer than 25 s (stopped process or
   injected stall); after it resumes its fenced writes write nothing and it demotes on the lease
   check.
5. Missed notifications: (a) terminate B's listener backend; (b) freeze B's listener through the
   relay, and assert detection within 15 s; in both, commit a revocation and a highlight during
   the gap; after the reconnect the socket is closed and the highlight is delivered. (c) Delete
   the user (account deletion) during the gap; catch-up closes the socket.
6. Spoofing: a raw `NOTIFY` from a separate connection changes nothing: `rf` for a live family;
   `hl` for a highlight older than 5 min; `hl` for another user's highlight (reaches only the
   owner); `in` for an already processed outbox id; `in` for an outbox row older than 10 min.
7. Size: 1,000-family revocations and a 500-event batch pass (chunking, outbox).
8. `single` mode regression: the existing suite passes unchanged with the default config.
9. Rate limits pin the documented semantics: the 61st `AuthIp` request in a minute is 429 on A
   and 200 on B.
10. Mixed mode: a `single` instance next to a `postgres` instance logs the guard `error`, and the
    `postgres` instance gets neither role. Two `postgres` instances alone never log it (RE-13).
11. Full queue (RE-9, RE-18): with the test-only deferred trigger raising `54000` at commit, a
    logout, a refresh reuse, a role change, a quarantine, a highlight and a telemetry batch on A
    all commit, and the engine leader keeps its role. Two variants:
    * (a) The trigger is armed only on A's fact transactions. B's socket of the revoked family
      closes by catch-up within 15 s, through A's flagged `hb` (`c: 1`).
    * (b) The trigger is also armed on every `hb` transaction (RE-19). The socket closes
      through B's failed sends.
12. Flood and readiness (RE-10):
    * a 100,000-notification spoofed burst from a separate connection leaves both instances
      ready (`/health/ready` 200) and their listeners connected (same backend pid);
    * with every listener blocked (the relay stops for all), readiness stays 200 on both and no
      `Goodbye{server_shutdown}` is sent;
    * with only B blocked, B turns 503 within 30 s and its sockets get
      `Goodbye{server_shutdown}` once, after at least 15 s of 503; B returns to 200 at its
      first own echo after the block ends (T2.99; T2.103);
    * with only B's session endpoint cut (listener and leader session down, main URL working),
      the same as for B blocked (R97-03; T2.99);
    * with the session endpoint cut for both, readiness stays 200 on both at every poll and no
      `Goodbye{server_shutdown}` is sent (T2.99).

*Agent 10 (performance):* measure the budget and record the method in BENCHMARKS.md:
1. notification rate at the expected peak, heartbeats included;
2. ingest p99 ack latency in `postgres` versus `single` mode, and throughput at 2× the peak;
3. cross-instance `Goodbye{session_revoked}` p99 and the added `HighlightDetected` latency;
4. engine failover time on a direct connection.

*Agent 01 (architecture):* the optional `cluster` health object in `StorageAnalytics` and
`MonitoringStorageHealth` with phase 2 (fields as in Decision 7: queue usage in parts per
million, disabled-job count; additive, with serde round-trip and absent-field tests); API.md and
ARCHITECTURE.md §8 with the implementation.

*Others:* Agent 11 reviews the phase 1 and 2 implementation PRs (review §12) and carries the
revocation bound into SECURITY.md. Agent 07 confirms that the desktop handles repeated
`feed_event` and `match_update` idempotently (highlight ids are already deduplicated).
