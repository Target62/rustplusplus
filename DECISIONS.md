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

## ADR-0018 — Running more than one API instance (F-08d) · Proposed (needs lead approval; Agent 11 review requested) · 2026-12-07

Context (code at `b8f0cb1`). `services/api` is deployed as exactly one process
(`infra/deploy/fly.toml.example`: "run exactly ONE machine"; the compose stack has one `api`
service). Several pieces of state live in process memory and several jobs run on a timer in
every process. The inventory below is complete for `services/api/src` at that commit; rows 1–15
break or change with N > 1 instances, row 16 is already cluster-safe and listed so nobody
re-solves it.

| # | State or job | Where | What happens with N > 1 |
|---|---|---|---|
| 1 | Rate limiter (13 classes, sliding minute, sharded `HashMap`) | `state.rs:23,72`; `ratelimit.rs:165-239`; class table `ratelimit.rs:37-51` | Each instance counts only the requests it serves. A client whose requests are spread over all instances gets up to N × every budget. |
| 2 | Realtime socket caps (per user 8, per IP bucket 64, SEC-021) | `hub.rs:63,82-86,142-162`; `realtime.rs:107-123` | Caps are per instance: up to N × 8 sockets per user and N × 64 per IP bucket. |
| 3 | Realtime connection map and delivery | `hub.rs:59` (`conns`), `hub.rs:325-350` (`send_filtered`) | A message reaches only sockets on the instance that produced it: (a) the ingest fan-out `realtime::publish_ingest` (`realtime.rs:472`; `publish_inner` filters by the *local* `connected_users`/`connected_staff`, `realtime.rs:446,578-581`) reaches only players connected to the instance that received the plugin's batch; (b) `HighlightDetected` (`highlights.rs:503-516`) reaches the owner only if their socket is on the instance that finalized it, and there is no redelivery path, so a miss is a lost auto-clip (with N = 2 and random routing, about half); `status = 'delivered'` is set only on a local delivery; (c) `ClipQuarantined` (`verifier.rs:573`) reaches only sockets on the instance whose verifier ran. |
| 4 | Pushed revocation `Goodbye{session_revoked}` (F-31) | `hub.rs:253` called from `auth/mod.rs:351` (`revoke_family`), `auth/mod.rs:407` (`revoke_user_families`), `auth/refresh.rs:325` (reuse) | Only sockets on the revoking instance close at once; the others close at their next revalidation (`realtime.rs:312`, `CSL_WS_REVALIDATE_S`, default 60 s). `Hub::revoke_user` (`hub.rs:263`) has no production caller. |
| 5 | Graceful shutdown `Goodbye{server_shutdown}` | `lib.rs:98`, `hub.rs:272` | Local by design; already correct for N > 1 (clients reconnect elsewhere, m-5). |
| 6 | Highlight engines, one per game server | `highlights.rs:98` (`engines`), `:397` (`process`), `:419` (`tick`), `:348` (`save_snapshots`), `:286` (`restore`, run at start `main.rs:207-213`), driver `:522` (`spawn_background`, `main.rs:215`) | Each instance runs engines for the batches it happens to receive, so one server's event stream is split across instances: multi-kills, clutches and windows are mis-detected or missed. Highlight ids are deterministic (`crates/csl-highlights/src/id.rs:25-43`), which deduplicates *identical* detections only. Every instance restores *all* snapshots at start and ticks them; snapshot rows are last-writer-wins with partial state, so a later restore loses events. |
| 7 | Delayed engine stats ring (SEC-307) | `highlights.rs:101,180-212` | `GET /v1/admin/stats/telemetry` (`admin.rs:918`) and `GET /v1/monitor/telemetry` (`monitoring.rs:62`) answer with whichever instance's partial engine the request reached. |
| 8 | Maintenance main loop: prune, pending deletions, retention | `maintenance.rs:355-411`; `prune` `:122-172`; deletions `:175` → `account.rs:492-501` (no claim); retention `:180` → `account.rs:574-689` | Runs N times concurrently. Correct but redundant; see the per-job table in Decision 5. |
| 9 | sha256 verifier and file-audio recheck loop | `maintenance.rs:282-320`; claims `verifier.rs:187-250` (`FOR UPDATE SKIP LOCKED` + lease), `:718-734` | Designed to share the queue; N instances give N × `CSL_MAINT_SHA256_CONCURRENCY` parallel object reads. |
| 10 | Maintenance job panic counter | `maintenance.rs:266` (`JOB_PANICS`, static) → `maintenance_job_panics` in `admin.rs:1039` and `monitoring.rs:49` | Per process: the alert poller sees the counter of whichever instance it reached. |
| 11 | ADR-0017 epoch key ring and its timer | `crypto.rs:160-175`; `state.rs:28,64`; tick `maintenance.rs:370-373,392` | Per process by design (RC-1). A retry window armed on instance A is unusable on B: `key_unavailable`, i.e. reuse and family revocation (today's behaviour with the window off). |
| 12 | ADR-0017 refresh counters | `auth/refresh.rs:90-100`; `state.rs:30`; logged in the prune arm `maintenance.rs:389` | Per process; fine as logs. Coupled to prune: if prune ran on one instance only, the others would stop logging their counters. |
| 13 | Hub `dropped_slow` counter | `hub.rs:62,341` | Per process, logs/tests only. No change needed. |
| 14 | Environment-derived policies (`LazyLock`) | `ratelimit.rs:379` (proxies), `quota.rs:91`, `account.rs:552` (retention), `auth/browser.rs:72`, `admin.rs:895` | Not state, but every instance must run the same environment (and the same version, outside a rolling deploy). |
| 15 | Dev in-memory object store | `main.rs:39`, `dev_store.rs:59-71` | Objects exist in one process only. Must never run with N > 1. |
| 16 | Already cluster-safe (database-backed) | seq guard row lock `seqguard.rs:200`; upload capacity `pg_advisory_xact_lock` `uploads.rs:69,88`; monitoring-credential create lock `monitoring.rs:30` and audit throttle `auth/monitor.rs:154,191`; Steam nonces; device flow; refresh rotation locks (ADR-0017 Decision 6); per-request token checks; socket revalidation; startup migrations (`CSL_AUTO_MIGRATE`, default on, `config.rs:240`, `main.rs:186`: sqlx's migrator takes an advisory lock) | No change. |

Constraints: PostgreSQL 16 is the only shared service the project has (ADR-0008). No wire
change (ADR-0003). With the default configuration a single instance must behave exactly as today.
ADR-0012/0012a, ADR-0016, ADR-0017 and SEC-307 must hold unchanged.

Decision:
1. **Cluster mode is opt-in.** `CSL_CLUSTER_MODE=single` (default) keeps every code path of
   today: direct hub calls, in-process engine, maintenance in the process. `postgres` turns on
   Decisions 2–8. Any other value is a startup error, and so is `postgres` with the dev memory
   store (row 15). All instances of one deployment use the same mode.
   * `CSL_DATABASE_SESSION_URL` (optional, default `CSL_DATABASE_URL`) is used for two dedicated
     connections per instance: the listener (2) and the leader session (4). Both need a real
     session: `LISTEN` and session advisory locks do not work through a transaction-mode pooler
     (PgBouncer `pool_mode=transaction`, the pooled endpoints of hosted Postgres). At startup in
     `postgres` mode the instance runs `LISTEN`, sends itself a probe notification and fails
     startup if it does not arrive within 5 s.
   * Mixed-mode guard: every instance, in either mode, tries the session lock `CSLSINGL`
     (`0x4353_4C53_494E_474C`). In `single` mode it holds it; failing to get it logs `error`
     every 60 s ("another csl-api instance in single mode uses this database; realtime, rate
     limits and highlights are wrong; see ADR-0018"; expected for a few seconds during a deploy).
     In `postgres` mode it takes and releases it at once; failing means a `single` instance is
     live and logs the same error. Warn only, never refuse to start (rolling deploys overlap).
     The cost in `single` mode is one idle connection.
2. **Cross-instance delivery: `LISTEN/NOTIFY`, payloads are ids only and only hints.**
   * One channel, `csl_cluster_v1`. Every instance holds one `LISTEN` connection
     (`sqlx::postgres::PgListener` on the session URL) for its whole life.
   * Payload: compact JSON `{"v":1,"k":<kind>,…}`, built only from the typed enum below. The
     encoder rejects anything over **7,000 bytes** (PostgreSQL's hard limit is 8,000 bytes per
     payload). These payloads are internal to `services/api` (same binary on both ends, versioned
     by `v`), not shared contracts, so they live in `services/api`, not `csl-contracts`.

     | `k` | Fields | Sent by | Every listener does |
     |---|---|---|---|
     | `rf` | `f`: family ids, at most 150 per message (chunked) | after the commit in `revoke_family`, `revoke_user_families`, the reuse branch | If a local socket has one of these families: `SELECT id FROM token_families WHERE id = ANY($1) AND (revoked_at IS NOT NULL OR expires_at <= $now)`; close exactly those (`Goodbye{session_revoked}`). |
     | `hl` | `h`: highlight id, `u`: owner user id (routing hint) | in the transaction that inserts the highlight (`ON CONFLICT DO NOTHING`; no notification when nothing was inserted) | If `u` has local sockets: load `body, user_id` by `h`; deliver `HighlightDetected` to the sockets of the row's `user_id` (a mismatch with `u` is dropped and logged); then `UPDATE … SET status='delivered' WHERE id=$1 AND status='detected'`. |
     | `cq` | `c`: clip id, `u`: owner user id | after the quarantine commit (`verifier.rs:568-579`) | If `u` has local sockets: check `quarantined_at IS NOT NULL` and `owner_id` on the row, then send `ClipQuarantined` to the row's owner. |
     | `in` | `o`: outbox row id, `s`: server id | in the ingest transaction (`telemetry::persist_batch`) | Realtime: if any local socket exists, load the outbox row and its events and run today's `publish_inner` against the local hub (ADR-0012 views computed per recipient exactly as now). Engine leader: also feed the engine (Decision 4). |

   * **Outbox for anything that does not fit.** A batch can hold 500 events
     (`MAX_BATCH_EVENTS`), and its accepted `seq`s alone can exceed 8,000 bytes, so the ingest
     fan-out always goes through a row: `realtime_outbox (id identity, created_at,
     server_id, secret_epoch, seqs bigint[], touched uuid[], ended jsonb)`, written in the same
     transaction as the events. A listener reloads the accepted events by the primary key
     `(server_id, secret_epoch, seq = ANY(seqs))` and the per-event match id from
     `telemetry_events.match_id` (Agent 08 confirms that column always equals
     `IngestOutcome.event_matches`; otherwise add an `event_matches uuid[]` column). Rows older
     than 10 min are deleted by prune.
   * **Atomicity and ordering.** A notification sent inside a transaction is delivered only at
     commit and never after a rollback. PostgreSQL delivers notifications in commit order, so
     two batches of one server arrive everywhere in the order they committed; within one
     instance the listener processes them in that order (one FIFO task). Revocations go to a
     separate priority queue so a slow ingest fan-out never delays a `Goodbye`. Each sender
     awaits its commit before sending the next message, which keeps today's order of
     "match update, then highlight" for one batch. PostgreSQL folds identical payloads within
     one transaction; every payload carries a unique id, so nothing is folded by accident.
   * **The origin delivers through the listener too.** In `postgres` mode no code path calls the
     hub's delivery directly; there is exactly one delivery path, at the cost of one round trip.
   * **Missed notifications.** Notifications are transient: those sent while the listener is
     disconnected are lost. The listener uses `try_recv`, which returns `None` when the
     connection was lost and re-established, and then runs **catch-up** with `t_lost` = time of
     the last successful receive or heartbeat:
     1. revocations: check the families of *all* local sockets in one query and close the
        revoked or expired ones;
     2. outbox: process rows with `created_at >= t_lost - 5 s` in id order, skipping ids already
        processed (an in-memory set of the last 2 min). The 5 s cover instance clock skew (NTP
        is required) and identity values that commit out of order;
     3. highlights: deliver rows with `status = 'detected' AND created_at >= t_lost - 5 s` whose
        `user_id` has a local socket. Duplicates are harmless: the desktop drops a
        `HighlightDetected` id it has already seen (`apps/desktop/src-tauri/src/core.rs:794`);
     4. engine leader only: Decision 4.
     The in-process queues are bounded (4,096 entries). The receive loop never blocks on the
     database: on overflow it drops, sets `t_lost`, and runs catch-up, so the server-side
     notification queue is always drained (a listener that stops reading blocks queue cleanup
     for the whole cluster and, at the 8 GB queue limit, makes every `NOTIFY`, and so every
     ingest commit, fail).
   * **Readiness.** In `postgres` mode `/health/ready` answers 503 when the listener has been
     disconnected for more than 10 s, so the load balancer sends new sockets to instances that
     receive events. The 60 s socket revalidation stays as the backstop for row 4.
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
   | `AuthIp` 60 | 120 | 180 | Protects the DB; 180/min from one address is negligible load. |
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
   Revisit if N > 3 or abuse is observed, for the named classes only.
4. **Singleton roles by session advisory lock, with fencing.** Two roles, each its own lock so
   they can live on different instances: `engine` (`CSLLDENG`, `0x4353_4C4C_4445_4E47`) and
   `maintenance` (`CSLLDMNT`, `0x4353_4C4C_444D_4E54`). They share the bigint advisory key space
   with the existing transaction locks (`CSLUPCAP`, `CSLMONCR`, `hashtextextended` keys); the
   constants differ.
   * **Election.** Each instance holds one leader-session connection (session URL). On it, every
     5 s, it tries `SELECT pg_try_advisory_lock($key)` for each role it does not hold. The
     session sets `tcp_keepalives_idle = 10`, `tcp_keepalives_interval = 5` and
     `tcp_keepalives_count = 3`, so the server detects a vanished leader and releases its locks
     about **25 s** after its last packet (without these settings, OS defaults can keep a dead
     session and its locks for hours).
   * **Self-demotion first.** A leader runs `SELECT 1` on that connection every 5 s with a 3 s
     timeout. On an error or a timeout it demotes at once: it stops the role's tasks, drops its
     in-memory engines *without* flushing them, closes the connection (which releases the locks
     if the server still sees it), reconnects and competes again. Demotion takes at most
     about 8 s after the leader loses the database, before the server can release the lock
     (about 25 s), so two leaders of one role never act at the same time.
   * **Fencing.** Every write that is only correct for the current engine leader runs on the
     leader-session connection: snapshot upserts, the engine stats row (Decision 7), and the
     highlight `INSERT … ON CONFLICT DO NOTHING` with its `hl` notification. A demoted leader's
     session is gone, so its late writes fail instead of overwriting the new leader's snapshot.
     Maintenance needs no fencing: every job is idempotent (Decision 5); leadership there only
     avoids redundant work.
   * **Engine leader.** In `postgres` mode, ingest no longer calls `sink.process`
     (`telemetry.rs:198,203-219`): it persists, writes the outbox row and sends `in`, and the
     plugin's ack returns after that commit (it no longer waits for the engine; ingest never
     failed on engine errors anyway). The engine leader feeds its engines from `in`
     notifications (events loaded by outbox `seqs`, match ids from the rows), runs `tick` and
     snapshots (`spawn_background`), and publishes finalized highlights through `hl`.
     * On acquiring the role it runs today's `EngineSink::restore` (snapshots, then replay of
       `telemetry_events` received since `taken_at - 120 s`). It already listens, so batches
       that commit during the restore are queued and applied afterwards; the engine drops
       duplicate event ids, as in today's restore.
     * After a listener reconnect it replays events with `received_at >= t_lost - 120 s`
       (`REPLAY_MARGIN_MS`, `highlights.rs:110`) into its live engines.
     * Startup in `postgres` mode does not restore (`main.rs:207-213`); only the leader does.
     * Graceful shutdown: flush snapshots on the session connection, then
       `pg_advisory_unlock`, so the next leader takes over within one 5 s poll.
     * **One engine leader for all game servers.** Engine work is in-memory and small per
       event. Per-server sharding (`pg_try_advisory_lock` per server) is deferred until
       BENCHMARKS.md shows the engine above half a core.
   * **Failover cost.** Crash with a clean TCP close: a new leader within about 5 s plus the
     restore time. Silent loss: about 25 s plus 5 s plus the restore time, target **≤ 40 s**. No
     highlight finalizes during the gap. They finalize late, after the restore. A highlight whose
     window has left the player's replay buffer by then (default 150 s,
     `DEFAULT_REPLAY_BUFFER_SECONDS`) is lost, as with today's restarts and deploys.
