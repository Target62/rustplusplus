# Agent 01 — Systems Architecture

## 2026-12-06 — T2.0 Contracts hardening v2 (+ ADR-0012/0013/0014, SEC-015)

Branch `worktree-agent-aa3ceb31baabaf7b1` (merged `claude/csl-capture-multi-agent-9c4sq9`).
Decision record: **DECISIONS.md ADR-0011** (all wire changes with before/after JSON).
`PROTOCOL_VERSION` stays 1 (no breaking change for the plugin; desktop/admin are unreleased
and update their mirrors in the same release, list in §5).

### 1. Tasks completed
| Item | Resolution |
|---|---|
| C-5 register DTO | `api::RegisterClipRequest` (no owner/local_path/upload/favorite; `sha256` required); `from_clip` / `into_clip_metadata`; backend + uploader switched; legacy `ClipMetadata` bodies still parse |
| F-06a / 409 | `api::ClipConflict` `{code:"duplicate_clip", message, existing_clip_id, existing?}`; backend emits it; uploader classifies 409 via `ApiErrorCode::DuplicateClip` |
| C-4 / C-13 forward compat | `#[serde(other)]` catch-alls: `TelemetryEventKind::Unknown` (+`is_known`; backend skips, counts `TelemetryAck.ignored`), `HighlightKind::Unknown`, `ServerMessage/ClientMessage::Unknown`, `GoodbyeReason::Other`, `ApiErrorCode::Unknown`, `EncoderVendor::Other`, `TeamFormat/Region::Other`. Strict: `Role`, `RecorderCommand/Event`, `DeviceTokenResponse`, `RegisterServerRequest.region` (`Region::deserialize_strict`) |
| C-2 floats | `float::{finite, finite_db, opt_finite}`: writers never emit NaN/∞; readers accept `null` |
| C-1 ClockMapping | saturating conversions, `MAX_SERVER_OFFSET_MS` = ±24 h, `ClockMapping::new/validate/set_server_offset` |
| C-6 types | `TelemetryAck` reused (backend), `desktop::{AudioDeviceInfo, AudioDeviceKind, EncoderInfo, EncoderVendor, UpdateClipRequest, DeleteClipRequest}`, `api::{PageQuery, Health}`, `ServerMessage::{Error, Goodbye}`, `DeviceTokenResponse::SlowDown{interval_s}` (backend answers 200) |
| C-7/C-8 SteamId | canonical decimal, individual range only, number input still accepted |
| C-9/C-10 replay | normative ingest rules in `telemetry` module docs, `REPLAY_WINDOW = 1024`; backend `X-CSL-Server == body.server_id` verified + new test |
| C-11 match identity | `(server_id, match_key)` documented; UUIDv7 keys recommended |
| C-12 recorder handshake | `RecorderEvent::Hello{protocol, build, pid}`, `IPC_PROTOCOL_VERSION = 1`, `check_hello`; csl-capture sends it first (unit + stdio test) |
| C-14 validation | `TimeWindow` `start<end` (serde `try_from`, `TimeWindow::new`), `SaveClipRequest::validate` (recorder → `nack{invalid_request}`) |
| C-3/C-16 settings | `AppSettings::validate() -> Result<(), Vec<SettingsError>>`, `settings::limits`; `ClipQuery` all-default, `effective_limit` ≤ 200 |
| C-15 error codes | `ApiErrorCode` (string on the wire, `ApiError::kind()`) |
| F-03b | `RecorderStatus.audio: Vec<AudioSourceStatus{role, level_db, peak_db, drift_ppm, connected}>` |
| F-04a | buffer default 150 s, memory cap 1024 MiB (derivation in `settings.rs` docs and ADR-0011) |
| ADR-0014 (SEC-002) | `RegisterClipRequest.highlight_id` + `manual_highlight` (+ deprecated `highlight` read-only); backend copies the highlight from its own `highlights` row and sets `verified` only for the caller's SteamID; pending references resolved again on upload completion; `verify_highlight` (event-id based) replaced by `clips::server_highlight` |
| ADR-0013 (SEC-004) | voice/mic default off, `AudioSettings.include_voice_in_mix` (false), `UploadSettings.upload_voice_tracks` (false) |
| ADR-0012 (SEC-003) | `LiveTeam.alive: Option<u32>` (omitted when `None`); backend sends `None` to players; `ServerMessage::RoundEnded{match_id, round, winner_team_key}` added to the contract |
| SEC-015 | `signing::verify` uses `abs_diff`; `security_round1` test un-ignored |
| MSRV | workspace `rust-version` 1.85 → 1.89 (rusty-s3 floor; let-chains need 1.88); no dependency changes |
| Docs | ADR-0011, API.md rewritten (AGENT-08 endpoint table merged, new types, semantics) |

