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

## 2026-12-07 — T2.32 SEC-305 contract groundwork (shared audio names, file check) and P-H4

Base `6892acf`. Branch `worktree-agent-a7b4f92140a198790`. All changes are additive and
lead-pre-approved under ADR-0011. `PROTOCOL_VERSION` stays 1.

### Tasks completed
1. **Shared audio track name vocabulary** (`crates/csl-contracts/src/audio_names.rs`, re-exported
   as `csl_contracts::audio_names`). It contains pure functions only:
   * `audio_track_handler_name(role: AudioRole, sources: &[AudioRole]) -> String`. `sources` is
     read as a set: order and duplicates are ignored, and `Mix` entries are ignored. I checked it
     byte for byte against `csl_capture::mux::handler::audio_handler_name` for all 32
     role × source-set combinations, using a temporary test that I did not commit. The writer
     takes no `GameAudioMode`: it derives `Game (system loopback)` from sources = {Game, Voice},
     so the signature has no mode parameter.
   * `parse_audio_handler_name(&str) -> Option<AudioHandlerName { role, sources:
     Option<Vec<AudioRole>> }>`. It accepts canonical names only. `sources` is `None` only for
     the legacy bare `Mix`. `AudioHandlerName::may_contain` / `may_contain_private_audio` use
     the same rule as `AudioTrackInfo`.
   * `classify_audio_handler_name(&str) -> AudioNameClass { Clean, Private, Unrecognised }`.
     `AudioNameClass::may_contain_private_audio()` is true for both Private and Unrecognised.
   * `audio_handler_vocabulary()` returns the 20 names the writer can produce. The constants are
     `LEGACY_MIX_HANDLER_NAME`, `GAME_SYSTEM_LOOPBACK_HANDLER_NAME` and
     `MAX_AUDIO_HANDLER_NAME_LEN = 64`.
   * **Matching decision (documented in the module):** names must match byte for byte. Matching
     is case-sensitive, nothing is trimmed and only the canonical spelling is accepted. Readers
     pass the name up to the first NUL. Names longer than 64 bytes are unrecognised without
     being parsed. Every unrecognised name counts as private.
   * **Comparison with the server's `classify_audio_name`**, using a temporary test that I did
     not commit: the two agree on all 21 recognised names (20 vocabulary names plus bare `Mix`).
     The contract is stricter only on non-canonical spellings the writer never produces.
     `Game (none)`, `Game (Game)` and `Mix (Game + Game)` are Clean on the server and
     Unrecognised (private) here. `Voice (Game)`, `Mix (Voice + Game)`, `Game (Game + Voice)`
     and `Voice (none)` are Private on the server and Unrecognised here: still private, but
     counted as unrecognised.
2. **`AdminClipItem.file_audio_check: Option<FileAudioCheck>`** (`api.rs`). It has
   `#[serde(default)]` and is omitted when `None`. `None` means not checked: the clip is not
   uploaded, the check is pending, the object is gone, the clip predates T2.32, or the backend
   is older.
   * `FileAudioCheck { outcome: FileAudioCheckOutcome, contains_private_audio: Option<bool>
     (None = could not tell), declared_understates: bool, unrecognised_tracks: u32 }`.
   * `FileAudioCheckOutcome` is `checked | beyond_scan_limit | no_moov | truncated | malformed`,
     plus `#[serde(other)] unknown`. These are the server scanner's `UnknownReason` values plus
     `checked`. I left out `not_checked` on purpose: an absent field already means that, and two
     encodings for one state would be ambiguous.
   * Helpers: `FileAudioCheck::from_audio_track_names(declared_private, names)` classifies with
     `audio_names`, fails closed and counts unrecognised tracks. `FileAudioCheck::unreadable(outcome)`
     covers files that could not be read. `FileAudioCheck::effective_contains_private_audio(declared,
     Option<&check>)` returns declared OR found.
   * `AdminClipItem.contains_private_audio` stays the effective flag. The new field is staff-only:
     it is not on `ClipMetadata`, `AccountClipState` or any player type.
3. **P-H4.** `RecorderStatus.encode_latency_histogram: Option<LatencyHistogram>` has
   `#[serde(default)]` and is omitted when `None`. `LatencyHistogram { p50_us, p95_us, p99_us,
   max_us: u32, samples: u64 }` has every field `#[serde(default)]`, plus `is_consistent()`.
   * **Deviation from the brief:** `encode_latency_us` already exists as a `u64` (EWMA mean). The
     desktop, the perf tool and the fixtures all use it, so changing its type would be a breaking
     change. The histogram is a new field beside it, and the mean is unchanged.
   * **Window:** samples whose measurement completed in the last `ENCODE_LATENCY_WINDOW_MS` =
     10 000 ms. Data may age out in buckets of up to 1 s, so the window is 10–11 s. Reading a
     status does not reset it: every reader sees the same rolling view. It starts empty when
     buffering starts.
   * **Precision:** percentiles are nearest-rank and may be rounded up to the bucket bound, by at
     most 1/16 or 1 µs. They are never below the true value. `max_us` is exact. Values saturate
     at `u32::MAX`.
4. **Fixtures.** I added sample builders to `tests/integration/src/contract_cases.rs` (the fixture
   generator) and generated 13 new fixtures with `UPDATE_FIXTURES=1`:
   * `api/admin_clip_item_file_audio_understated`
   * `api/file_audio_check_{checked_understated,checked_clean,checked_unrecognised,beyond_scan_limit}`
   * `api/file_audio_check_outcome_{checked,beyond_scan_limit,no_moov,truncated,malformed,unknown}`
   * `recorder/latency_histogram`
   * `recorder/status_encode_latency_histogram`

   No existing fixture changed, because both new fields are omitted when `None`.
5. **Docs.**
   * DECISIONS.md: an ADR-0011 note listing the T2.32 additive fields, and ADR-0013
     Amendment 3. The amendment covers: one vocabulary in csl-contracts; the server file check
     is staff-visible; effective flag = declared OR found; unreadable keeps the declared value;
     the server never rejects, it records and warns.
   * API.md: an `AdminClipItem.file_audio_check` note in the admin queue row, a new
     "Server file audio check" section, and the `encode_latency_histogram` semantics under
     Recorder IPC.
   * ARCHITECTURE.md §5: one bullet on the shared names.

### Commits
| Commit | Summary |
|---|---|
| cae7fe1 | contracts: shared MP4 audio handler-name vocabulary (SEC-305) |
| 88e6147 | contracts: staff-only AdminClipItem.file_audio_check (SEC-305) |
| c5ac080 | contracts: RecorderStatus.encode_latency_histogram (P-H4) |
| 3813588 | contracts: golden fixtures for file_audio_check and encode_latency_histogram |
| 8a61f1e | contracts: document T2.32 fields, ADR-0013 amendment 3, API file audio check |

### Files
* New: `crates/csl-contracts/src/audio_names.rs` and 13 fixture files under
  `tests/integration/fixtures/contracts/{api,recorder}/`.
* Modified: `crates/csl-contracts/src/{lib.rs,api.rs,recorder.rs}`,
  `tests/integration/src/contract_cases.rs`, `DECISIONS.md`, `API.md`, `ARCHITECTURE.md`, and
  this report.

### Tests
The new fields break three struct literals outside my paths (listed under "Dependencies"
below), so **the branch head does not compile `csl-capture`, `csl-api` or the
`contract_props` test on its own**. I ran the workspace verification with a temporary overlay
that adds exactly those three one-line `None` fields (6 lines including comments), then
reverted it. None of the overlay is committed.
```
cargo fmt --all --check                                  -> exit 0
cargo clippy --workspace --all-targets -- -D warnings    -> exit 0 (Finished)
CSL_DATABASE_URL=postgres://postgres:postgres@localhost:5432/csl_test cargo test --workspace
                                                         -> exit 0; 61 test binaries: 660 passed, 0 failed, 11 ignored
  csl-contracts lib:  test result: ok. 46 passed; 0 failed
  contract_fixtures:  test result: ok. 15 passed; 0 failed
  contract_props:     test result: ok. 20 passed; 0 failed
  csl-api lib:        test result: ok. 54 passed; 0 failed
  t29_backend (PG):   test result: ok. 5 passed; 0 failed
  security_round3:    test result: ok. 16 passed; 0 failed
cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio -> Finished (with overlay)
```
Without the overlay, `cargo test -p csl-contracts` (46 passed) and
`cargo test -p csl-integration-tests --test contract_fixtures` (15 passed) pass on the branch
as committed. I did not run the TS apps, because `apps/` is not mine.

### Outstanding issues
* The branch head needs the three one-line compile fixes below before `cargo test --workspace`
  compiles. The lead should apply them at integration, or have the owners do it.
* No consumer uses `audio_names` yet. The recorder and the server still have their own copies,
  which match today; see the comparison above.
* `apps/desktop/src-tauri/fixtures/samples.rs:529` (`status_live`) is a full `RecorderStatus`
  literal and will fail to compile once that package builds against these contracts.

### Dependencies on other agents
**Compile fixes needed at integration (exact lines; full patch in the overlay used for
verification):**
* `crates/csl-capture/src/engine/mod.rs`, in `status()`, after `game_audio_mode: ...`, add
  `encode_latency_histogram: None,` (Agent 02 until P-H4 is wired).
* `services/api/src/admin.rs`, in `item_from_row`, add `file_audio_check: None,` (Agent 08
  until SEC-305 is persisted).
* `tests/integration/tests/contract_props.rs`, in the `RecorderStatus` strategy, add
  `encode_latency_histogram: None,`; in `admin_clip_item()`, add `file_audio_check: None,`
  (Agent 12; a better follow-up is a real `opt(...)` strategy for both).
* `apps/desktop/src-tauri/fixtures/samples.rs` `status_live()`: add
  `encode_latency_histogram: None,` or a sample (Agent 07).

**Agent 02 (csl-capture), SEC-305 switch:**
1. In `mux/handler.rs`, delete `label`, `list`, the body of `audio_handler_name` and the body of
   `parse_audio_handler_name`.
2. Implement `audio_handler_name(role, sources)` as
   `csl_contracts::audio_names::audio_track_handler_name(role, &sources.roles().collect::<Vec<_>>())`.
3. Implement `parse_audio_handler_name(name)` as
   `audio_names::parse_audio_handler_name(name).map(|n| (n.role, n.sources.map(SourceSet::from_iter)))`.
4. Replace `GAME_SYSTEM_LOOPBACK` with `audio_names::GAME_SYSTEM_LOOPBACK_HANDLER_NAME`.
5. The existing round-trip and rejection tests should pass unchanged. Every rejected name in
   them is also rejected by the contract.

**Agent 02, P-H4:**
1. Replace nothing. Keep `latency_ewma_us`.
2. Add a fixed ring of 10–11 one-second log-linear histograms on the capture thread. The
   resolution must be at most 1/16 relative error, with no allocation per frame. Feed it from
   the same `record_latency` call.
3. In `status()`, set `encode_latency_histogram: Some(..)` when `samples > 0` within
   `ENCODE_LATENCY_WINDOW_MS`, and clear the ring when buffering starts.
4. `tools/perf` (Agent 10) can then report p95/p99 (BENCHMARKS H4).

**Agent 08 (services/api), SEC-305:**
1. In `mp4_tracks.rs`, replace `classify_audio_name`, `role_of` and `NamePrivacy` with
   `csl_contracts::audio_names::classify_audio_handler_name` / `AudioNameClass`.
2. Replace `FileAudioVerdict`, `file_verdict` and `reconcile` with
   `FileAudioCheck::from_audio_track_names(declared, tracks.iter().filter(|t| t.is_audio()).map(|t| t.name.as_str()))`.
   For `Layout::Unknown(r)`, use `FileAudioCheck::unreadable(..)`, mapping BeyondLimit to
   `BeyondScanLimit`, NoMoov to `NoMoov`, Truncated to `Truncated` and Malformed to
   `Malformed`.
3. Use `FileAudioCheck::effective_contains_private_audio(declared, check.as_ref())` for the
   item flag.
4. Update `names_match_the_recorder_vocabulary`:
   * `Voice (Game)` and `Game (Game + Voice)` now expect `Unrecognised`, not `Private`.
   * Add `Game (none)`, `Game (Game)` and `Mix (Game + Game)` as `Unrecognised`.
5. Persist the check. Store `outcome`, `contains_private_audio`, `declared_understates` and
   `unrecognised_tracks` in a forward-only migration, for example a nullable JSONB
   `file_audio_check` column. Fill it from the SHA-256 verifier's stream tap.
6. Return it in `item_from_row`. Log at warn when `declared_understates`. Never reject.
7. Do not add it to `AccountClipState` or any player response.

**Agent 12 (tests):** add a `covered::<FileAudioCheckOutcome, _>("api/file_audio_check_outcome_", ..)`
exhaustive match in `contract_fixtures.rs`, and `opt(..)` proptest strategies for the two new
fields.

**Agent 07 (desktop) and Agent 09 (admin), TS mirrors.** The writer always emits all four
`FileAudioCheck` fields. The desktop's strict golden-fixture schema will see the new
`recorder/status_encode_latency_histogram` fixture.
```ts
// apps/desktop/src/lib/contracts.ts
export interface LatencyHistogram {
  p50_us: number; p95_us: number; p99_us: number; max_us: number;
  /** Encoded frames in the rolling 10 s window. */
  samples: number;
}
export interface RecorderStatus {
  // ...existing fields...
  /** P-H4: omitted when no frame was encoded in the window or the recorder is older. */
  encode_latency_histogram?: LatencyHistogram | null;
}
// apps/desktop/src/test/contractSchemas.ts (inside appStatus.recorder)
encode_latency_histogram: opt(nullable(obj({
  p50_us: int, p95_us: int, p99_us: int, max_us: int, samples: int,
}))),

// apps/admin (AdminClipItem mirror)
export type FileAudioCheckOutcome =
  | 'checked' | 'beyond_scan_limit' | 'no_moov' | 'truncated' | 'malformed' | 'unknown';
export interface FileAudioCheck {
  outcome: FileAudioCheckOutcome;
  /** From the file; null = could not tell (outcome !== 'checked'). */
  contains_private_audio?: boolean | null;
  /** File may carry voice/mic but the client declared it clean: show "declared vs found". */
  declared_understates?: boolean;
  /** Audio tracks with names the recorder never writes (each counts as private). */
  unrecognised_tracks?: number;
}
export interface AdminClipItem {
  // ...existing fields...
  /** SEC-305, staff-only. Omitted when the file was not checked. */
  file_audio_check?: FileAudioCheck;
}
```