5. **Maintenance: per-job verdict.**

   | Job | Concurrent runs today | Decision (`postgres` mode) |
   |---|---|---|
   | prune: expired access tokens, steam nonces, device requests, families, monitoring credentials | Idempotent `DELETE`s; concurrent runs block on the same rows and the loser deletes nothing. Two large concurrent deletes can deadlock (40P01), which aborts that run until the next interval. | Maintenance leader only. Also prunes `realtime_outbox` (> 10 min) and `api_instances` (unseen > 10 min). |
   | prune: ADR-0017 nonce erasure (`maintenance.rs:134-144`) | `FOR UPDATE SKIP LOCKED`: safe. | Leader only, like the rest of prune. |
   | prune: `seqguard::prune` (`seqguard.rs:211`) | Idempotent `DELETE … USING`: safe. | Leader only. |
   | prune: `abort_stale_reservations` (`uploads.rs:478-492`) | `UPDATE … RETURNING` re-checks `state = 'creating'`, and each run resets only the clips it returned: safe. | Leader only. |
   | pending deletions (`account.rs:492-501`) | No claim: every instance selects the same keys and calls the store's `DELETE` for each (idempotent, `NotFound` handled); failures count `attempts` N times. Safe but N × object-store calls. | Leader only (no claim needed then). |
   | retention (`account.rs:574-689`) | `DELETE … IN (SELECT … LIMIT)` batches overlap: wasted work, no harm. The clip `HEAD` loop runs N times over the same clips (N × class-B object-store requests); inserts and deletes are idempotent. | Leader only. |
   | sha256 verifier and recheck (`verifier.rs`) | Built for sharing (`SKIP LOCKED` + lease). | **All instances**, unchanged. Operators size `CSL_MAINT_SHA256_CONCURRENCY` knowing N × it reads run at once. |
   | ADR-0017 key-ring tick (`maintenance.rs:392`) | Per process by design. | All instances, own ticker. |
   | Refresh counter log (`maintenance.rs:389`) | Coupled to the prune arm. | All instances: moves to its own ticker (same interval), so non-leaders keep logging. |
   | Highlight tick and snapshots (`highlights.rs:522`) | Unsafe (row 6). | Engine leader only (Decision 4). |