### 2. Files
* Contracts: `crates/csl-contracts/src/{lib,ids,float(new),time,highlight,telemetry,clip,realtime,recorder,settings,desktop,api}.rs`.
* Backend (mechanical + required behaviour): `services/api/src/{clips,uploads,telemetry,realtime,error,page,auth/routes}.rs`; tests `services/api/tests/{common/mod,clips_uploads,auth,telemetry_realtime,admin}.rs`.
* Uploader: `crates/csl-uploader/src/{backend,worker,limiter}.rs`, `tests/{e2e_memory.rs,support/fake_backend.rs}`.
* Capture: `crates/csl-capture/src/{server.rs,engine/mod.rs,engine/tests.rs}`, `tests/recorder_stdio.rs`.
* Telemetry: `crates/csl-telemetry/src/{batch,signing}.rs`. Highlights: `crates/csl-highlights/src/{matchstate,score,title,sim/eval}.rs` (`Unknown` arms); `sim/generator.rs` + `tests/properties.rs` now use valid individual SteamIDs (snapshots round-trip through the stricter `SteamId` reader).
* Audio (outside my list, mechanical, forced by contract/MSRV changes): `crates/csl-audio/src/{engine,sim}.rs` test settings enable voice/mic explicitly (ADR-0013 defaults); `resampler.rs` `is_multiple_of` (clippy lint activated by MSRV 1.89).
* MSRV-activated clippy fixes (`manual_is_multiple_of`, `collapsible_if`): `crates/csl-capture/src/{audio,pacer,mux/tests}.rs`, `crates/csl-uploader/src/worker.rs`.
* Integration: `tests/integration/src/contract_cases.rs`, `tests/{contract_fixtures,contract_props,known_contract_issues,sim_scenarios,security_round1}.rs`, regenerated `fixtures/contracts/**` (16 changed, 44 new).
* `Cargo.toml` (rust-version), `DECISIONS.md`, `API.md`, this report.

### 3. Tests
New/updated: contract unit tests (SteamId, floats, ClockMapping, TimeWindow, unknown variants,
register DTO incl. ADR-0014 forging rules, settings validation, handshake); backend
`forged_highlight_kinds_or_score_never_verify`, `highlight_is_verified_only_from_server_telemetry`
(rewritten), `verification_is_rechecked_when_upload_completes` (rewritten),
`server_header_must_match_body_and_signing_secret`, `unknown_event_kinds_are_ignored_not_rejected`,
WS Error/Goodbye behaviour, slow_down 200; uploader `conflict_body_variants`; capture
`hello_is_the_first_frame_and_passes_the_desktop_check` + stdio Hello/pid check; all QA
known-issue tests (C-1/2/4/5/7/8/14) and SEC-015 un-ignored. Results: see §7.

### 4. Decisions not in ADRs
* `ApiError.code` stays a `String` (unknown codes survive round trips); typed view `kind()`.
* `DeviceTokenResponse::SlowDown` is a 200 body, not an error (`ApiErrorCode::SlowDown` kept
  for legacy readers only).
* `RecorderEvent`/`RecorderCommand` get no catch-all: version skew is detected by Hello.
* Unknown telemetry kinds are not persisted (no schema for them), only counted.
* A manual highlight is always re-attributed to the caller (`player = caller`, `source: manual`).
* `Region::Other`/`TeamFormat::Other` double as forward-compat fallback; person-chosen input
  (`RegisterServerRequest.region`) is strict.