### Recommended next steps
1. Lead: merge, and apply the three compile one-liners in the same integration commit.
2. Agents 02 and 08: switch to `csl_contracts::audio_names` (steps above). After that, the
   recorder and server copies of the rules can no longer drift apart.
3. Agent 08: persist and expose `file_audio_check`. Agent 09: show "declared vs found" and the
   outcome in the clip detail.
4. Agent 02: wire the P-H4 histogram. Agent 10: record encoder p95/p99 in BENCHMARKS.md once
   it reports.

## 2026-12-07 — T2.40 ADR-0016 (F-64 monitoring credential) and ADR-0017 (F-54/m-9 refresh retry window)

Base `280d7da`. Both ADRs are **Accepted (lead approval required before implementation)**.
Contracts are additive (ADR-0003/0011 rules); `PROTOCOL_VERSION` stays 1; no existing fixture
changed.

### Tasks completed
1. **Code check for F-64.** I read `services/api/src/admin.rs` (`storage`,
   `telemetry_stats`), `auth/mod.rs`, `auth/routes.rs` (refresh, logout), `audit.rs`,
   `crypto.rs`, `ratelimit.rs` (`client_ip`, `ip_bucket`), `maintenance.rs` (`prune`),
   `app.rs` routes and the migrations for `token_families`, `refresh_tokens`, `access_tokens`
   and `audit_log`.
   * **`GET /v1/admin/storage` contains personal data:** `StorageAnalytics.top_users[]` holds
     `user_id`, `display_name` and per-user clip count/bytes (top 10 by volume).
   * **`GET /v1/admin/stats/telemetry` has no per-user data:** it holds game-server ids and
     counters, and `state.players` is a count. It is served from the ≥ 60 s delayed snapshot.
   * The ADR therefore gives the monitor its own allow-list type, `MonitoringStorageHealth`
     (no `top_users`, no `by_day`). It is served at `/v1/monitor/storage`; the admin path does
     not empty fields for a monitor.
2. **ADR-0016** (DECISIONS.md). Monitoring credential, 7 decision points:
   * Principal, namespace `/v1/monitor/{storage,telemetry}`, prefix refusal in
     `authenticate_token`. That function covers every bearer route and the realtime upgrade, so
     a route added later is closed to the credential by default.
   * Token format and SHA-256 hashing; lifetime of 1–90 days with rotation and revocation; a
     rate limit of 30/min per credential; audit actions `create`/`revoke`/`use`/`rejected`.
   * Alternatives: a static env token (rejected, with reasons), a service account, principal
     dispatch on the same path, and public or IP-allow-listed access.
   * Checklists: Agent 08 (migration SQL, extractor, exact routes, admin endpoints, 8 test
     groups including a route sweep that fails when `app.rs` gains an unlisted route),
     Agent 09 (UI) and Agent 13 (runbook and script).