6. **ADR-0017: the retry window stays per instance.** The key ring is never shared.
   * A rotation armed on instance A can be replayed only on A. A replay that reaches another
     instance, or straddles a restart or deploy, is reuse with reason `key_unavailable`: the
     family is revoked, which is exactly today's outcome with the window off. With per-request
     balancing a retry returns to A with probability about 1/N, so the window covers about 1/N
     of lost responses. The default stays `CSL_REFRESH_GRACE_S=0`.
   * Recommendation for multi-instance deployments: keep `0` unless the proxy routes by client
     IP. Caddy's `lb_policy client_ip_hash` would do; Agent 13 validates it before documenting
     it. The `key_unavailable` counter (per instance, logged) measures the effect.
   * **Shared key ring: rejected.** Storing epoch keys in PostgreSQL puts them in WAL, PITR,
     replicas and dumps, which RC-1 and D17-01 forbid. Sending them over `NOTIFY` is no better:
     the queue is kept on disk in `pg_notify/`, and any session that can connect may `LISTEN`.
     A key-distribution service is new infrastructure.
   * **Considered and deferred:** storing the arming instance's id on the token row and
     answering a misrouted replay with Fly's `fly-replay` header. It is platform-specific, and
     hosting is undecided.
7. **Health counters become cluster-wide; SEC-307 is preserved.**
   * `api_instances (id uuid PK, started_at, last_seen_at, version, roles text[], job_panics
     bigint)`, `UNLOGGED`: each instance upserts its row every 15 s. In `postgres` mode
     `maintenance_job_panics` (admin and monitor storage views) is the sum over rows seen within
     60 s, which for one instance equals today's value. In `single` mode it is the local counter
     as today.
   * The engine leader writes `delayed_stats()` (already at least 60 s old) every snapshot tick
     (5 s) into `engine_stats_snapshots (id smallint PK CHECK (id = 1), stats jsonb,
     written_at)`. On every instance in `postgres` mode, `sink.stats()` serves that row, so both
     telemetry-stats routes give the same answer everywhere.
   * The served data stays at least 60 s old (SEC-307); the upper bound grows from 60–75 s to
     60–80 s for a steady poller, within the ADR-0012a addendum's "thresholds tolerate the lag".
     Before the first row exists the answer is the empty result, as before the first snapshot
     today.
   * Refresh counters and `dropped_slow` stay per-instance log lines (they carry the instance
     id).