### 5. TS mirror changes required (apps/desktop, apps/admin — not touched by me)
Desktop (`apps/desktop/src/lib/contracts.ts`, api/state code):
1. `RegisterClipRequest` type; uploader-facing code must not send `owner/local_path/upload/favorite`; send `highlight_id` (from `HighlightDetected.highlight.id`) or `manual_highlight` (kinds `[{type:"manual"}]`, `source:{type:"manual"}`); `sha256` required.
2. `ClipConflict` (409, `code:"duplicate_clip"`, `existing_clip_id`, `existing?`).
3. `ApiErrorCode` union incl. `duplicate_clip`, `storage_error`, `unknown` fallback; keep `code: string`.
4. `DeviceTokenResponse` gains `{status:"slow_down", interval_s}` returned with **HTTP 200** (no longer 429).
5. `ServerMessage`: add `round_ended`, `error{code,message}`, `goodbye{reason: GoodbyeReason}`; unknown `type` → ignore. `GoodbyeReason` = `session_revoked|token_expired|idle_timeout|protocol_violation|server_shutdown|other` (unknown → `other`). `ClientMessage`: server ignores unknown types.
6. `LiveTeam.alive?: number` (omitted for players — UI must not show enemy alive counts, ADR-0012); tournament view: show `feed_event`s only after `round_ended`.
7. `HighlightKind`: add `{type:"unknown"}` fallback (render generic "Highlight").
8. `TeamFormat`/`Region`: unknown strings → `"other"`.
9. `RecorderStatus.audio: AudioSourceStatus[]` (`role, level_db, peak_db, drift_ppm, connected`); `RecorderEvent` `hello{protocol, build, pid}` (desktop core must check it first).
10. `AudioSettings.include_voice_in_mix: boolean`, `UploadSettings.upload_voice_tracks: boolean`; defaults voice/mic `enabled:false`, `replay.buffer_seconds: 150`; first-run UI explains voice/mic opt-in (ADR-0013).
11. `AudioDeviceInfo`, `AudioDeviceKind`, `EncoderInfo`, `EncoderVendor` (`nvidia|amd|intel|microsoft|other`), `UpdateClipRequest`, `DeleteClipRequest`, `SettingsError {field, message}` (save_settings validation errors), `ClipQuery` all fields optional (limit default 50, max 200).
12. `SteamId`: string of an individual SteamID64; floats may be `null` on read (treat as fallback), `TimeWindow` `end_ms > start_ms`.
13. `TelemetryAck.ignored`, `PageQuery`, `Health` (only if mirrored).
14. `apps/desktop/src-tauri/Cargo.toml` `rust-version = "1.85"` → `1.89` to match the workspace.

Admin (`apps/admin/src/api/{contracts,decoders,errors}.ts`, `auth/deviceFlow.ts`):
1. `auth/deviceFlow.ts`: handle `200 {status:"slow_down", interval_s}` (adopt `interval_s`), keep 429 `rate_limited` handling.
2. Decoders: `region`/`teamFormat` must map unknown strings to `"other"` instead of failing; `HighlightKind` accepts `{type:"unknown"}`; tolerate a missing `LiveTeam.alive` if decoded.
3. `errors.ts`: `ApiErrorCode` union incl. `duplicate_clip`, `unknown` fallback.
4. `RegisterServerRequest.region` is strict server-side: only `na|eu|other`.
5. Highlights: `verified` is true only for server-authored highlights (no UI change; filter semantics unchanged).

### 6. Outstanding / dependencies
* T2.2 (backend): withhold `feed_event` during live rounds and emit `round_ended`; staff/spectator views may carry `alive` after the round; match linkage on late highlight resolution (upload completion currently copies the highlight but not the match context).
* Audio/recorder owner: exclude voice/mic from the Mix track unless `include_voice_in_mix`; fill `RecorderStatus.audio` (capture currently sends `[]`).
* Uploader/desktop owner: strip Voice/Mic tracks unless `upload_voice_tracks` (ADR-0013).
* Plugin (Agent 05): migrate `match_key` to UUIDv7 (recommended, not required).
* Deprecated `RegisterClipRequest.highlight` (read-only alias) can be removed one release after the desktop ships `highlight_id`.
* CI: add an MSRV (1.89) check job (Agent 13).

### 7. Verification
All green on toolchain 1.97 (Linux, PostgreSQL 16 local):
* `cargo fmt --all --check` — clean.
* `cargo clippy --workspace --all-targets -- -D warnings` — clean (also clean for
  `--target x86_64-pc-windows-msvc -p csl-capture -p csl-audio`).
* `cargo test --workspace --no-fail-fast` — 403 passed, 0 failed, 11 ignored (pre-existing
  ignores: 6 E2E skeleton tests (T2.6), SEC-016 (Agent 05), 3 release-only benchmarks/sims, 1 doctest).
* `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio --all-targets` — clean.
* Golden fixtures regenerated with `UPDATE_FIXTURES=1` and reviewed (diff = the ADR-0011 wire
  changes only).