3. **ADR-0017** (DECISIONS.md). Refresh rotation:
   * **m-9** is code-review-2026-12 m-9 (a lost refresh response revokes the family).
     **Concurrency:** the desktop already single-flights in-process and the tray is the same
     process, so it is not affected. A duplicated admin tab copies `sessionStorage` and is
     affected.
   * **Decision:** keep reuse detection and add an **idempotent** retry window (default 60 s,
     `0` = today's behaviour). The replay returns the *same* pair, under six conditions,
     including the same IP bucket, an unused successor and no window use on the previous
     rotation.
   * **Hashed-only storage** is kept by HMAC-deriving successors from `(K_r, nonce, R0)`. The
     nonce is erased after the window, so no fork is created and nothing stored can recreate a
     token later.
   * The ADR includes the decision table, threats with the accepted residual, rejected
     alternatives ("no window", sibling pairs, "supersede" kept as the fallback, encrypted
     successor), Agent 08 migration, steps and 9 test groups, and Agent 07/09 client rules (a
     10 s refresh timeout and a 30 s retry budget with the same token).
4. **Contracts** (`crates/csl-contracts/src/monitoring.rs`, new; `ids.rs`
   `MonitoringCredentialId`; `lib.rs` module list):
   * Token helpers: `MONITORING_TOKEN_PREFIX`, `is_monitoring_token` and
     `MonitoringToken::{parse, format}`. Parsing is strict (lowercase hex id, 43-char base64url
     secret, 84 characters) and `Debug` redacts the secret.
   * Request and response types: `MonitoringCredentialCreateRequest` (`validate`,
     `effective_days`), `MonitoringCredentialStatus` (`at`, `#[serde(other)] unknown`),
     `MonitoringCredentialSummary`, `MonitoringCredentialCreated` (`Debug` redacts the token),
     and `MonitoringStorageHealth` with `From<&StorageAnalytics>`.
   * Limits: `MONITORING_CREDENTIAL_{DEFAULT,MAX}_DAYS` = 90,
     `MAX_MONITORING_CREDENTIAL_NAME_CHARS` = 64, `MAX_ACTIVE_MONITORING_CREDENTIALS` = 5.
   * 6 unit tests.
   * ADR-0017 needs no contract change.
5. **Fixtures:** 13 new golden fixtures `tests/integration/fixtures/contracts/api/monitoring_*`,
   built from new cases in `tests/integration/src/contract_cases.rs` (new cases, two sample
   helpers and one `use` line only). The fixture token's secret is the literal placeholder
   `FIXTURExONLYxNOTxAxREALxSECRETxxxxxxxxxxxxx`.
6. **API.md:** the refresh row notes the planned ADR-0017 behaviour; rows for
   `/v1/monitor/{storage,telemetry}` and the three `/v1/admin/monitoring-credentials` endpoints
   are all marked **planned (ADR-0016)**; there is a "Monitoring credentials" paragraph.
   **ARCHITECTURE.md §8:** one planned-auth note.

### Commits
| Commit | Summary |
|---|---|
| c8713f0 | contracts: monitoring credential DTOs and monitor storage view (ADR-0016, planned) |
| 2ba3869 | docs: ADR-0016 monitoring credential and ADR-0017 refresh retry window |
| (this report) | docs: AGENT-01 T2.40 report |

### Files
* Created: `crates/csl-contracts/src/monitoring.rs`, and 13 files
  `tests/integration/fixtures/contracts/api/monitoring_*.json`.
* Modified: `crates/csl-contracts/src/{ids,lib}.rs`, `tests/integration/src/contract_cases.rs`,
  `DECISIONS.md`, `API.md`, `ARCHITECTURE.md`, this report.

### Tests
* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets -- -D warnings`: `Finished`, no warnings.
* `cargo test -p csl-contracts monitoring`: 6 passed.
* `cargo test -p csl-integration-tests --test contract_fixtures` (after
  `UPDATE_FIXTURES=1`): 15 passed. The update run itself reports `no_orphan_fixture_files`
  failed: the check runs in parallel with the fixture writes, and it passes on the normal run.
* `cargo test --workspace --no-fail-fast` (PG 16 `main` running, no moto, so the S3 emulator
  tests skip): **694 passed, 0 failed, 12 ignored**, exit 0.
* Not run: the pnpm suites (not my paths). From reading the code, two of them **will fail until
  the one-liners below are applied**: the desktop `goldenContracts.node.test.ts` (unclassified
  golden files) and the admin `fixturesSync.test.ts` (copies missing).

### Outstanding issues
* Nothing is implemented server-side. Both ADRs wait for lead approval.
* ADR-0017's derived successors depend on `CSL_SECRET_KEY`, so a key change inside a 60 s window
  revokes the affected sessions (fail closed, rare).
* The ADR-0017 window helps a duplicated admin tab only once (rule (f)); a full fix is the
  admin `BroadcastChannel` item.
* Two consecutive lost refresh responses still sign the user out (rule (f)). This is
  intentional: it bounds how long an attacker on the same network can share a session
  undetected.
* `TokenPair` derives `Debug` with raw tokens (existing). The new monitoring types redact. I
  could change `TokenPair` to a manual `Debug` later without a wire change, if the lead wants.

### Dependencies on other agents
* **Agent 07 (needed for green CI with this merge):** in
  `apps/desktop/src/lib/goldenContracts.node.test.ts` `NOT_MIRRORED`, add `monitoring_\w+` to the
  staff-API rule, e.g. `/^api\/(admin_clip_item_\w+|sha256_verification_\w+|file_audio_check_\w+|monitoring_\w+)\.json$/`.
  ADR-0017 client rules (after lead approval): a refresh-specific timeout, a retry budget with
  the same token, and never dropping a received pair (checklist in the ADR).
* **Agent 09 (needed for green CI with this merge):** `pnpm fixtures:sync`. After approval:
  the monitoring credentials page (ADR-0016 checklist) and the refresh retry budget (ADR-0017).
* **Agent 08 (after approval):** the ADR-0016 phase 1 and ADR-0017 checklists. Request API.md
  "planned" removal from Agent 01 when done.
* **Agent 13 (after ADR-0016 phase 1 is deployed):** rewrite the ops-alerting.md Credential
  section and `poll-admin-alerts.sh` (checklist in the ADR); add a secret-scanning pattern.
* **Agent 11:**
  * SECURITY.md threat-model rows: the monitoring credential (no-oracle 401, prefix refusal,
    allow-list view) and the ADR-0017 accepted residual.
  * Privacy inventory: `monitoring_credentials.last_used_ip`, `created_by` and the display name
    (admin-only); `refresh_tokens.used_ip_mac` is an HMAC, erased after the window.
* **Lead:** approve or reject both ADRs. For ADR-0017, explicitly accept the derived-token
  amendment to ADR-0010 and the same-network residual, or choose the "supersede" fallback.

### TypeScript shapes for Agent 09 (apps/admin)
```ts
export type MonitoringCredentialStatus = 'active' | 'expired' | 'revoked' | 'unknown';

/** POST /v1/admin/monitoring-credentials (admin, recent login; 403 reauth_required). */
export interface MonitoringCredentialCreateRequest {
  /** 1..=64 chars after trim, no control characters. */
  name: string;
  /** 1..=90; omit for the default 90. */
  expires_in_days?: number;
}

/** GET /v1/admin/monitoring-credentials → MonitoringCredentialSummary[] (newest first). */
export interface MonitoringCredentialSummary {
  id: string; // uuid
  name: string;
  status: MonitoringCredentialStatus; // unknown strings → 'unknown'
  created_at: number; // Unix ms
  created_by: string | null; // user uuid; null after the creator's account was deleted
  created_by_name?: string;
  expires_at: number;
  last_used_at?: number;
  last_used_ip?: string;
  revoked_at?: number;
}

/** 201 response. `token` is shown once: keep it in component state only, never in storage. */
export interface MonitoringCredentialCreated {
  credential: MonitoringCredentialSummary;
  token: string; // csl_mon_<32 hex>.<43 base64url>
}
// DELETE /v1/admin/monitoring-credentials/{id} → 204 (idempotent), 404 unknown.

/** GET /v1/monitor/storage (also readable with an admin token). */
export interface MonitoringStorageHealth {
  total_clips: number;
  uploaded_clips: number;
  total_bytes: number;
  verified_clips: number;
  uploads_in_progress: number;
  uploads_aborted: number;
  sha256_pending: number;
  sha256_oldest_pending_at?: number;
  maintenance_job_panics: number;
}
```

### Recommended next steps
1. Lead: decide on both ADRs. Merge this branch together with the Agent 07 regex and the
   Agent 09 fixture sync.
2. Agent 08: ADR-0016 phase 1, so ops can use `curl` to replace the weekly staff re-login.
   Then ADR-0017 together with Agent 07's client retry rules.
3. Agent 09: the credentials page. Agent 13: the runbook switch.

## 2026-12-07 — T2.47 ADR-0017 amendment after the Agent 11 design review (RC-1..RC-10)

### Tasks completed
* Amended ADR-0017 in place with all required changes of
  `docs/reviews/adr-0017-design-review-2026-12-07.md`, per the binding lead decision
  (RC-1 accepted, RC-2..RC-10 accepted, "supersede" kept as the documented rejected alternative).
  Status line: "Accepted (amended after Agent 11 review T2.45; lead approved for implementation
  2026-12-07)".
  * RC-1: `K_e` is a random in-memory key ring (current + previous, rotated every G, each key
    ≤ 2G, zeroized, never persisted or derived from `CSL_SECRET_KEY`); epoch id stored on the
    row; `key_unavailable` on restart or another instance. The `CSL_SECRET_KEY` derivation is
    now listed as a rejected alternative (D17-01).
  * RC-2: condition (g) (`access_tokens.first_used_at IS NULL`), reason `access_used`.
  * RC-3: window armed only on a global-unicast, non-proxy address; reason `not_armed`;
    `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP`.
  * RC-4: synchronous erasure on rotate of the successor and on every revocation path; `prune`
    as backstop; the "≤ about 11 min" claim removed.
  * RC-5: new Decision 6 with the lock order and the fresh family read.
  * RC-6: audit once per token, counters, `no-store`.
  * RC-7: `"csl/refresh-successor/v2" ‖ 0x00 ‖ label ‖ epoch_be64 ‖ N ‖ R0`, one-byte labels,
    43-byte `R0`, constant-time compare.
  * RC-8: shared-address and multi-instance threat text; D17-01/D17-03 threat corrections.
  * RC-9: `CSL_REFRESH_GRACE_S` 0 or 30..=120 and below the access TTL, **default 0**, runbook
    gate.
  * RC-10: 408 in the desktop and admin retry sets; admin cross-tab Web Locks + `BroadcastChannel`
    keyed by SHA-256 of the old refresh token, never carrying it.
  * Checklists for Agents 08, 07, 09, 13 and a note for Agent 11 rewritten; a separate list of
    present-day fixes independent of the window (D17-04 (i), D17-11 → T2.48; D17-09 → T2.49).
* API.md: refresh row rewritten (default off, arming, (g), restart behaviour, 408 retry,
  `no-store` being added in T2.48); device-token row notes `no-store` (T2.48).
* DECISIONS.md ADR-0010: "Amended by ADR-0017" cross-reference note. ARCHITECTURE.md: the planned
  ADR-0017 bullet updated to the ephemeral key ring and the default-off gate.
* No contract change: `csl-contracts` untouched, no wire change (ADR-0003).

### Design details I had to add beyond the review text (please confirm, lead / Agent 11)
1. **`successor_armed boolean NOT NULL DEFAULT false`** column. Without it the server cannot
   tell `not_armed` (never armed) from `no_nonce` (armed, nonce erased), because both leave the
   three columns NULL. The all-or-none CHECK also requires `successor_armed` when the columns
   are set.
2. **Epoch id is a random 63-bit value**, not a counter: a counter restarting at 0 after a
   restart (or on a second instance) would match a stored epoch and give `derivation_mismatch`
   instead of `key_unavailable`.
3. **Reason evaluation order** (a), (b), not_armed, no_nonce, key_unavailable, (c), (f), (e), (g):
   `key_unavailable` must precede `ip_mismatch` because the IP MAC is keyed by `K_e`.
4. **Lock order made deadlock-free.** As literally written in RC-4/RC-5, two cycles exist:
   (i) a replay holding `R0` then the family row (from `clamp_staff_family`'s UPDATE) and waiting
   for `R1 FOR SHARE`, against a rotation of `R1` holding `R1` and waiting for the family row;
   (ii) erasure of the predecessor or of all family tokens, which locks against chain order.
   The ADR now says: lock the successor `FOR SHARE` *before* the family row, and every erasure
   selects its rows `FOR UPDATE SKIP LOCKED` (skipped rows fall to a later revocation, `prune`
   and the 2G key expiry). A test runs both orders repeatedly.
5. **Cost of (g), documented as a threat row:** a stale duplicate processed by the server after
   the client's retry succeeded and `A1` was used (a request stalled 10–30 s inside the server)
   now revokes, which is today's behaviour. Rare with the client rules, but it is a narrowing of
   the idempotency the first version had.
6. **Admin duplicated tabs:** with (g) the window practically never covers a duplicated tab
   (the sibling uses `A1` at once), so Web Locks + `BroadcastChannel` are the only fix. Kept as
   "recommended" per RC-10's wording; the lead may want to make it a task.
7. IP MAC input `"csl/refresh-ip/v2" ‖ 0x00 ‖ bucket` (domain-separated from the token labels).

### Commits
* `ddeb7d0` docs: amend ADR-0017 with Agent 11 review changes RC-1..RC-10 (T2.47)
* (this report) docs: T2.47 report section

### Files
* Modified: `DECISIONS.md` (ADR-0010 note, ADR-0017 rewritten in place), `API.md` (auth rows),
  `ARCHITECTURE.md` (planned ADR-0017 bullet), `docs/agents/AGENT-01-architecture.md`.

### Tests
* `cargo fmt --all --check`: clean (no output). Docs-only change otherwise; no code touched.

### Outstanding issues
* The six-item "design details" list above needs confirmation; Agent 11 may want to re-read
  Decision 6 (lock order) before Agent 08 starts.
* API.md marks `no-store` on `POST /v1/auth/device/token` as "being added, T2.48": the lead's
  D17-11 item says "token responses"; if T2.48 covers only `/v1/auth/refresh`, tell me and I
  will narrow the device-token row.

### Dependencies on other agents
* **Agent 08:** T2.48 present-day fixes (fresh family read after the row lock; `no-store` on
  refresh 200/401 and device-token responses). The window itself per the ADR-0017 checklist,
  with `CSL_REFRESH_GRACE_S` defaulting to 0.
* **Agent 07:** T2.49 `set_tokens` fix (adopt the new pair in memory on store failure); the
  refresh timeout/retry rules including 408.
* **Agent 09:** retry set including 408; cross-tab Web Locks + `BroadcastChannel` keyed by
  SHA-256 of the old refresh token.
* **Agent 13:** runbook section and gate (verify the real client IP in an audit row per
  deployment before setting `CSL_REFRESH_GRACE_S`; ship 0 until then); `.env.example` comments.
* **Agent 11:** update the SECURITY.md ADR-0017 rows to the amended residual and threats.
* **Lead:** TASKS/PROGRESS/CHANGELOG entries for T2.47; confirm the design details above.

### Recommended next steps
1. Lead merges this; Agent 08 lands T2.48 and Agent 07 T2.49 now (independent of the window).
2. Agent 11 skims Decision 6 and the reason order; then Agent 08 implements the window behind
   `CSL_REFRESH_GRACE_S=0`, together with Agent 07/09 client rules.
3. Agent 13 writes the runbook gate before any deployment turns G on.

## 2026-12-07 — T2.54: ADR-0017 follow-up review edits RE-1..RE-4

### Tasks completed
Applied the lead-approved edits from the "T2.51 follow-up" section of
`docs/reviews/adr-0017-design-review-2026-12-07.md` to ADR-0017 in `DECISIONS.md`:
* **RE-1:** `prune` added to Decision 6's `FOR UPDATE SKIP LOCKED` erasures; checklist 6 is
  now the `UPDATE … WHERE id IN (SELECT id … FOR UPDATE SKIP LOCKED)` statement; checklist 3
  notes that PostgreSQL's `UPDATE` has no `SKIP LOCKED` clause, so every erasure uses the
  subselect form.
* **RE-2:** the (d) branch (401 without revocation) runs the family-wide `SKIP LOCKED` erasure
  and commits instead of rolling back (checklist 3; Decision 3's Erasure bullet lists the (d)
  branch too). Decision 6's "erased by a later revocation or `prune`" replaced with the
  review's text (holder-side erasure, `prune` as backstop). Checklist 9 Erasure test gains the
  logout-during-replay case.
* **RE-3:** Decision 6 gains the pre-existing cascade-delete deadlock paragraph (prune family
  delete / account deletion; only revoked or >24 h expired families; 40P01 costs a retry).
  Checklist 9 Race test is now the rotate × replay × logout × revoke-all × prune matrix, both
  orders, no 40P01 (prune here meaning the nonce erasure of checklist 6).
* **RE-4:** notes a–f folded into checklist 3 as a sub-list; RE-4c also added to the
  `not_armed` reason test.
* Header status and lead note mention the T2.51 review and T2.54.

### Commits
* `5be3624` docs: apply ADR-0017 follow-up review edits RE-1..RE-4 (T2.54)
* (this report) docs: T2.54 report section

### Files
* Modified: `DECISIONS.md` (ADR-0017 only), `docs/agents/AGENT-01-architecture.md`.
* `API.md` and `ARCHITECTURE.md` checked: they say nothing about erasure, locking or prune, so
  nothing became wrong; unchanged.

### Tests
* `cargo fmt --all --check`: clean (no output). Docs-only change.

### Outstanding issues
* None. The race-matrix wording scopes "no 40P01" to prune's nonce erasure, because the
  cascade family delete is the accepted RE-3 exception; Agent 11 may confirm in the PR review.

### Dependencies on other agents
* **Agent 08:** implement per the updated checklist (3, 6, 9), including RE-4 a–f.
* **Agent 11:** check RE-4 in the implementation PR review.
* **Lead:** TASKS/PROGRESS/CHANGELOG entries for T2.54.

### Recommended next steps
1. Agent 08 starts the window implementation behind `CSL_REFRESH_GRACE_S=0`.

## 2026-12-07 — T2.62: ADR-0018 running more than one API instance (F-08d)

### Tasks completed
* Read the code at `b8f0cb1` and listed every piece of in-process state and every periodic job
  in `services/api/src`, with file:line. There are 16 rows; row 16 lists what is already safe
  because it lives in the database.
* Wrote **ADR-0018** in DECISIONS.md, status **Proposed**. It needs lead approval, and I ask
  Agent 11 to review it first.
* Findings beyond the brief:
  * **Highlight engine (row 6).** It is per-server in-memory state. With N > 1, one server's
    event stream is split across instances. Detections go wrong, and every instance restores and
    overwrites *all* snapshots. Of all the rows, this one hurts correctness most.
  * **`HighlightDetected` (row 3b).** It is delivered only to a socket on the instance that
    finalized it, and nothing redelivers it. A miss is a lost auto-clip: about half of them at
    N = 2.
  * **`ClipQuarantined` (row 3c).** It is local to the verifier's instance.
  * **Monitoring counters (rows 7, 10).** `maintenance_job_panics` and the SEC-307 engine stats
    are per instance, so the alert poller reads a random instance.
  * **Refresh counter log (row 12).** It is coupled to the prune arm, so it would stop on
    instances that are not the leader.
  * **Dev memory store (row 15).** It must never run with N > 1.
* The design uses PostgreSQL only:
  * **Mode switch.** `CSL_CLUSTER_MODE=single|postgres`; `single`, the default, is unchanged.
    There is a mixed-mode guard lock and a startup probe that refuses a transaction pooler.
  * **Fan-out.** `LISTEN/NOTIFY` on `csl_cluster_v1`. Payloads hold ids only and are hints:
    every handler re-reads the database, because PostgreSQL has no per-channel ACLs. Payloads
    are capped at 7,000 bytes. The ingest fan-out goes through a `realtime_outbox` row written
    in the ingest transaction.
  * **Missed notifications.** Catch-up after a `try_recv` reconnect. Readiness answers 503 after
    10 s without a listener.
  * **Rate limits and socket caps.** They stay per instance, with an explicit N = 2/3 table and
    the reasons; dividing the budget by N is rejected.
  * **Singleton roles.** `engine` and `maintenance` are elected by session
    `pg_try_advisory_lock` on a dedicated connection with server-side TCP keepalives. Timing:
    the old leader demotes itself within about 8 s, before the server releases the lock at about
    25 s. The engine's writes are fenced on the lock-holding connection.
  * **Maintenance.** A per-job concurrency verdict; the sha256 verifier stays on all instances.
  * **Health counters.** They become cluster-wide (`api_instances`, `engine_stats_snapshots`)
    while keeping the SEC-307 delay of at least 60 s.
  * **ADR-0017.** The retry window stays per instance (it covers about 1/N of lost responses;
    the default stays off). A shared key ring is rejected as contrary to RC-1.
* The ADR also covers failure modes, security, a performance budget (targets, not claims;
  Agent 10 measures them), a phased rollout (phases 0–3) with rollback, and small, testable
  tasks for Agents 08, 13 and 12, including a two-instance test against one PostgreSQL.

### Commits
* `1e26ba4` docs: ADR-0018 running more than one API instance (F-08d, T2.62)
* (this report) docs: T2.62 report section

### Files
* Modified: `DECISIONS.md` (ADR-0018 appended; earlier ADRs untouched),
  `docs/agents/AGENT-01-architecture.md`.
* Not changed: `API.md`, `ARCHITECTURE.md` and `csl-contracts`. The design has no wire or
  contract change. API.md's "process-local (F-08d)" notes stay true until the implementation
  lands.

### Tests
* `cargo fmt --all --check`: clean (no output). The change is docs only, with no code.

### Outstanding issues
* Before Agent 08 relies on it, confirm that `telemetry_events.match_id` always equals
  `IngestOutcome.event_matches` (ADR-0018 Decision 2 names the fallback column).
* Whether Caddy can run several `api` upstreams, and whether its `client_ip_hash` works, is not
  validated (Agent 13). The ADR does not depend on it.
* The performance numbers are targets until Agent 10 measures them.

### Dependencies on other agents
* **Lead:** approve, amend or reject ADR-0018. Then add the TASKS entries (F-08d split into
  phases 0–3) and the PROGRESS/CHANGELOG notes.
* **Agent 11:** review ADR-0018 before it is Accepted, focusing on: payloads that hold only ids,
  spoofing through `NOTIFY`, advisory-lock squatting, the ADR-0017 per-instance window, and the
  SEC-307 delay.
* **Agent 08:** implementation tasks 1–12 in ADR-0018, after approval.
* **Agent 13:** deploy tasks 1–4 in ADR-0018. Fly and compose stay at one instance until
  phase 3.
* **Agent 12:** the two-instance harness and tests 1–9 in ADR-0018.
* **Agent 10:** measure the budget and record the method in BENCHMARKS.md.
* **Agent 07:** confirm that repeated `feed_event` and `match_update` messages are harmless
  (highlight ids are already deduplicated, `core.rs:794`).

### Recommended next steps
1. Agent 11 reviews, then the lead decides.
2. Agent 08 starts with phase 0: config, guard, migration and the separate refresh-counter
   ticker. Nothing changes in `single` mode.
3. Agent 01 updates API.md and ARCHITECTURE.md §8 when phase 1 and phase 2 merge.

## 2026-12-07 — T2.69: ADR-0018 amended after the Agent 11 design review (RC-1..RC-6, RE-1..RE-8)

### Tasks completed
Amended ADR-0018 in place from `docs/reviews/adr-0018-design-review-2026-12-07.md` (T2.68).
Status stays **Proposed** (lead approves). Added the line "Review status: T2.68 Agent 11:
approve with RC-1..RC-6 — applied in T2.69" and a review note naming what was adopted.

Required changes (all applied):
* **RC-1** (D18-01): the `rf` handler closes every listed local socket whose family is *not*
  returned by `revoked_at IS NULL AND expires_at > $now` (missing row = revoked; the
  `family_alive` predicate). Catch-up step 1 closes sockets whose family is missing, revoked or
  expired. Agent 12 test 1 adds account deletion; test 5(c) and Agent 08 task 7 delete the family
  during the gap.
* **RC-2** (D18-02): `rf` is sent inside the revoking transaction (chunked) in `revoke_family`,
  `revoke_user_families` and the reuse branch; the origin also calls `hub.revoke_families`
  directly after the commit. Agent 08 task 8 tests a rolled-back revocation and the origin with
  its listener stopped. Failure-mode row added.
* **RC-3** (D18-03): `hb` kind (`i`, `n`) every 5 s over the main pool, echo expected within
  10 s; missing echo, overflow, `Ok(None)` and any `Err` from `try_recv` are a loss (sqlx 0.8.6
  semantics stated); supervised task restarted with catch-up; readiness 503 when the echo is
  older than 15 s; listener sets the Decision 4 TCP settings incl. `tcp_user_timeout`. Frozen
  listener via TCP relay in Agent 12 test 5(b) and Agent 08 task 6.
* **RC-4** (D18-04): (a) "never act at the same time" replaced by an explicit overlap statement;
  (b) leader session is one dedicated `PgConnection`, never reconnected while holding a role,
  demote-then-close on any error, same-statement `pg_locks`/`pg_backend_pid()` ownership
  predicate on every fenced write (SQL included; fencing epoch row allowed as alternative), 0-row
  snapshot/stats write demotes, release by close or `pg_advisory_unlock_all()`, no lock retry on
  the same session; (c) lease check (< 8 s since last heartbeat, monotonic) before every leader
  action; (d) `tcp_user_timeout = 25000`, `SHOW` check with `warn`, the 25 s and 40 s bounds valid
  only on a direct TCP connection, proxy timeout otherwise, Agent 13 documents a direct endpoint
  per platform; (e) Agent 12 test 4 and Agent 08 task 13: terminated backend's next fenced write
  writes nothing before it demotes, plus a freeze/overlap test. The 35 s/40 s inconsistency is
  resolved to 40 s everywhere.
* **RC-5** (D18-05, D18-07): security text now states the trust boundary is `CONNECT` (LISTEN
  with timing metadata, NOTIFY, advisory locks without grants; verified); a dedicated API role,
  `REVOKE CONNECT … FROM PUBLIC` and a list of other connecting roles are a phase-3 prerequisite
  (Agent 13 task 3); maintenance liveness: `maintenance_runs.last_success_at` per job, Agent 13
  alerts (no maintenance leader > 2 min, last success > 3 × interval), elector logs `error` for a
  role lock held by a backend that is not a live instance's leader session (pid recorded in
  `api_instances`). The ADR-0012 text is corrected: content holds no live-round information, but
  existence and timing of messages do.
* **RC-6** (D18-06): revocation bound table added to Decision 2 (bus healthy p99 ≤ 1 s; lost
  notification ≤ ~15 s and ≤ `CSL_WS_REVALIDATE_S`; DB unreachable ≤ F-45 access-token lifetime),
  with the note that revalidation keeps sockets on a DB error. `CSL_WS_REVALIDATE_S > 60` is a
  startup error in `postgres` mode (Decision 1, Agent 08 task 1); `single` unchanged.

Recommended changes:
* **RE-1** adopted: `u` dropped from `hl` and `cq`; owner from the row; one PK read per message on
  instances with sockets. I also dropped `s` from `in` (the row's `server_id` is authoritative per
  RE-2, so `s` was unused and only exposed per-server timing). Please confirm, Agent 11.
* **RE-2** adopted: `hl` ignored unless `detected`/`delivered` and < 5 min old; `cq` < 10 min;
  `in` takes `server_id` from the row, processed set kept 10 min, engine leader per-server
  watermark outside catch-up.
* **RE-3** adopted: the `single` guard connection also tries/holds `CSLLDENG` and `CSLLDMNT`;
  "switch the mode at N = 1" stated in Decision 1, rollout and Agent 13's README section.
* **RE-4** adopted: guard on a dedicated `PgConnection`, started only from `serve`, postgres-mode
  check every 60 s (on the leader session), `warn` with backoff on failure; startup probe
  `NOTIFY` sent over the main pool.
* **RE-5** adopted: `config_fp` (SHA-256 of security-relevant settings) and `key_check`
  (HMAC-SHA256(`CSL_SECRET_KEY`, "csl-kcv|v1"), 8 bytes) as two columns so the log can say which
  differs; `error` every 60 s and a health flag.
* **RE-6** adopted in part: close sockets with `Goodbye{server_shutdown}` after 30 s of listener
  failure only while the pool answers and another instance is live. Declined for an instance that
  cannot reach the database: nothing reaches its sockets meanwhile, catch-up closes revoked ones
  on return, and a cluster-wide outage would turn it into a reconnect storm.
* **RE-7** adopted: optional `cluster` health object in `StorageAnalytics` and
  `MonitoringStorageHealth` (Agent 01, phase 2, additive; queue usage as an integer per mille
  because both types derive `Eq`); Agent 13 alerts read it. Tests: SEC-307 row never younger than
  60 s and empty result from a new leader (Agent 08 task 14); key-ring erasure on a non-leader
  (task 15).
* **RE-8** adopted: feed `received_at`; outbox row last after the seq-guard lock with
  `clock_timestamp()`; catch-up margin 60 s with a 10 min processed set (there is no ingest
  transaction timeout, and with the insert last the margin only has to cover insert→commit and
  skew); highlight catch-up includes `delivered` rows; catch-up on the FIFO task, at most one run
  per 5 s; NTP covers the security checks (row 18, Decision 8).
* Other review text applied: message id `m` on every payload (folding argument, payload test);
  family ids are not credentials; `cq` moved inside the quarantine transaction (my addition, same
  reasoning as RC-2) and stated to have no catch-up; Decision 3 names `CodeMissIp` as first
  candidate and notes N × unthrottled audit rows; prune of `realtime_outbox`/`api_instances` in
  both modes; phase-3 gate lists the heartbeat/overlap tests, the RC-5 prerequisites and the
  alerts; rejected alternative "fencing by timing alone" added.
* Inventory: `main.rs:186` → `:187`; rows 17 (`Config` and `CSL_SECRET_KEY`), 18 (wall clock in
  security checks), 19 (F-45 access-token socket timer), 20 (`staff`/`family` captured at
  upgrade) added; row 16 also cites the per-request token and secret reads.
* Task lists: Agent 08 split into 18 small tasks each with tests; Agent 13 1–5; Agent 12 1–10;
  Agent 10 and Agent 01 lists added.

### Commits
* `6876125` docs: ADR-0018 apply Agent 11 review RC-1..RC-6 and RE-1..RE-8 (T2.69)
* (this report) docs: T2.69 report section

### Files
* Modified: `DECISIONS.md` (ADR-0018 only), `docs/agents/AGENT-01-architecture.md`.
* Not changed: code, `csl-contracts`, `API.md`, `ARCHITECTURE.md`, SECURITY.md, other agents' files.

### Tests
* `cargo fmt --all --check`: clean (no output). Docs-only change; no code or contract touched,
  so clippy/test/Windows checks are not affected.
* Checked against code: `main.rs:187` (`csl_api::db::migrate`), `realtime.rs:156-160,169-178,
  228-232,312-313`, `telemetry.rs:94-99`, `auth/browser.rs:127-129`, `admin.rs:1332`,
  `StorageAnalytics`/`MonitoringStorageHealth` derive `Eq`. The `CSL_WS_REVALIDATE_S` parse is
  now at `config.rs:453-459` (review cited `:447`); the ADR cites no line for it.

### Outstanding issues
* Choices I made beyond the review text, for Agent 11 / lead confirmation: dropping `s` from
  `in`; `cq` in-transaction; `maintenance_runs` as a separate logged table; two fingerprint
  columns; catch-up margin of 60 s; RE-6 partial.
* `telemetry_events.match_id` equality with `IngestOutcome.event_matches` still to be confirmed
  by Agent 08.

### Dependencies on other agents
* **Lead:** approve, amend or reject the amended ADR-0018; update TASKS (F-08d phases 0–3).
* **Agent 11:** confirm the additions above; at implementation review use review §12 and carry
  the revocation bound into SECURITY.md "Revoked sessions".
* **Agent 08:** tasks 1–18; **Agent 13:** tasks 1–5 (task 3 is the phase-3 prerequisite);
  **Agent 12:** harness with TCP relay and tests 1–10; **Agent 10:** measurements 1–4;
  **Agent 07:** idempotence confirmation for `feed_event` and `match_update`.

### Recommended next steps
1. Lead decides on ADR-0018.
2. Agent 08 starts phase 0 (tasks 1–3 and the separate tickers), which changes nothing in
   `single` mode.
3. Agent 01 adds the `cluster` health object with phase 2 and updates API.md/ARCHITECTURE.md §8
   as phases merge.

## 2026-12-07 — T2.72: ADR-0018 confirmation-review changes RE-9..RE-17 applied

### Tasks completed
Applied Agent 11's T2.70 confirmation review (`docs/reviews/adr-0018-design-review-2026-12-07.md`,
addendum A.0–A.8, findings D18-16..D18-23) to ADR-0018 in DECISIONS.md. Status stays
**Proposed**. Review status line now reads "T2.68 Agent 11: approve with RC-1..RC-6 — applied in
T2.69; T2.70 Agent 11: approve with RE-9..RE-12 — applied in T2.72". A second review note names
what was adopted.

Required changes (all applied):
* **RE-9** (D18-16, Medium): new Decision 2 bullet "A notification never decides whether its
  fact commits": on SQLSTATE `54000` at commit the sender re-runs the transaction once on the
  same connection without notifications, logs `error`, counts it; applies to `rf` (all three
  call sites incl. refresh reuse), `cq`, `hl`, `in`; no demotion for the engine leader. Bound
  table row 2 adds "or the notification queue is full". Failure-mode row "Listener stalls" now
  includes a session that `LISTEN`s inside a long transaction, the review's fill rate, and the
  handling: re-run, alerts > 1 % and growth for 5 min, runbook step to terminate the blocking
  PID PostgreSQL logs, 8 GB `pg_notify/` volume sizing or disk alert. Security considerations
  name queue filling in "the worst a connected attacker achieves". Performance budget has a disk
  line.
* **RE-10** (D18-17): `hb` handled inline in the receive loop before any queue; overflow
  schedules catch-up without reconnecting; reconnect only on missing echo, `Ok(None)` or `Err`.
  `api_instances.echo_at` added. Readiness 503 only when the own `hb` send succeeded with no
  echo in 15 s **and** another live instance's `echo_at` is < 30 s old; otherwise 200 and
  `error` "cluster bus degraded"; back to 200 only after an echo and the finished catch-up. The
  RE-6 `Goodbye{server_shutdown}` uses the same condition. Three new failure-mode rows (handler
  error, flood, cluster-wide bus fault).
* **RE-11** (D18-18): Decision 4 "Statement form": every fenced upsert is
  `INSERT … SELECT … WHERE <pred> ON CONFLICT …` (batches over `unnest`), never the predicate on
  `DO UPDATE … WHERE` only; the review's verification of both forms is quoted. Task 13 tests an
  existing and a new key for snapshots and the stats row.
* **RE-12** (D18-19): a handler's database error sets `t_lost` and schedules catch-up (required
  for `rf`); task 8 test with a failing pool.

Recommended changes, all adopted:
* **RE-13**: `postgres`-mode `CSLSINGL` check is a read-only `pg_locks` existence query (SQL in
  Decision 1); task 11 and Agent 12 test 10 assert no false positive between two `postgres`
  instances.
* **RE-14**: `hb` sent on the leader session as a second statement after
  `SELECT clock_timestamp()` (the lease heartbeat). My choice: two statements instead of one
  combined `SELECT pg_notify(…), clock_timestamp()`, so a `54000` fails only the `hb` send and
  is explicitly not a leader-session error (a combined statement would demote every leader when
  the queue fills, the churn RE-9 removes). Consequence: the leader-session connection is opened
  in phase 1 to carry `hb`; election uses it in phase 2 (rollout and task 6 updated). `t_lost` is
  the database time of the last echoed `hb` send, or the start of the last completed catch-up,
  whichever is later (my addition, so the catch-up window does not grow during a long bus
  outage). `bigint` ms horizons written as `$now_ms − 300000` / `− 600000` (columns checked:
  `init.sql:267`, migration `20261209100001`). Lease-check monotonic-clock note (D18-21) added.
* **RE-15**: `in` handler ignores outbox rows older than 10 min outside catch-up.
* **RE-16**: "leader present" = live row lists the role and its `leader_pid` holds the lock;
  a job with no `maintenance_runs` row ages from the leader's tenure (`api_instances.
  maintenance_since`, new column); disabled jobs reported as disabled. F-77 upload reaper added
  to the Decision 5 table (safe concurrently per D18-22) and to inventory row 8; task 15 says
  four jobs.
* **RE-17**: `config_fp` never covers a secret value; unit test pins the list (task 16).

Other changes I made beyond the review text (for Agent 11 to confirm in the short re-check):
* A failed `hb` send (queue full, leader session down) schedules catch-up but is not a readiness
  event, so while the bus is down every instance polls by catch-up every 5 s. This is what lets
  bound row 2 keep "≤ about 15 s" under a full queue instead of falling back to revalidation.
* The engine leader replays on every catch-up (not only after a reconnect).
* `cluster` health: queue usage in **parts per million** instead of per mille (per mille is
  8 MB per step, too coarse for the growth alert); disabled-job count added. Contract not yet
  implemented, so this is not a wire change.
* The RE-3 info note (a `single` instance holding `CSLLDENG` means `postgres` batches reach no
  engine) added to the mixed-mode failure row.

Task lists: Agent 08 tasks 3–17 updated (commit helper in task 4; listener/heartbeat/readiness
in 5–6; catch-up 7; 54000 tests in 8, 9, 10, 13; RE-13 in 11; 54000 exception in 12; RE-16/17 in
16; condition in 17). Agent 12 tests 6 and 10 extended, tests 11 (full queue) and 12 (flood and
readiness) added; the test-only deferred `54000` trigger is described once above the task lists.
Agent 13 task 2 (runbook, volume sizing) and task 5 (alerts > 1 % = 10,000 ppm, growth 5 min,
disk, squatter, missing/disabled jobs). Phase-3 gate and Agent 01 list updated.

### Commits
* `60c75db` docs: ADR-0018 apply Agent 11 confirmation review RE-9..RE-17 (T2.72)
* (this report) docs: T2.72 report section

### Files
* Modified: `DECISIONS.md` (ADR-0018 only), `docs/agents/AGENT-01-architecture.md`.
* Not changed: code, `csl-contracts`, `API.md`, `ARCHITECTURE.md`, SECURITY.md, the review file,
  other agents' files.

### Tests
* `cargo fmt --all --check`: clean (no output). Docs-only change; no code or contract touched,
  so clippy/test/Windows/pnpm checks are unaffected and were not run.
* Checked against code: `highlights.created_at bigint` (`init.sql:267`), `clips.quarantined_at
  bigint` (migration `20261209100001`), F-77 reaper `uploads.rs:515-575` and its interval
  variable `CSL_MAINT_UPLOAD_REAPER_INTERVAL_S` (default 3,600 s, `maintenance.rs`), review §12
  items 1–7 plus A.8 items 8–11.
* Prose lines of the ADR stay within 100 columns (table rows excepted, as before).

### Outstanding issues
* ADR-0018 stays Proposed. Agent 11 asked for a short re-check of the RE-9..RE-12 edits; the
  additions listed above (failed `hb` send → catch-up, two-statement heartbeat, `t_lost` advance
  rule, ppm, `maintenance_since`) should be confirmed in that check.
* `telemetry_events.match_id` equality with `IngestOutcome.event_matches` still to be confirmed
  by Agent 08 (from T2.69).

### Dependencies on other agents
* **Agent 11:** short re-check of RE-9..RE-12 and the additions above.
* **Lead:** decide on ADR-0018 after that check.
* **Agent 08 (at implementation):** tasks 1–18 as amended (54000 commit helper, fenced upsert
  form, ms horizons, `echo_at`/`maintenance_since`, review §12 items 8–11).
* **Agent 12:** tests 11 (deferred `54000` trigger) and 12 (100 k burst, all/one listener
  blocked).
* **Agent 13:** queue-usage alert > 1 % and sustained growth, runbook step for the blocking PID,
  8 GB `pg_notify/` volume sizing or disk alert, the updated task 5 alerts.

### Recommended next steps
1. Agent 11 re-checks; lead decides. Phase 0 (`single` unchanged) can start in parallel.

## 2026-12-07 — T2.74: ADR-0018 re-check changes RE-18..RE-23 applied

### Tasks completed
Applied Agent 11's T2.73 re-check (`docs/reviews/adr-0018-design-review-2026-12-07.md`,
addendum B.0–B.8, findings D18-24..D18-30) to ADR-0018 in DECISIONS.md. Status stays
**Proposed**; the heading now says "amended in T2.69, T2.72 and T2.74". Review status line
appended with "; T2.73 Agent 11: approve with RE-18..RE-20 — applied in T2.74". A third review
note lists what was adopted.

Required changes (all applied as B.6 specifies):
* **RE-18** (D18-24): Decision 2, new bullet in the RE-9 block "Un-notified facts are announced
  on `hb`": the flag after a `54000` re-run, `c: 1` until a flagged `hb` is sent successfully,
  catch-up on every instance that decodes `c` (own included, 5 s limit). `hb` table row has the
  optional `c`; the "Other losses" list and bound row 2 mention it; Security considerations
  (payload contents, spoofed `hb` with `c` = spoofed overflow); task 4 payload test allows `c`;
  Agent 12 test 11 split into variants (a) trigger on A's fact transactions only, (b) also on
  every `hb`. My one addition: a re-run that commits after a flagged send has started sets the
  flag again, so that send does not clear it (otherwise a fact committed during the in-flight
  send would never be announced). Task 6 tests that case.
* **RE-19** (D18-25): Decision 4 Heartbeat rewritten. The `hb` is its own transaction
  (`BEGIN; SET LOCAL synchronous_commit = off; SET LOCAL lock_timeout = '1s';
  SELECT pg_notify(…); COMMIT`); any SQL error there is a failed send; only a connection failure
  or the 3 s client timeout demotes; the old `54000`-only exception is replaced. The rationale
  (40 B WAL commit record, WAL/standby stall) is stated. The Leader-session rule now reads "Any
  error or timeout on it demotes first (except a failed `hb` send and a `54000` at the commit of
  a highlight transaction; Heartbeat below, Decision 2) … Neither exception covers a connection
  failure or a client-side timeout: those always demote and close." New failure-mode row "WAL
  flush or synchronous-standby stall". Agent 08 task 12 tests: `55P03` and `54000` in the `hb`
  transaction keep roles and session; `SHOW synchronous_commit` reads `off`. The test-trigger
  paragraph now says how the hook arms it (a row in a test-only table) and that it can also arm
  the `hb` transaction.
* **RE-20** (D18-26): Decision 1 probe text verbatim from B.6; failure rows ("Listener stalls",
  "Transaction pooler") updated; Agent 08 task 5 test; Agent 13 task 2 runbook bullet.

Recommended changes:
* **RE-21** adopted: catch-up text "How a pending loss keeps its `t_lost`" with both B.7 rules
  (captured value, earliest on merge, kept on failed run, echoes never move it; `S` read before
  step 1, `t_lost` advances to `S` only after every step succeeded). Task 7 tests added.
* **RE-22** adopted: Decision 4 Engine leader, gap-free per-server feed `watermark_S < id ≤ X`,
  catch-up step 4 loads every row above the watermark, 1 s feed while the leader's `hb` sends
  fail, `telemetry_events` replay for restore on acquisition only, restore not counted into
  `EngineStats` in `postgres` mode. My addition: the starting `watermark_S` is each server's
  highest outbox id read in the same snapshot as the restore's `telemetry_events` replay (0 for
  a server without rows), so the hand-over from restore to feed has neither a gap nor a double
  count. Index `realtime_outbox (server_id, id)`. Task 14 tests.
* **RE-23** adopted: `highlights (created_at) WHERE status IN ('detected','delivered')` and
  `realtime_outbox (created_at)` in the migration (task 3, Phase 0 notes the one change
  `single` mode sees); step 2 selects ids first and loads only new rows.
* **RE-24** declined, one line in the review note: the doubled fact transactions last only for
  a full-queue incident, which the alerts and the runbook end within minutes, and a second
  sender mode adds state to test for little gain at N ≤ 3.

Checklist references updated to §12 items 1–16 (B.8 adds 12–16) in the task intro and the
phase-3 gate. Performance budget has a catch-up line.

### Commits
* `944fbea` docs: ADR-0018 apply Agent 11 re-check RE-18..RE-23 (T2.74)
* (this report) docs: T2.74 report section

### Files
* Modified: `DECISIONS.md` (ADR-0018 only), `docs/agents/AGENT-01-architecture.md`.
* Not changed: code, `csl-contracts`, `API.md`, `ARCHITECTURE.md`, SECURITY.md, the review file,
  other agents' files.

### Tests
* `cargo fmt --all --check`: clean (exit 0, no output). Docs-only change; no code or contract
  touched, so clippy/test/Windows/pnpm checks are unaffected and were not run.
* Added prose lines of the ADR are within 100 columns (checked by script; table rows and the
  pre-existing heading/status lines excepted, as before).

### Outstanding issues
* ADR-0018 stays Proposed; lead decision pending.
* Residual note for Agent 11 (not changed in the ADR): a receiver handles `c` as a loss with its
  current `t_lost` (RE-21). If the flagged `hb` is delayed by more than about 55 s after the
  queue drains (the sender's leader session down that long while the main pool works), a
  receiver whose own echoes kept advancing `t_lost` could miss an un-notified `hl` or `in` in
  windowed steps 2–3. `rf` is unaffected (step 1 has no window). I judged this within the
  existing revalidation/catch-up backstops; Agent 11 can ask for a horizon if needed.
* `telemetry_events.match_id` equality with `IngestOutcome.event_matches` still to be confirmed
  by Agent 08 (from T2.69).

### Dependencies on other agents
* **Lead:** decide on ADR-0018 (Agent 11's B.0 verdict is approve once RE-18..RE-20 are in).
* **Agent 11:** optional confirmation of my two additions (flag re-set during an in-flight
  flagged send; starting watermark from the restore snapshot) and the residual note above.
* **Agent 08 (at implementation):** tasks 3–7, 12, 14 as amended (flag, `hb` transaction,
  background probe, captured `t_lost`, gap-free feed, indexes); review §12 items 12–16.
* **Agent 12:** test 11 variants (a) and (b).
* **Agent 13:** runbook line "new instances start without the probe" (task 2).

### Recommended next steps
1. Lead decides on ADR-0018. Phase 0 (`single` unchanged) can start in parallel.

## 2026-12-07 — T2.87: ADR-0018 amended with the T2.86 phase-0 findings

### Tasks completed
Read ADR-0018 (accepted 2026-12-07), the AGENT-08a T2.86 section "ADR ambiguities resolved and
defects found" (items 1–7), `services/api/src/cluster.rs`, `services/api/src/config.rs`
(`is_pg_url`, `validate_cluster`), `services/api/src/maintenance.rs` (prune) and migration
`20261219100001_adr0018_cluster.sql`. Amended the accepted ADR in the style of its earlier
amendments: a dated paragraph "Amendment (2026-12-07, from T2.86; Agent 01, T2.87)" after the
review notes listing items 1–7, the affected statements fixed in place with a "(T2.87)" marker,
and the heading's amendment list extended. No decision changes; no wire or contract change.

Defects fixed in place:
1. `pg_locks` database filter: the Decision 1 `CSLSINGL` existence query now has
   `AND database = (SELECT oid FROM pg_database WHERE datname = current_database())`; Decision 4's
   key-layout paragraph states the general rule (every `pg_locks` query not filtered by
   `pid = pg_backend_pid()` filters by database); the squatter check (Decision 4) and "Leader
   present" (Decision 7, RE-16) say so; the ownership predicate is noted as safe as written.
2. Catch-up step 2: the cutoff `t_lost − 60 s` is a bound `timestamptz` parameter (or the stable
   `$1::timestamptz - interval '60 seconds'`), never an inline `clock_timestamp()`. Extended to
   the 10 min prune of `realtime_outbox`/`api_instances` (`now()` or a bound value); the `in`
   handler's PK-lookup horizon is noted as unaffected.
3. Guard liveness: Decision 1 has a new bullet: `SELECT pg_backend_pid()` compared with the
   session's pid on every tick, also when all locks are held; any error/timeout/mismatch ends the
   session and reconnects with backoff, never a retry on the same session. Failure-modes row
   "Transaction pooler in the session URL" mentions the pid check.

Clarifications recorded (amendment items 4–7; 4–6 also in place in Decisions 1 and 2):
4. Usable session URL = `postgres://`/`postgresql://` URL that sqlx parses; a set
   `CSL_DATABASE_SESSION_URL` is validated in both modes; no pooler heuristics; no URL in messages.
5. The guard connects with the session URL in both modes; in `postgres` mode the `CSLSINGL`
   check moves to the leader session in phase 1 (as Decision 1 and the connection budget say).
6. `realtime_outbox` column types as built (`id bigint identity`, `created_at timestamptz
   DEFAULT clock_timestamp()`, `server_id uuid`, `secret_epoch integer`, `seqs bigint[]`,
   `touched uuid[]`, `ended jsonb` = array of `[match id, winner or null]`), no foreign keys;
   `event_matches` left to phase 1 (expand-only column if needed).
7. Guard without the Decision 4 TCP options in phase 0. **One addition beyond a pure
   clarification:** the T2.86 wording "until phase 2 moves the roles to the leader session" holds
   for `postgres` mode only. In `single` mode the guard keeps holding `CSLLDENG`/`CSLLDMNT`
   (Decision 1, RE-3) after phase 2, and a `postgres` instance started at the mode switch waits
   for them; after a silent host loss that wait would be the server's TCP defaults (hours). So the
   ADR now requires the `single`-mode guard to set and `SHOW`-check the same four options from
   phase 2 (Decision 1 bullet, task 11). The lead may strike this if the wait is accepted instead.

Implementation tasks updated so the tests carry the fixes: Agent 08 task 2 (pid check, retake
after reconnect, other-database test, already done in T2.86), task 7 (`EXPLAIN` with the bound
cutoff), task 11 (database filter, reuse `cluster::single_instance_live`, TCP options on the
`single` guard), task 12 (squatter on another database not logged).

### Files
* Modified: `DECISIONS.md` (ADR-0018 only), `docs/agents/AGENT-01-architecture.md`.
* Checked, not changed: `API.md` and `ARCHITECTURE.md` restate none of these queries (only the
  "process-local (F-08d)" notes, which change with phases 1–2). No code, no `csl-contracts`.

### Tests
* `cargo fmt --all --check`: clean (exit 0). Docs-only change; clippy/test/Windows/pnpm are
  unaffected and were not run.
* Added ADR prose lines are within 100 columns (script over the diff; table rows excepted).

### Outstanding issues
* `services/api/src/maintenance.rs:189,195` (phase 0) prune with
  `created_at < clock_timestamp() - interval '10 minutes'` / the same on `last_seen_at`: the
  volatile form the amendment now rules out (a sequential scan of each table per prune run;
  small tables today, so low impact).
* The heading line of ADR-0018 is over 100 columns, as before.

### Dependencies on other agents
* **Agent 08:** (a) change the two prune deletes to `now() - interval '10 minutes'` or a bound
  value (amendment item 2); (b) build phase 1–2 against the amended text: database filter in the
  squatter and leader-present queries, bound cutoff in catch-up step 2, TCP options on the
  `single`-mode guard in phase 2 (item 7).
* **Agent 11:** carry items 1–3 and 7 into the phase-1/2 implementation reviews (§12).
* **Lead:** confirm the item-7 phase-2 requirement (or accept the longer wait and strike it).

### Recommended next steps
1. Agent 08 phase 1 (bus, listener, `hb`, catch-up) against the amended ADR.
2. Agent 08 small follow-up for the prune cutoff (item 2), with an `EXPLAIN` test.

## 2026-12-07 — T2.96: ADR-0018 amended with the phase-1 findings (T2.89, T2.93, T2.94)

### Tasks completed
A dated "Amendment (2026-12-07, from T2.89/T2.93/T2.94; Agent 01, T2.96)" paragraph after the
lead decision on T2.87, items 1–17, plus in-place fixes marked "(T2.96)". Where Agent 11 gave a
position (T2.94 §4, R94-xx) the text takes it and says so.
* Agent 08 T2.89 items 1–12 and the T2.93 list: probe = `hb` `n = 0` (item 1); `Bus::transact`
  / `Bus::transact_owned` + owned `BusTx` as the commit helper API (2); R94-06 encode errors
  never abort the fact (3); refresh early returns commit an empty transaction, accepted (4);
  echo registered before `COMMIT`, first `hb` after `LISTEN`, R94-10 (6); second loss after
  `LISTEN`, catch-up not gated, R94-04 failed reconnects are losses (7); `event_matches uuid[]`
  (migration `20261220100001`), handlers never read `telemetry_events.match_id`, engine feed
  too from phase 2 (9); minimal `api_instances` row in phase 1 (10); readiness: lazy
  evaluation, 503 body "cluster bus unavailable", R94-02/R94-03/R94-14 (11); `pg_settings`
  read-back and the listener's private pool (12); outage rule polled at 1 s, once per outage,
  keeps serving (13); `run_highlights`/`hl` producer unchanged until phase 2, and the `serve`
  refusal lifted only with tasks 13–14; `cq` has no local delivery and no catch-up in
  `postgres` mode — consequence stated, **accepted, no catch-up path** (the server state is
  authoritative, the desktop learns it via 409 `quarantined` on the next upload attempt, as
  today for an offline owner); test hooks (14).
* R94-01 (handler error captures `t_lost` at receipt) written into Decision 2 as a clarification
  of RE-21 (item 8). R94-09 decoder `c ≥ 1` (item 5).
* R94-07 connection budget: pool + 2 in `postgres` mode, guard not started there, `CSLSINGL`
  check on the leader session — explicit line and test in task 11, Performance budget (item 16).
* Open point "flagged `hb` delayed > 55 s" (item 15, new task 19): Agent 11's proposal adopted
  with one change. `c` carries the age of the oldest un-announced fact in whole seconds (1..600),
  **measured in database time** (anchor = the last successful lease statement before the flag
  was raised; `T_L` = the lease statement before the flagged `hb`), not on the monotonic clock,
  because a VM pause is one of the delays to cover and `CLOCK_MONOTONIC` may not advance across
  it (Decision 4). Receivers capture `t_lost − c` (no database call in the receive loop). Bound
  argued in the text; spoofing cost (one index range over ≤ 10 min of outbox ids per 5 s,
  duplicate highlights the desktop drops) added to Security considerations; a Failure-modes
  row added.
* Item 17: bus payloads are internal to `services/api`, not covered by `PROTOCOL_VERSION` or
  ADR-0003; compatibility is `v` plus Decision 8.
* API.md `/health/ready` row: documents the existing "database unavailable" 503 body and the
  additive `postgres`-only "cluster bus unavailable" 503.

### Files modified
* `DECISIONS.md` (ADR-0018 only), `API.md` (`/health/ready` row), this report.
* Checked, not changed: `ARCHITECTURE.md` restates none of this (its only multi-instance line
  is the ADR-0017 note). No code, no `csl-contracts`.

### Tests
* `cargo fmt --all --check`: clean (FMT_OK). Docs-only change; clippy, tests, the Windows check
  and pnpm are unaffected and were not run.
* Added prose lines in DECISIONS.md are ≤ 100 columns (script over the diff; table rows and the
  pre-existing heading/review-status lines excepted).

### Outstanding issues
* None in the docs. The code fixes R94-01..R94-05 (before phase 2 lifts the `serve` refusal),
  R94-08..R94-14 (by phase 3) remain Agent 08's, as TASKS.md says; the ADR text now states the
  required behaviour for R94-01, -02, -03, -04, -06, -09, -10 and -14.

### Dependencies on other agents
* **Agent 08:** phase 1 follow-ups per the amended Decision 2 (items 5–8, 11; R94 fixes); phase
  2 tasks 11 (no guard in `postgres` mode), 14 (match ids from `event_matches`), 16 (extend the
  phase-1 upsert) and the new task 19 (`c` as a database-time age; R94-09 must land first).
* **Agent 11:** check task 19 in the phase-2 implementation review instead of accepting the
  backstops for `hl`/`in`; confirm the database-time change to the proposal.
* **Agent 13:** connection budget is `CSL_DB_MAX_CONNECTIONS` + 2 in `postgres` mode (not the
  T2.89 report's "+2 plus the guard"); Caddy `health_uri` `/health/ready` for N > 1 (phase 3).

### Decisions needed from the lead
1. Accept amendment item 15 (task 19) with the database-time anchor instead of the monotonic
   clock of Agent 11's proposal.
2. Accept item 14's `cq` consequence (no push of a lost quarantine notice in `postgres` mode, no
   catch-up path) and item 4 (refresh early returns now `COMMIT`).

### Recommended next steps
1. Agent 08: R94-01..R94-05 and R94-09, then phase 2 against the amended text.
2. Agent 01 with phase 2: the optional `cluster` health object in `csl-contracts`, and API.md /
   ARCHITECTURE.md §8 with the implementation.

## 2026-12-07 — T2.99: ADR-0018 amended with the T2.97 findings (R97-03, R97-04, R97-05, R97-07)

### Tasks completed
Added the "Amendment (2026-12-07, from T2.97; Agent 01, T2.99)" section after the lead decision
on T2.96. It has items 1–7, and the in-place fixes are marked "(T2.99)". The header and the
review-status line now name T2.97/T2.99.
* **R97-03 (items 1–4, new task 20).** I chose option (c): answer 503 under condition 2, and
  send the `Goodbye` only while readiness answers 503.
  * Condition 1 gains (b): the listener has not been listening for more than 15 s without
    interruption. It does not depend on an `hb` send, so RE-10 still holds: a full queue or a
    flood leaves the listener listening. A down leader session with a listening listener still
    stays at 200.
  * I rejected (a), accepting the gap, because those clients stay degraded with no bound. I
    rejected (b) on its own, a `Goodbye` gated on 503, because readiness never turns 503 in
    this case, so the `Goodbye` would never go out.
* **Condition 2 tightened (item 2). I found this while checking R97-03 against R94-02.**
  * *Why it was needed.* With 1(b), a cluster-wide session-endpoint outage would make every
    instance answer 503 for up to 15 s. Every peer's `echo_at` stays "< 30 s old" until up to
    30 s after the fault. The same transient already exists for 1(a) when every listener goes
    half-open at once. The phase-1 test `no_goodbye_when_every_instances_listener_is_down`
    avoids it only by shortening the peer window to 1.5 s.
  * *New rule.* A peer counts only if its `echo_at` is fresh **and** at least 10 s later than
    this instance's own in-memory `echo_at`.
  * *Proof.* The instance with the latest echo can never satisfy condition 2, because no stored
    `echo_at` exceeds its instance's in-memory value. So the "no instance ready" failure mode is
    impossible by construction. The 10 s lead also keeps every instance at 200 when one fault
    hits all of them at once.
  * *Cost.* A local fault turns 503 at 15–30 s, not 15 s, because of the peer's 15 s upsert.
* **R97-04 (item 3).** An outage begins when condition 1 first holds and ends **only at an
  echo**. A `LISTEN` without an echo does not end it. Condition 1(a)'s clock is reset only by an
  echo. The `Goodbye` goes out once per outage, after 15 s of 503 at the 1 s poll, while the
  pool answers. That is ≥ 30 s after the failure, and up to about 45 s. This replaces "30–31 s"
  (T2.96 item 13). The load balancer's `/health/ready` interval must be ≤ 10 s with N > 1
  (Agent 13 task 2).
* **R97-05 / R94-11 (item 5, new task 21).** A delivered-here set of (highlight id, local
  connection id), 6 min, dropped when the connection closes. Step 3 and the `hl` handler send
  only to connections without a pair, and run the `delivered` update only when they sent. It is
  keyed per connection so that sockets which reconnect or move still get the highlight. The
  repeats are not accepted (about 13 pushes per highlight per listener-only outage, and a
  spoofed `c = 600`).
* **R97-07 (item 6).** "Exactly as today" now explicitly means observable behaviour, not the
  PostgreSQL wire (Constraints, in place). Accepted: extended-protocol `BEGIN`/`COMMIT`/
  `ROLLBACK`; the verifier's no-op `COMMIT` (T2.96 item 4 extended to the verifier); a
  `rotate_refresh` `COMMIT` failure that gives 500 instead of 401. Log fix for Agent 08:
  `quarantine_from` logs `delivery = "bus"` in `postgres` mode.
* **Item 7.** R97-01, R97-02 and R97-06 are code fixes with no ADR decision. Decision 2 now
  states three helper rules in place: cancel safety (close the connection if the helper is
  dropped mid-transaction or the `COMMIT` outcome is unknown); no re-run without a sent
  notification (R94-12, both entry points); and the encode-error flag raised only after the
  commit.
* In-place updates:
  * Decision 2: Readiness, Listener outage, catch-up step 3, the `hl` row and the helper bullets.
  * Failure modes: the listener row, a new "session endpoint unreachable from one instance"
    row, and the cluster-wide row.
  * Security considerations: the spoofed `hl` and `c = 600` lines.
  * Tasks: task 6's test timing and the task 17 note; the new tasks 20 and 21; Agent 13
    task 2; Agent 12 test 12.
* API.md: the `/health/ready` row now gives the amended 503 conditions (additive, `postgres`
  mode only).

### Files modified
* `DECISIONS.md` (ADR-0018 only), `API.md` (`/health/ready` row), this report. No code, no
  `csl-contracts`, no shared tracking files.

### Tests
* `cargo fmt --all --check`: clean (FMT_OK). This is a docs-only change, so clippy, the
  tests, the Windows check and pnpm are unaffected and were not run.
* The added prose lines in DECISIONS.md are ≤ 100 columns (checked with a script over the
  diff). Table rows and the pre-existing heading and review-status lines are excepted.

### Outstanding issues
* None in the docs. The code is Agent 08's: R97-01 (release blocker), R97-02, R97-06, the
  R97-07 log line, and tasks 20 and 21.

### Dependencies on other agents
* **Agent 08:**
  * R97-01 before the next `services/api` release, and the R97-07 log fix with it.
  * R97-02 and R97-06 before phase 2 lifts the `serve` refusal.
  * Task 20 (readiness 1(b), condition 2 with the 10 s lead as a `ClusterConfig` field, and the
    outage rule driven by readiness and the echo) with phase 2, before phase 3 at the latest.
  * Task 21 (the delivered-here set) before phase 3.
* **Agent 11:** check tasks 20 and 21 in the phase-2 review, and confirm the condition-2
  ordering argument (item 2).
* **Agent 12:** test 12 gains the session-endpoint-cut cases (one instance, and all instances),
  and the `Goodbye` timing "after at least 15 s of 503".
* **Agent 13:** phase-3 deploy docs: `/health/ready` checked at most every 10 s with N > 1
  (Caddy `health_interval`, Fly check `interval`).

### Decisions needed from the lead
1. R97-03: option (c), readiness 1(b) plus a `Goodbye` only after 15 s of 503, instead of
   accepting a best-effort `Goodbye`.
2. Condition 2's ordering rule with the 10 s lead (item 2). It changes accepted phase-1
   behaviour: a local fault turns 503 within 30 s instead of 15 s. In exchange, the "no
   instance ready" transient becomes impossible, also for the existing condition 1(a).
3. R97-05: build the delivered-here set (task 21) instead of accepting the repeats.
4. R97-07: accept the three benign differences and the reading of "exactly as today" as
   observable behaviour.

### Recommended next steps
1. Agent 08: R97-01 now (single-mode release blocker), then R97-02 and R97-06, then phase 2
   with tasks 20 and 21.
2. Agent 01 with phase 2: the optional `cluster` health object, and API.md / ARCHITECTURE.md §8.

## 2026-12-07 — T2.101: optional `cluster` health object (ADR-0018 Decision 7)

### Tasks completed
* Added `csl_contracts::api::ClusterHealth` and the field `cluster: Option<ClusterHealth>` to
  `StorageAnalytics` (`GET /v1/admin/storage`) and `MonitoringStorageHealth`
  (`GET /v1/monitor/storage`), as Decision 7 places it. `#[serde(default,
  skip_serializing_if = "Option::is_none")]`: absent in `single` mode, so those payloads are
  byte-identical to before (tested against the old bytes). Additive under ADR-0003;
  `PROTOCOL_VERSION` stays 1. `/health` and `/health/ready` are not changed (the ADR does not
  put the object there).
* `From<&StorageAnalytics> for MonitoringStorageHealth` copies `cluster` (aggregate only,
  ADR-0016).
* Fields (wire name, type): `live_instances` u32; `engine_leader_present` bool;
  `maintenance_leader_present` bool; `oldest_job_age_s` u64, optional; `stale_jobs` u32;
  `disabled_jobs` u32; `engine_stats_age_s` u64, optional; `notify_queue_ppm` u32;
  `config_mismatch` bool. The doc comments give the exact rule for each value, so Agent 08 can
  fill them in.
* Where Decision 7 was open, I recorded a dated note "(T2.101)" in Decision 7. The main
  choice: I **added `stale_jobs`**, because Agent 13's alert "a job's age above 3 × its
  interval" cannot be computed from the oldest age alone, since each job has its own interval.
  The note also fixes the 60 s "live" window, when the optional fields are absent, that
  `engine_stats_age_s` is the age of the write (not of the data), that ppm is rounded up, that
  `config_mismatch` is cluster-wide, and that fields are required inside the object while
  unknown fields are ignored.
* Golden fixtures: `api/monitoring_storage_health_cluster` and
  `api/monitoring_storage_health_cluster_no_leaders` (new). The two existing
  `monitoring_storage_health*` files are unchanged. Desktop: these files are already covered by
  the `monitoring_\w+` rule in `NOT_MIRRORED` (staff/ops API, ADR-0016), so it needed no
  change. Admin: `pnpm fixtures:sync` copied the two new files into
  `apps/admin/src/api/__fixtures__/contracts/api/` (a generated byte copy, needed for the
  `fixturesSync` drift test). The admin app reads `StorageAnalytics` through `decodeStorage`,
  whose `obj()` decoder ignores unknown keys, so it accepts `cluster` and drops it. It does not
  mirror the object yet; whether to show it is Agent 09's UI decision.
* API.md: on the `GET /v1/admin/storage` row, documented the object as "postgres mode only
  (ADR-0018 phase 2), absent in single mode", with each field. The `GET /v1/monitor/storage`
  row points to it.

### Files created/modified
* Modified: `crates/csl-contracts/src/api.rs`, `crates/csl-contracts/src/monitoring.rs`,
  `tests/integration/src/contract_cases.rs`, `API.md`, `DECISIONS.md` (ADR-0018 Decision 7
  note), this report.
* Created: `tests/integration/fixtures/contracts/api/monitoring_storage_health_cluster.json`,
  `…/monitoring_storage_health_cluster_no_leaders.json`, and their synced copies under
  `apps/admin/src/api/__fixtures__/contracts/api/`.

### Tests
* `cargo test -p csl-contracts`: 59 passed (7 new: byte-identical `single`-mode payloads for
  both types; old payloads without `cluster`, and with `null`, parse as absent; round trip of
  the full and minimal object in both types; pinned wire names, with optional ages omitted
  rather than `null`; unknown fields ignored at both levels; each required field missing is
  rejected; the monitor view carries `cluster` unchanged).
* `cargo test -p csl-integration-tests --test contract_fixtures`: 15 passed. `--test
  contract_props`: 20 passed.
* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets --exclude csl-api -- -D warnings`: clean.
  `cargo check --workspace --all-targets --exclude csl-api`: clean.
* **`csl-api` does not compile against this commit**. There are two struct literals, and I was
  told not to touch `services/api`:
  `services/api/src/admin.rs:999` (`StorageAnalytics`) and
  `services/api/src/monitoring.rs:40` (`MonitoringStorageHealth`) each need `cluster: None,`
  (or the phase-2 value). No other site in the workspace builds these types.
* apps/admin: `pnpm typecheck` clean; `pnpm test` 29 files, 318 tests passed (including
  `fixturesSync` and `contracts`).
* apps/desktop: `pnpm typecheck` clean; `pnpm test` 23 files, 416 tests passed;
  `goldenContracts.node.test.ts` 171 passed.

### Outstanding issues
* The `csl-api` build break above. It must be merged together with Agent 08's phase-2b change,
  or with a two-line `cluster: None` fix.
* `stale_jobs` goes beyond the literal field list of Decision 7 and needs the lead's
  confirmation. It is cheap to remove before Agent 08 fills it in.
* ARCHITECTURE.md §8 is not updated yet. The ADR asks for it "with the implementation", so it
  follows when phase 2 lands.

### Dependencies on other agents
* **Agent 08:** add `cluster: None` at `admin.rs:999` and `monitoring.rs:40` now (single
  mode). In phase 2b (task 16), fill in `Some(ClusterHealth { … })` in `postgres` mode, using
  the rules in the field docs and the Decision 7 T2.101 note, `stale_jobs` included.
* **Agent 09:** optional: show `cluster` on the storage page (mirror it in
  `contracts.ts`/`decoders.ts`). Today it is accepted and ignored.
* **Agent 13:** the alerts (task 5) read these wire names: `stale_jobs > 0` for the per-job
  age, `engine_stats_age_s > 120` or absent, `notify_queue_ppm > 10000`, and so on.
* **Lead:** confirm `stale_jobs`. Merge this commit together with the `services/api` fix.

### Recommended next steps
1. Agent 08 adds the two `cluster: None` lines, or merges this with the phase-2b PR.
2. Agent 01 updates ARCHITECTURE.md §8 and API.md's F-08d notes when phase 2 lands.
## 2026-12-07 — T2.103: ADR-0018 amended with the phase-2a findings (T2.100)

### Tasks completed
Added the "Amendment (2026-12-07, from T2.100; Agent 01, T2.103)" section after the lead
decision on T2.99: rulings 1–4 and clarifications 5–11 on Agent 08's T2.100 "ADR ambiguities".
In-place fixes are marked "(T2.103)". The header names T2.103.
* **1. Pool `hb`: adopted.** Without it a silent break of the session route leaves a
  half-open listener that reads as listening while the leader session is down, so neither
  1(a) nor 1(b) holds and the instance stays at 200 with no `Goodbye` (R97-03 in its
  half-open form; the task 20 relay test). Rules:
  * sent over the main pool only after the leader session has been down for 10 s, at most
    once per 5 s;
  * same `hb` form, never `c`, so it never clears the RE-18 flag (task 19's age covers the
    delay);
  * RE-19 transaction form;
  * echo and missing echo as for any `hb`; a failed send is not a loss.
  * Cost: it replaces the `hb` that is not sent, so N/5 per second stays the budget. Never
    in `single` mode.
  * Timing for the silent break: 503 at about 35 s, `Goodbye` at about 50 s.
  * Code delta: move the pool `hb` to the RE-19 transaction form.
* **2. Latch: confirmed.** With the T2.99 condition 2, the own echo makes condition 2 false at
  the next evaluation, so the latch releases on the own echo. The catch-up gate (R94-03) is
  dropped; catch-up is not a readiness input. The latch still holds 503 between a `LISTEN`
  and the first echo (R97-04). Code delta: remove the `caught_up` term.
* **3. Highlight transaction on the leader session.** The loop keeps the helper's policy:
  * re-run only on a commit-time `54000` of an attempt that sent `hl`;
  * the flag raised after the commit;
  * cancel safety required: demote and close whenever a transaction may be left open (client
    timeout, unexpected error, unknown `COMMIT` outcome, the loop's future dropped); a
    caller that stops waiting does not cancel the transaction;
  * a 0-row insert is a replay (predicate true: commit, keep the role) or an ownership loss
    (false: demote). The separate predicate query is exact, because only the session can
    release its own lock.
  * Code delta: today any `54000` of the attempt is re-run, including one from the insert.
* **4. Narrowed demotion.** Errors of class 22, 23 or 54 from the fenced statement itself are
  row errors:
  * the transaction is rolled back, the row skipped, logged with ids and SQLSTATE only, and
    counted (`fenced_row_errors`); the role is kept;
  * a snapshot batch is retried row by row;
  * everything else demotes and closes.
  * Flapping backstop: a server error that demoted once is a row error the second time on
    that instance (10 min, ≤ 1,024 keys), so the cluster demotes at most N times per poison
    key.
  * A poison highlight is lost, as `single` mode does today (`publish_all` logs and goes on).
    A poison snapshot row is retried every flush until the engine state no longer holds the
    bad value. No quarantine table.
* **5–11.**
  * Squatter grace 10 s and the immediate upsert on a new pid: accepted.
  * "Live" is **60 s everywhere**, reconciled with T2.101; `instance_live` goes from 45 s to
    60 s, because two numbers could show "leader present" for a holder logged as a squatter.
  * The eager 1(b) clock: recorded.
  * Condition 2 bounded by the 3 s timeout: the LB health-check timeout must be at least 5 s.
  * `SHOW` read-back: accepted.
  * The `pg_locks` predicate is the fence; the epoch-row alternative is withdrawn.
  * The no-guard test goes through `serve`'s start-up path once phase 2b lifts the refusal.
  * The `sqlx::query` vs `raw_sql` point is one line.
* In-place updates:
  * Decision 2: Heartbeat, Readiness (1(a), 1(b), hysteresis, the condition-2 timeout),
    Listener outage timing, the helper bullet.
  * Decision 4: Leader session exceptions, Fencing (0-row, errors, cancel safety, epoch
    withdrawn), Lock squatting.
  * Decision 7: the definition of live.
  * Failure modes: the listener row and a new poison-row row.
  * Performance budget.
  * Tasks: 6, 12, 13 (new tests), 20, and Agent 12's test 12.

### Files modified
* `DECISIONS.md` (ADR-0018 only) and this report. No code, no `csl-contracts`, no API.md (the
  `/health/ready` row stays correct), no shared tracking files.

### Tests
* `cargo fmt --all --check`: clean (FMT_OK). This is a docs-only change, so clippy, the
  tests, the Windows check and pnpm are unaffected and were not run.
* Added prose lines in DECISIONS.md are ≤ 100 columns (checked with a script over the diff).
  Table rows and the heading line are excepted.

### Outstanding issues
* T2.101 (the `cluster` contract, Decision 7 note) is on its own branch and not merged here.
  This amendment's "live = 60 s" agrees with it, and the in-place Decision 7 edit touches only
  the first bullet, so the merge should not conflict.
* Agent 11's phase-2a review ran in parallel and was not visible to me. If it rules
  differently on items 1–4, the lead decides.

### Dependencies on other agents
* **Agent 08 (phase 2b):**
  * pool `hb` in the RE-19 transaction form;
  * drop the latch's catch-up term;
  * highlight re-run only on a commit-time `54000` after an `hl` was sent;
  * row-error handling, `fenced_row_errors`, the per-row snapshot retry and the 10 min
    demotion-key backstop;
  * `instance_live` = 60 s;
  * the task 13 tests listed in the ADR, and the `serve`-path no-guard test.
* **Agent 11:** check items 1–4 in the phase-2 review, especially the row-error class list and
  the backstop.
* **Agent 12:** test 12 now expects 200 at the first own echo, not after the catch-up.
* **Agent 13:** the `/health/ready` check timeout is at least 5 s (≤ 10 s interval from
  T2.99), and the runbook matches the `fenced_row_errors` `error` line.

### Decisions needed from the lead
1. Adopt the pool `hb`, including the slower `Goodbye` (about 50 s) for a silent break of the
   whole session route.
2. Drop the latch's catch-up gate: release on the own echo.
3. Narrow "any error demotes" to the row-error classes 22, 23 and 54, with skip-and-count and
   the demote-once backstop, instead of strict demotion.
4. One "live" window of 60 s, which changes T2.100's 45 s.

### Recommended next steps
1. Agent 08: the phase-2b deltas above, together with tasks 14–16, 19 and 21.
2. Lead: merge T2.101 and this amendment together, so Decision 7 reads consistently.

## 2026-12-07 — T2.110: ADR-0018 amended with the phase-2b findings (T2.104, T2.105, T2.107)

### Tasks completed
* New ADR-0018 amendment "Amendment (2026-12-07, from T2.104/T2.105/T2.107; Agent 01,
  T2.110)", placed after the lead decision on the T2.103 amendment, items 1–12:
  * Items 1–6 record Agent 08's six T2.104 ambiguities with Agent 11's positions:
    * pool `hb` gate at 2 × interval: settled by T2.103 ruling 1 and the ~50 s lead decision;
    * watermark 0 for "a server without a snapshot": bounded by outbox retention, about
      20 min with the default 600 s prune interval;
    * row errors: snapshots and stats yes; highlights insert stage only, and a `COMMIT` error
      other than the ruled `54000` re-run demotes, as the code does;
    * `notify_queue_ppm` is server-wide;
    * engine catch-up is step 4, after step 3;
    * stats row every 5 s, read through a 5 s cache: the age bound is 60–85 s.
  * Item 7 (R105-02): the `CSLSRV` per-server transaction lock, as built in T2.107. It is taken
    in both modes. It is internal and uncontended in `single` mode. Lock order and deadlock
    freedom are stated. It uses the two-`int4` key space (`objsubid = 2`), so it cannot collide
    with `CSLSINGL`/`CSLLDENG`/`CSLLDMNT` or any bigint key.
  * Item 8 (R105-07): ruling to keep the code and amend the text. The lease check guards fenced
    writes and maintenance job starts. The engine's in-memory tick, feed and publish need none,
    because their only external effect goes through the fenced writes.
  * Item 9 (R105-08): fix required (bump `demote_tx` before `demote_all`), one line, before
    phase 3.
  * Item 10 (R105-09): accepted, no fix.
  * Item 11 (R105-10): accepted with a bound, no phase-3 task. Events that arrive while no
    engine leader exists are uncounted: at most about 45 s of a server's ingest per failover on
    a direct connection. The counters already reset at a handover, and SEC-307 is unaffected.
  * Item 12: the debug-only hook test targets are `#![cfg(debug_assertions)]` (T2.107), and
    CI's `rust-release-check` gate (T2.108) runs. R94-13 stays optional.
* In-place fixes marked "(T2.110)":
  * the header and the Review status line;
  * T2.96 item 14 (the hooks);
  * Decision 2 (outbox bullet: `CSLSRV`);
  * Decision 4 (the lock-key list gains `CSLSRV`; "before every leader action" now reads every
    fenced write and job start; the RE-22 invariant cites `CSLSRV`; "a server without a
    snapshot"; restore replay not counted, with the R105-10 bound);
  * Decision 7 (60–80 s becomes 60–85 s; `notify_queue_ppm` server-wide);
  * the Performance budget (ingest);
  * Consequences (`single` mode additions);
  * tasks 10 and 12.
* `csl-contracts` doc comments only, no type change:
  * `ClusterHealth` (type doc and `notify_queue_ppm`: server-wide);
  * `HighlightEngineCounters`: the stale "process-local" sentence now names `single` mode,
    states that `postgres` mode serves the leader's counters, and gives the R105-10 gap.
* API.md:
  * `GET /v1/admin/storage`: `notify_queue_ppm` is server-wide;
  * `GET /v1/admin/stats/telemetry`: the `postgres`-mode semantics (leader's row, 60–85 s,
    empty after a leader change, uncounted leaderless gap).

### Files modified
* `DECISIONS.md` (ADR-0018 only), `crates/csl-contracts/src/api.rs` (doc comments),
  `API.md` (two table rows), and this report.

### Tests
* `cargo fmt --all --check`: clean (FMT_OK).
* `cargo test -p csl-contracts`: `test result: ok. 59 passed; 0 failed` (doc-tests: 0).
* `cargo clippy -p csl-contracts --all-targets -- -D warnings`: clean. `cargo doc -p
  csl-contracts --no-deps`: no warnings.
* Every claim about the code was checked against the tree at `5e107b7`:
  * `seqguard.rs:51` (`CSLSRV`, the first statement of the batch);
  * `engine.rs` tenure loop (no `check_lease`; `leading()` checks the role);
  * `runtime.rs:1219-1229` (`check_lease` demotes before the bump, so R105-08 is still open);
  * `highlights.rs` (`restore_for_tenure` sets watermarks only for restored servers;
    `servers_behind` defaults to 0; the restore replay does not call `warn_on_clock_drops`;
    the stats ring samples every delay/4 = 15 s);
  * `engine.rs` `stats_refresh` = 5 s;
  * the CI `rust-release-check` job;
  * the `#![cfg(debug_assertions)]` test targets.
* Added prose lines in DECISIONS.md are ≤ 100 columns (checked over the diff).

### Outstanding issues
* API.md's realtime section still says revocation push and the socket caps are process-local
  (F-08d). With phase 2b the revocation push reaches every instance in `postgres` mode. That
  update belongs to the ADR's "API.md with the implementation" item for Agent 01 and is left
  for a follow-up (it is not one of the T2.110 points). ARCHITECTURE.md §8 likewise.

### Dependencies on other agents
* **Agent 08:**
  * R105-08: swap the two lines in `check_lease` (bump, then demote), before phase 3;
  * R105-07 optional: `check_lease(Role::Engine)` at the top of the tenure's loop arms;
  * R105-09 optional cleanups.
* **Agent 10:** measure ingest p99 with the `CSLSRV` statement, in both modes (budget ≤ 10 %).
* **Agent 13:**
  * the `fenced_row_errors` alert is a runbook log match (no health field);
  * the `notify_queue_ppm` alert text says server-wide;
  * the secret-rotation deploy note for R105-02 is not needed;
  * the stats counters' age bound is 60–85 s (the `engine_stats_age_s` 2 min alert is
    unchanged).
* **Agent 11 or the lead (SECURITY.md):** the "Revoked sessions" row text proposed in review
  §4.6.
* **Lead:** add `cargo check --release --locked -p csl-api --all-targets` to the CLAUDE.md
  verification list.

### Decisions needed from the lead
1. R105-07: amend the text to the code (lease check on fenced writes and job starts only)
   rather than require a per-batch check in the engine loop.
2. R105-08: require the one-line fix before phase 3.
3. R105-09: accept without a fix.
4. R105-10: accept the uncounted leaderless gap with the stated bound (about 45 s per failover
   on a direct connection), with no phase-3 task.
5. R105-02: confirm that `CSLSRV` stays in both modes (one uncontended statement per batch in
   `single` mode).
6. R94-13: keep `cfg(debug_assertions)` plus the CI release gate; the feature stays optional.

### Recommended next steps
1. Agent 08: the R105-08 swap with the remaining phase-3 code items (R94-08 remainder, R102-10,
   R105-11 head-of-line).
2. Agent 01: an API.md/ARCHITECTURE.md §8 pass for the `postgres`-mode realtime notes.

## 2026-12-07 — T2.112: API.md and ARCHITECTURE.md describe ADR-0018 cluster mode

### Tasks completed
* API.md, docs only, no wire change. ADR-0018 "Consequences" asked for these updates:
  * §1: a new "Deployment modes" paragraph covering `single` (one process, in-process push) and
    `postgres` (revocations, highlights, quarantine notices and the match fan-out over the bus;
    engine and maintenance on their leaders; cluster-wide stats; `CSL_WS_REVALIDATE_S` ≤ 60).
    It keeps "exactly one instance until phase 3" visible and says that every 429 budget and
    socket cap is per instance (N × per client, the accepted bound for N ≤ 3, Decision 3). It
    also notes that the upload capacity cap and the quotas are cluster-wide, and that the
    ADR-0017 window is per instance.
  * `GET /v1/admin/storage`: `maintenance_job_panics` is the process's own count in `single`
    mode and the sum over live instances in `postgres` mode; a decrease means a restart.
  * `GET /v1/admin/stats/telemetry`: "Process-local (F-08d)" is replaced by the `single`-mode
    statement (own engine, 60–75 s old). The `postgres` text was already there.
  * Monitoring-credential limit: per instance.
  * §2 telemetry ingest: in `postgres` mode the ack follows the ingest commit and never waits
    for the engine (Decision 4).
  * §3 realtime: the limits are per instance (replaces "Process-local like the hub (F-08d)").
    Revocation is described per mode: the origin closes its own sockets at once, other
    instances get the push through the bus (target p99 ≤ 1 s, not measured yet), catch-up takes
    about 15 s after a loss or a full queue, and the backstops are revalidation (≤ 60 s in
    `postgres` mode) and the F-45 timer. A new "Other pushes in `postgres` mode" paragraph
    covers delivery through the bus, highlights from the engine leader with failover lateness,
    what catch-up recovers and repeats, and `clip_quarantined` without catch-up (T2.96 item 14).
    The outage `goodbye{server_shutdown}` (Decision 2, "Listener outage") is described next to
    graceful shutdown.
* ARCHITECTURE.md:
  * §6: the highlight push comes from the engine leader in `postgres` mode.
  * §8: a new "Deployment model" bullet covers exactly one instance until phase 3, the phase-3
    gate, both modes, what stays per instance, and the mode-switch and rollback rule.
  * §8: the ADR-0017 and ADR-0016 bullets now say "implemented" (T2.55, T2.46). They were
    still listed as "Planned".

### Files modified
* `API.md`, `ARCHITECTURE.md`, `docs/agents/AGENT-01-architecture.md`.

### Tests performed
* Docs only. No code or contract changed, so no cargo or pnpm run was needed. I checked every
  statement against DECISIONS.md ADR-0018 (Decisions 1–7, Consequences, the T2.96, T2.99 and
  T2.110 amendments) and the code: `cluster/health.rs` `summed_job_panics`,
  `highlights.rs` `stats()`, `hub.rs` `goodbye_all_keep_serving` (close code 1001, hub stays
  open), and `config.rs` `MAX_WS_REVALIDATE_S_POSTGRES = 60`.
* `grep -n "F-08d\|process-local" API.md ARCHITECTURE.md` returns nothing. Added prose lines
  are ≤ 100 columns.

### Outstanding issues
* Stale "process-local"/F-08d/single-instance statements remain outside the two files. They are
  listed for the lead below. Three are in my own crate (`csl-contracts` doc comments), and I
  left them out because this task is docs-file only:
  * `crates/csl-contracts/src/monitoring.rs:258`: `maintenance_job_panics` "(process-local)".
  * `crates/csl-contracts/src/api.rs:794`: the same field, "Process-local".
  * `crates/csl-contracts/src/api.rs:860-861`: `HighlightEngineCounters`, "process-local …
    with several API instances each would report … (F-08d)" for `single` mode.
  These are comment-only fixes with no wire effect. I can do them as a separate
  `contracts:` commit if the lead agrees.

### Dependencies on other agents
* **Agent 08** (`services/api`):
  * `services/api/README.md:127-130`: "Single instance assumption … Path to several instances
    (F-08d): see `src/hub.rs` (… shared rate limiter …)". ADR-0018 supersedes this, and it
    rejected the shared limiter.
  * `services/api/README.md:193`: "`ignored_*` counters are process-local (F-08d) … sum the
    per-instance values". In `postgres` mode every instance serves the leader's row.
  * `services/api/README.md:186-188`: "60 to 75 s" is the `single`-mode figure; `postgres` mode
    gives 60–85 s.
  * `services/api/README.md:178`: `maintenance_job_panics` "since process start; resets on
    restart". In `postgres` mode it is summed over live instances.
  * `services/api/README.md:95`: "revocations on the same instance are pushed at once". In
    `postgres` mode they reach every instance through the bus.
  * `services/api/README.md:83`: "per process, like every limit" is still correct; "per
    instance, ADR-0018 Decision 3" would be clearer (optional).
  * Module docs: `src/hub.rs:4-34` ("Scaling … (F-08d, documented, not implemented)", a plan
    ADR-0018 replaced) and `:261` (`revoke_families` "Process-local (F-08d)"),
    `src/ratelimit.rs:1-2` ("a multi-instance deployment needs a shared (Redis) limiter",
    contradicting Decision 3), `src/realtime.rs:24`, `src/verifier.rs:64`, `src/admin.rs:910`.
* **Agent 13** (`infra/`, `docs/release`):
  * `infra/deploy/fly.toml.example:12`: "keeps rate limits and the realtime hub in process: run
    exactly ONE machine until a shared limiter / pub-sub exists". The rule stands, but the
    reason should now be "until ADR-0018 phase 3".
  * `infra/deploy/README.md:16` ("Exactly one instance: rate limits and the realtime hub are
    in-process") has the same issue.
  * `docs/release/ops-alerting.md:15-19`: `maintenance_job_panics` "resets on restart",
    telemetry "60–75 s delayed", "Counters are per process (F-08d)". In `postgres` mode they are
    cluster-wide and 60–85 s.
* **Agent 11 / lead** (SECURITY.md): line 74 "SEC-021 (caps per process, F-08d)". It is still
  true, but it could cite ADR-0018 Decision 3 (the accepted per-instance bound for N ≤ 3).
* **Lead** (shared files): `PROGRESS.md:24` ("ADR-0018 … accepted; not implemented (F-82)") and
  `TASKS.md:74` ("single-instance, see F-08d") are out of date. There is no root README.md, so
  no deployment-model statement exists there.

### Recommended next steps
1. Lead: approve the `csl-contracts` doc-comment fix (Agent 01) and route the Agent 08 and
   Agent 13 doc items above, ideally together with the phase-3 deploy docs.
2. Once Agent 10 measures the revocation p99, replace "target, not yet measured" in API.md §3
   with the figure.

## 2026-12-07 — T2.116: `csl-contracts` doc comments describe ADR-0018 cluster mode

### Tasks completed
* Fixed the stale ADR-0018 statements found in T2.112 (doc comments only; no type, field,
  serde or wire change):
  * `MonitoringStorageHealth::maintenance_job_panics` (was "(process-local)") and
    `StorageAnalytics::maintenance_job_panics` (was "Process-local"): `single` mode is the
    process's own count since start, reset on restart; `postgres` mode is the sum over live
    instances (`api_instances` rows seen within 60 s, ADR-0018 Decision 7). A decrease means a
    restart in both modes.
  * `HighlightEngineCounters` (was "process-local … (F-08d)"): `single` mode serves this
    process's engine, 60–75 s old; `postgres` mode serves the engine leader's stats row on every
    instance, 60–85 s old, the empty result for 60 s after a leader change, and the R105-10
    leaderless gap (about 45 s per failover on a direct connection). Counters can come out low,
    never high (SEC-307 unchanged).
  * `TelemetryEngineStats`: one added sentence that points to `HighlightEngineCounters` for the
    per-mode source and age.
* Grepped the crate for other `process-local`, `F-08d` and process-scoped statements: none
  left (the remaining "per-process" hits are WASAPI process loopback, unrelated).

### Files modified
* `crates/csl-contracts/src/api.rs`
* `crates/csl-contracts/src/monitoring.rs`

### Tests performed
* `cargo fmt --all --check`: clean.
* `cargo clippy -p csl-contracts --all-targets -- -D warnings`: clean.
* `cargo test -p csl-contracts`: `test result: ok. 59 passed; 0 failed`.
* `RUSTDOCFLAGS="-D warnings" cargo doc -p csl-contracts --no-deps`: no warnings.
* Golden fixtures (`csl-integration-tests`): `contract_fixtures` `ok. 15 passed`,
  `contract_props` `ok. 20 passed`, `known_contract_issues` `ok. 7 passed`. No fixture changed.
* `git diff` contains only `///` lines.

### Outstanding issues / dependencies on other agents
* None new. The T2.112 requests to Agent 08 (`services/api` README and module docs), Agent 13
  (`infra/deploy`, `docs/release/ops-alerting.md`) and the lead still stand.

### Recommended next steps
* Lead: merge; this closes the `csl-contracts` item of T2.112's list.