8. **Deploys.** Run `csl-api migrate` as the release step with `CSL_AUTO_MIGRATE=false`
   (concurrent auto-migration is serialized by sqlx's lock, but a release step fails earlier and
   once). Migrations must be expand/contract across one version, because old and new instances
   overlap during a rolling deploy. A `v` or `k` this build does not know is ignored and counted.
   The backstops (revalidation, catch-up) cover messages from a newer sender.

Failure modes:

| Failure | Effect | Handling |
|---|---|---|
| Listener connection lost | Notifications during the gap are lost on that instance | `try_recv` reconnect triggers catch-up (2); readiness 503 after 10 s; revalidation (60 s) backstop. |
| Listener stalls (process frozen, connection alive) | The server-side queue cannot be cleaned up; at 8 GB every `NOTIFY` fails, so ingest commits fail and the plugin retries | Receive loop never blocks (overflow causes catch-up); Agent 13 alerts on `pg_notification_queue_usage() > 0.1`. |
| Payload over 7,000 bytes | The encoder refuses | Revocations are chunked; ingest always uses the outbox; a test covers the largest cases. Never truncated. |
| Engine leader crashes | No highlights until the takeover | Lock released on close or after about 25 s; new leader restores (≤ 40 s target); late highlights may miss the replay buffer (as on a restart). |
| Engine leader partitioned from PostgreSQL | It cannot write | Demotes within about 8 s; fenced writes fail; the server releases the lock after about 25 s. |
| Maintenance leader dies mid-run | The run stops | Jobs are idempotent and bounded; the next leader runs them at its next interval. |
| PostgreSQL down | Everything down (as today) | Re-election and catch-up when it returns. |
| Transaction pooler in the session URL | `LISTEN` and session locks silently broken | Startup probe fails startup (1). |
| A `single`-mode instance next to others | Today's broken behaviour | Guard lock logs `error` every 60 s (1). |
| Mixed versions during a deploy | Unknown kinds ignored | Counter, backstops, expand/contract migrations (8). |
| Duplicate delivery after catch-up | Repeated `HighlightDetected`, `ClipQuarantined`, `MatchUpdate`, feed events | Desktop drops seen highlight ids; the others are state updates or idempotent in the UI (Agent 07 confirms for `feed_event`). |
| Instance clock skew | Catch-up windows off by the skew | NTP required; 5 s margin; the window uses the writer's `created_at`. |

