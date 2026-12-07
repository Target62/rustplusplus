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