Security considerations:
* **No secrets or token material in payloads, ever.** Payloads carry only UUIDs (families,
  users, highlights, clips, servers) and an outbox row id. They never carry tokens, token hashes,
  nonces, MACs, epoch keys or epoch ids, IP addresses, telemetry content or round state.
  * Reason: PostgreSQL has no per-channel privileges. Any session of any role that may connect
    to the database can `LISTEN` on and `NOTIFY` to any channel. Payloads also pass through the
    on-disk `pg_notify/` queue and can appear in server logs (`log_statement`), so they are
    visible to database operators.
  * The encoder accepts only the typed enum (no free text), and a test asserts that every
    encoded payload consists of `v`, `k` and ids.
* **Channel authorization is database CONNECT authorization.** Payloads are therefore hints, and
  every handler re-reads the deciding facts from the tables. Concretely:
  * A spoofed `rf` cannot close a live session (the family must be revoked or expired in
    `token_families`).
  * A spoofed `hl` or `cq` can only re-send a real highlight or quarantine notice to its rightful
    owner (owner from the row, never the payload).
  * A spoofed `in` can only repeat an existing batch's ADR-0012 views.

  The worst a database-connected attacker achieves is extra reads and repeated messages, or
  holding an advisory lock forever (no engine leader). That is denial of service inside a trust
  boundary that already allows reading the whole database. The runbook gives the API its own
  database role and revokes `CONNECT` from `PUBLIC` (Agent 13).
* **ADR-0012/0012a unchanged:** recipient views are computed by the delivering instance from the
  database, as today; no payload holds live-round information.
* **ADR-0017 unchanged:** key material never leaves the process (6).
* **SEC-307 unchanged:** stats served are at least 60 s old (7).
* **ADR-0016 unchanged:** monitoring routes, credential and audit are unchanged. Only the limit
  multiplies (3), as ADR-0016 already states.
* **Outbox rows** reference events already stored in `telemetry_events` (same retention) and
  live 10 min.
* **No new credentials.** The session URL uses the same role and secret store as
  `CSL_DATABASE_URL`.

Performance budget (targets; Agent 10 measures them and records the method in BENCHMARKS.md
before multi-instance is documented as supported; nothing here is a measured claim):
* Notifications: at most 100/s sustained (expected peak: 16 servers × 1 batch/s plus a few
  highlights/min); payloads typically under 200 bytes. Commits that `NOTIFY` are serialized by
  PostgreSQL, so measure ingest throughput at 2× the expected peak.
* Ingest: one extra `INSERT` (outbox) and one `pg_notify` per batch; p99 ack latency grows at
  most 10 % over `single` mode.
* Fan-out: per batch and instance *with local sockets*: one outbox read plus one primary-key
  event read, plus today's `publish_inner` queries. Instances without sockets read nothing.
* Latency: cross-instance `Goodbye{session_revoked}` p99 ≤ 1 s (the F-31 bound);
  `HighlightDetected` adds at most 300 ms p99 over `single` mode (two notification hops);
  engine failover ≤ 40 s.
* Connections: N × (`CSL_DB_MAX_CONNECTIONS` (20) + 2), which must fit PostgreSQL's
  `max_connections` with reserve (N = 3: 66 of the default 100).

Migration and rollout:
* **Phase 0, `single` unchanged.**
  * One forward-only migration adds `realtime_outbox`, `api_instances` and
    `engine_stats_snapshots`; `single` mode never writes them.
  * Add `CSL_CLUSTER_MODE` and `CSL_DATABASE_SESSION_URL`, the guard lock, and the separate
    refresh-counter ticker.
* **Phase 1, transport.** Bus, listener and catch-up behind `postgres` mode, for `rf`, `hl`,
  `cq` and `in`.
* **Phase 2, singleton roles.** Leader election, engine leader, maintenance leader and the
  cluster-wide counters.
* **Phase 3, supported.**
  * The two-instance test suite is green in CI.
  * Agent 10 has measured the budget and Agent 11 has reviewed.
  * Then the deploy docs allow N = 2 (Fly two machines; compose two `api` replicas only after
    Agent 13 validates Caddy with several upstreams). N = 3 is allowed after a load test at N = 3.
* **Rollback:** scale to one instance and set `single`. The new tables are ignored; no data
  migration is needed.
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

Consequences:
* No wire change, no contract change, `PROTOCOL_VERSION` unchanged. The default `single` mode
  keeps today's behaviour; its only addition is one idle connection for the guard lock.
* In `postgres` mode:
  * Revocations, highlights, quarantine notices and the match fan-out reach every instance.
  * Exactly one engine and one maintenance loop run.
  * Monitoring counters are cluster-wide.
* Rate limits and socket caps are N × per client; the table in 3 is the accepted bound for
  N ≤ 3.
* The ADR-0017 window covers about 1/N of lost responses.
* Highlights arrive later during an engine failover.
* Each instance holds two more database connections.
* F-08d is resolved by this design once phases 0–3 are done.
* API.md (Agent 01) is updated with the implementation: the "process-local (F-08d)" notes on
  realtime limits, revocation push and telemetry stats.

**Implementation tasks.** Each task is one small change with its own tests.

*Agent 08 (backend):*
1. Config and guard (1): `CSL_CLUSTER_MODE`, `CSL_DATABASE_SESSION_URL`, startup errors
   (unknown mode; `postgres` with the memory store), the `LISTEN` self-probe and the `CSLSINGL`
   guard. Tests: parsing; probe failure stops startup; guard logs when two `single` states
   share a database.
2. Migration `…_adr0018_cluster.sql` with the three tables (2, 7). Test: `single` mode leaves
   them empty after the existing suite.
3. `cluster::bus`: the typed message enum, encoder and decoder (7,000-byte cap, `v` check,
   unknown kinds ignored and counted), `rf` chunking, and a `LocalBus`/`PgBus` split so `single`
   mode keeps the direct hub calls. Tests: cap; 1,000 families chunk into notifications of
   ≤ 150; every payload contains only `v`, `k` and ids.
4. `cluster::listener`: `PgListener` on the session URL; the `try_recv` loop; bounded queues
   (priority revocations, FIFO for the rest); overflow and reconnect run catch-up (2); readiness
   503 after 10 s disconnected. Test: `pg_terminate_backend` on the listener's pid triggers
   catch-up.
5. Revocation via `rf` (row 4 call sites) with the database re-check. Test: a raw `NOTIFY` for a
   live family closes nothing.
6. `hl` from `store_and_push` (insert and notify in one transaction, on the leader session
   connection) and `cq` from the verifier, with handlers. Test: a mismatched `u` is not
   delivered.
7. Ingest outbox (`persist_batch` transaction) and `in` handler running `publish_inner` on the
   local hub. Test: a golden sequence of messages per socket is identical in `single` and
   `postgres` mode for a scripted match.
8. `cluster::leader`: session connection with keepalive settings, 5 s `pg_try_advisory_lock`
   for `CSLLDENG` and `CSLLDMNT`, a 5 s/3 s heartbeat, demotion, unlock on shutdown, and a
   `watch` of roles. Tests: two electors give one leader per role; killing the leader's session
   moves the role within 35 s; a demoted leader's fenced write fails.
9. Engine leader (4): ingest stops calling `sink.process` in `postgres` mode; the leader feeds
   from `in`, restores on acquisition, replays after a reconnect, and writes the stats row; on
   non-leaders `sink.stats()` reads the row.
10. Maintenance split (5): the three jobs run only under `CSLLDMNT`; the verifier runs
    everywhere; the key tick and the refresh-counter log get their own tickers; prune covers the
    outbox and `api_instances`.
11. `api_instances` heartbeat and the summed `maintenance_job_panics` (7).
12. Update the module docs in `hub.rs`, `ratelimit.rs`, `realtime.rs` and `highlights.rs`, and
    README "Operations notes". Send API.md wording requests to Agent 01.

*Agent 13 (deploy):*
1. `env.example` and `check-env-reference.sh`: the two new variables.
2. A `infra/deploy/README.md` section "Running more than one instance":
   * every instance in `postgres` mode;
   * a session URL that is direct or a session-mode pooler, never transaction mode;
   * `max_connections` sizing;
   * `csl-api migrate` as the release step with `CSL_AUTO_MIGRATE=false`, and expand/contract
     migrations;
   * NTP;
   * a dedicated database role and `REVOKE CONNECT … FROM PUBLIC`;
   * ADR-0017 guidance (6);
   * rollback.
3. Fly and compose, after phase 3 only:
   * `fly.toml.example`: two machines and `kill_timeout` ≥ 30 s for the snapshot flush and
     unlock.
   * Compose: validate Caddy with several `api` upstreams (and `client_ip_hash` if offered for
     6) before documenting it.
4. Alerting: a check for `pg_notification_queue_usage() > 0.1` and for engine-stats staleness
   (`written_at` older than 2 min means no engine leader).
   * The poller has only the HTTP monitor routes today. Either run the SQL check from the backup
     container's `psql`, or ask Agent 01 for an additive, optional field in
     `MonitoringStorageHealth`.

*Agent 12 (QA):* a two-instance harness: two `AppState`s served on two ports in one test process
(or two `csl-api` processes), `postgres` mode, **one PostgreSQL database** (TESTING.md URL), and a
helper to open a socket on a chosen instance. Tests:
1. Revocation: a socket on B; logout, refresh reuse and a role change on A each produce
   `Goodbye{session_revoked}` on B within 1 s.
2. Highlight: telemetry posted to A for a player connected to B. B delivers `HighlightDetected`
   once; the row is `delivered`; exactly one highlight row exists, also after a forced engine
   failover and replay.
3. ADR-0012: a match whose batches alternate between A and B. Sockets on both instances receive
   the same sequence: no mid-round feed, and each round's dump before its `RoundEnded`.
4. Leadership: exactly one engine leader and one maintenance leader. Terminating the leader's
   session moves the roles within 40 s, and the demoted leader's snapshot write fails.
5. Missed notifications: terminate B's listener; commit a revocation and a highlight during the
   gap; after reconnect the socket is closed and the highlight is delivered.
6. Spoofing: a raw `NOTIFY` from a separate connection (`rf` for a live family; `hl` with a
   wrong `u`) changes nothing.
7. Size: 1,000-family revocations and a 500-event batch pass (chunking, outbox).
8. `single` mode regression: the existing suite passes unchanged with the default config.
9. Rate limits pin the documented semantics: the 61st `AuthIp` request in a minute is 429 on A
   and 200 on B.

*Others:* Agent 10 measures the budget (BENCHMARKS.md). Agent 11 reviews this ADR before it is
Accepted, and the implementation PRs. Agent 07 confirms that the desktop handles repeated
`feed_event` and `match_update` idempotently (highlight ids are already deduplicated). Agent 01
updates API.md and ARCHITECTURE.md §8 with the implementation.
