# Agent 12 — Quality Assurance & Testing

## 2026-12-06 — T1.12 QA harness, contract stability, telemetry simulator, test plan

### 1. Tasks completed
| Deliverable | Status | Where |
|---|---|---|
| Harness scripts (pg, S3 emulator, media check, fixtures, verify-all) | done, shellcheck-clean | `tools/qa/` |
| Contract golden fixtures + stability tests + proptests + SteamID tests | done | `tests/integration/` |
| Telemetry simulator (`telemetry-sim` + library + reference ingest model) | done | `tests/integration/src/{sim,reference}.rs`, `src/bin/telemetry-sim.rs` |
| Test plan and traceability | done (section 6, paste-ready for TESTING.md) | this file |
| E2E skeleton (`#[ignore]`, compiles) | done | `tests/integration/tests/e2e_pipeline.rs` |
| Contract review findings | done (section 5) | this file + `tests/known_contract_issues.rs` |

### 2. Files created / modified
* `tools/qa/`: `common.sh`, `pg.sh`, `s3-emulator.sh`, `media-check.sh`, `gen-fixtures.sh`, `selftest.sh`, `verify-all.sh`.
* `tests/integration/Cargo.toml` (deps: csl-telemetry, anyhow, clap, ureq; dev: proptest; bin `telemetry-sim`).
* `tests/integration/src/`: `lib.rs`, `contract_cases.rs` (sample registry for all wire types), `sim.rs`, `reference.rs`, `harness.rs`, `bin/telemetry-sim.rs`.
* `tests/integration/fixtures/contracts/**` — **176 golden JSON fixtures** (api, clip, desktop, highlight, realtime, recorder, settings, telemetry, time).
* `tests/integration/tests/`: `contract_fixtures.rs`, `contract_props.rs`, `sim_scenarios.rs`, `sim_cli.rs`, `known_contract_issues.rs`, `e2e_pipeline.rs`.
* `Cargo.lock` is modified by the new dependencies and is **intentionally not committed** (root file, shared). The lead regenerates it on merge (`cargo build -p csl-integration-tests`).
* Runtime state lives in gitignored `tools/.venv` and `tools/.cache`.

### 3. Harness usage
```bash
tools/qa/pg.sh up                       # start/verify PG16 (pg_ctlcluster), idempotent
tools/qa/pg.sh reset csl_qa_api         # drop+create; prints postgres://postgres:postgres@127.0.0.1:5432/csl_qa_api
tools/qa/pg.sh url csl_qa_api | list | drop csl_qa_api   # names must match ^csl_qa_[a-z0-9_]+$ (hard guard)

eval "$(tools/qa/s3-emulator.sh start | grep ^export)"   # moto on :5102, bucket csl-qa-test
tools/qa/s3-emulator.sh status|stop|env [port]
#  exports CSL_S3_TEST_ENDPOINT/ACCESS_KEY/SECRET_KEY/BUCKET/REGION (+ AWS_* equivalents; dummy keys)

tools/qa/gen-fixtures.sh [--force] [--seconds N]          # -> tools/.cache/fixtures (printed)
tools/qa/media-check.sh clip.mp4 --expect-tracks 3 --min-duration 10 --fps 144 --faststart [--codec h264|any] [--no-decode]
tools/qa/selftest.sh                                      # proves media-check accepts good / rejects bad files (16 cases)
tools/qa/verify-all.sh [--quick] [--no-services] [--skip-pnpm] [--skip-windows]   # Markdown table, exit 1 on FAIL

cargo run -p csl-integration-tests --bin telemetry-sim -- list
telemetry-sim print clutch --truth                        # JSON lines: headers + body_raw (exact signed bytes) + expectation
telemetry-sim post match-5v5 --url http://127.0.0.1:8080 --server-id <uuid> --secret <s>   # exit 1 on any expectation mismatch
```
`media-check.sh` fails on: unparsable/truncated container (ffprobe stderr is treated as failure), wrong video count/codec, audio track count, duration bounds, fps (±1 %), zero-duration streams, missing faststart, and **any** decode warning in a full `ffmpeg -xerror` pass.

Simulator scenarios (15): `match-1v1|2v2|5v5|8v8` (best-of-3, random duels, downed→killed, reconnect noise), `clutch` (1v3), `team-wipe` (5 kills, no losses), `multi-kill` (4 kills in 6.6 s), `team-kill`, `duplicates`, `out-of-order`, `replayed-seq`, `bad-signature` (tampered / wrong secret / malformed header), `skewed-timestamp` (±400 s rejected, +290 s accepted), `oversize-batch` (501), `server-mismatch` (header ≠ body server id). Each plan carries per-request `Expectation` and, for scripted scenarios, `GroundTruth` (clutch/team-wipe/multi-kill/teamkill/kill totals) that P2 tests assert against. Deterministic for a given seed/now.

### 4. Tests performed + results
```
cargo test -p csl-integration-tests
  contract_fixtures  15 passed      (176 fixtures: golden stability, variant coverage, SteamID/JS-safety, constants, compat)
  contract_props     18 passed      (proptest, 256 cases each: all key types + ClockMapping/TimeWindow laws)
  sim_scenarios      19 passed      (independent replay validator, ground truth, signatures, reference-model expectations)
  sim_cli             4 passed      (real binary vs in-process HTTP server running the reference model, all 15 scenarios)
  e2e_pipeline        1 passed, 6 ignored   (T2.6 skeleton)
  known_contract_issues 0 passed, 7 ignored (each FAILS when un-ignored: evidence for findings C-1,2,4,5,7,8,14)
cargo clippy -p csl-integration-tests --all-targets -- -D warnings   -> clean
cargo fmt --all --check                                              -> clean
shellcheck -x tools/qa/*.sh                                          -> clean
tools/qa/verify-all.sh  -> fmt PASS, clippy PASS, test PASS (66 passed, 0 failed, 13 ignored workspace-wide),
                           win-check PASS (csl-capture/audio/uploader/localdb), shellcheck PASS, media-selftest PASS,
                           pnpm desktop/admin SKIP (apps absent)
```
Mutation check: renaming a contract field on the wire (`#[serde(rename = "dist")]` on `distance_m`) makes `golden_fixtures_are_stable` fail; renaming a Rust field fails to compile the fixtures. Moto sanity: bucket create + multipart + SigV2/SigV4 presigned part PUT + complete verified (see quirk Q-1).

### 5. Findings in `csl-contracts` and neighbours (be critical)
Evidence tests exist for items marked [T]. Severity: H/M/L.

| ID | Sev | Finding |
|---|---|---|
| C-1 [T] | M | `ClockMapping` arithmetic is unchecked: extreme `server_offset_ms` (e.g. from a bad time-sync sample) panics in debug / wraps silently in release. Use `checked_*`/`saturating_*` or clamp offsets at the sync layer. |
| C-2 [T] | M | A non-finite `f32` (e.g. `fps_actual = 0/0` in the recorder) serializes to JSON `null` and then **fails to deserialize into the same type**, so one NaN poisons a whole `RecorderStatus` frame (and `AppStatus`, `ClipMetadata.video.fps`). Sanitize at producers or add `#[serde(deserialize_with)]` tolerant reader. |
| C-3 | L | `Highlight.score` (0..100), `AudioSourceSettings.volume` (0..2), `ClipSettings.min_score`, `part_size`/`part_count` etc. are documented ranges with no validation anywhere; a hand-edited settings file can feed garbage to the recorder. Add `validate()` methods/newtypes. |
| C-4 [T] | H | No forward-compat escape for new `TelemetryEventKind`s: one unknown `type` rejects the **entire batch** (up to 500 events). A plugin one release ahead of the backend silently stops all telemetry. Add `#[serde(other)] Unknown` (ignore+count) or per-event tolerant parsing at ingest. |
| C-5 [T] | H | `RegisterClipRequest = ClipMetadata` carries `local_path` (user's absolute path) and `owner`. Nothing in the type stops the desktop from sending the local path, contradicting SECURITY.md ("local paths never sent") and the doc comment; `owner` is client-controlled input. Use a dedicated request DTO without `local_path`/`owner`/`upload`. Also: `local_path` uses `skip_serializing_if`, so `ClipSavedNotice`/local DB JSON round trips drop it when None only; fine, but the dual use of one struct for local+wire is the root cause. |
| C-6 | M | Missing types referenced by API.md: ingest ack `{accepted, duplicates}` (QA defined `IngestAck` locally in the sim), `GET /health`, all admin DTOs (review, assign, collections, storage analytics, server registration `{server_id, secret}`, download URL), desktop command payload/return types (`list_audio_devices`, `list_encoders`, `update_clip` patch, `delete_clip`), `Page` query params, `ServerMessage` error/close frames. Agents 07/08/09 will invent them independently → drift. Add before implementation. |
| C-7 [T] | M | `SteamId` deserialization accepts non-canonical strings (`"+7656…"`, leading zeros) that re-serialize differently; any string-keyed dedupe/ACL on the wire form is bypassable. Reject non-canonical forms. |
| C-8 [T] | L | `SteamId(0)` and values outside the individual-account range (`< 76561197960265729`) are accepted; telemetry with junk ids reaches the engine/DB. |
| C-9 | M | Replay protection is under-specified: "seq values it has already accepted" — is a *lower unseen* seq rejected? Is a partially-replayed batch a 4xx or a 2xx with fewer `accepted`? Are duplicates (same `event_id`) vs. replays (same `seq`, new id) distinguished? The sim marks these `Unspecified`/`NoneAccepted`; `reference.rs` documents the QA reading. Needs a decision (ADR). Also unspecified: seq reset after secret rotation / plugin restart ("for the lifetime of the server secret" implies the plugin must persist seq across restarts). |
| C-10 | M | Signature covers `{timestamp}.{body}` only; `X-CSL-Server` and the request path are **not** bound. The backend must check header == `body.server_id` (sim scenario `server-mismatch`) and use the secret of the header's server; document it. Within the ±300 s window a captured request can be re-sent verbatim (harmless only because of event-id/seq dedupe). |
| C-11 | L | `match_key` is "plugin-local, stable within a match" but not guaranteed unique across server restarts; the backend key must be `(server_id, match_key)` and should reject reuse after `MatchEnded`. Recommend a UUID. |
| C-12 | M | Recorder IPC has no version handshake (`Hello{protocol, build, pid}`); desktop/recorder version skew after an update/crash-restart cannot be detected. Realtime has `Hello.protocol`, IPC does not. |
| C-13 | L | `ServerMessage` has no `Error`/`Goodbye{reason}` (token expiry, revoked session, protocol mismatch); `ClientMessage` has no re-auth/`Subscribe`. Clients will have to infer from socket close codes. |
| C-14 [T] | L | `TimeWindow`/`Highlight.window` can be inverted (`end < start`) or empty and still deserialize; the desktop would request negative-length clips. `SaveClipRequest` likewise allows `end_us <= start_us`. |
| C-15 | L | `ApiError.code` is a free `String`; clients cannot match exhaustively. Provide an enum with `#[serde(other)]`. |
| C-16 | L | `ClipQuery` has no serde defaults (`sort`, `limit`, `offset` mandatory) and `limit` is unbounded; UI/DB agents must agree. `EventId`/`ids` accept any UUID version (nil UUID is a valid `EventId`). |
| C-17 | L | Suicide (`attacker == victim`) and NPC/environment kills are not distinguishable from player kills except via `attacker: None`; the highlight engine must handle `attacker == victim` (add a sim scenario when Agent 04 lands). |
| C-18 | info | Contract is otherwise consistent: snake_case everywhere, internally tagged enums, SteamIDs always strings (verified over all fixtures), no JSON integer above 2^53 in any sample (`seq`/`request_id` are u64 but only Rust/C# parties see large values). Float fields are `f32`; wire text is the shortest f32 repr (e.g. `143.856`), TS sees the same literal. |

Other observations
* **Moto quirk Q-1**: presigned `upload_part` PUT with `Content-Type: application/x-www-form-urlencoded` (the Python/urllib default) makes moto 5.x parse the body as a form and crash (`part_number` is None → HTTP 500). Send no content-type or `application/octet-stream` (reqwest with a byte body is fine). Agent 06 should keep this in mind when interpreting 500s from the emulator.
* Port 5101 is used by another agent's moto; QA uses **5102** only (the script refuses to stop a moto it did not start).
* `tools/qa/verify-all.sh` starts/stops the emulator only if it was not already running, and leaves Postgres running.

### 6. Test plan & requirements traceability (paste into TESTING.md)
Levels: **U** unit, **I** integration, **E** end-to-end, **M** manual/hardware. Environments: **L** Linux CI/container, **W** Windows CI (hosted, no GPU), **H** hardware lab (NVIDIA, AMD, Intel). "Impossible here" = cannot execute in this Linux container (marked 🔒; needs W/H).

Legend of owners of the code under test is omitted; test IDs are stable references for PROGRESS.md.

#### 6.1 Recording (60–240 fps), replay buffer, crash recovery, encoders
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| REC-01 | U | L | Pacer fed by fake clock at 60/144/240 fps with jittered frame arrival | emitted PTS spacing = 1/fps ±1 frame never accumulates; duplicate/drop counters exact; no panic when producer stalls |
| REC-02 | I | L | Mux synthetic H.264 (fixtures from `gen-fixtures.sh`, B-frames 0/2) via `csl-capture` MP4 muxer → `media-check.sh --fps F --faststart --expect-tracks N` | ffprobe clean, full decode with no warnings, PTS/DTS monotonic, ctts correct for B-frames, duration within 1 frame |
| REC-03 | I | L | Muxer fuzz: truncated writes, odd sizes (1x1, 7680x4320 SPS), 1 h of 240 fps timestamps (64-bit stts/overflow) | no panic; valid file or typed error; no 32-bit overflow |
| REC-04 | U | L | Replay ring buffer: keyframe snapping, `SaveClip` ranges before/after/straddling buffered window, eviction under `max_memory_mb` | start snaps back to IDR, clamps; memory ≤ cap; never splits GOP; `RangeNotBuffered` when empty |
| REC-05 | U | L | Property: random push/evict/save sequences vs model | saved clip frames == model frames |
| REC-06 | I | L | IPC framing (u32 LE + JSON, 1 MiB cap) with partial reads, oversize, garbage, interleaved events | rejects >1 MiB without allocating; resync/close on garbage; request_id correlation holds |
| REC-07 | I | L | Recorder supervisor vs simulated recorder that crashes/hangs/answers late (T2.1) | restart with exponential backoff; in-flight `SaveClip` fails with typed error, clip library unaffected; UI status reflects `recorder_connected` |
| REC-08 | E | W | Kill `csl-recorder.exe` mid-save; restart | partial output is either absent or a valid MP4 (never corrupt); buffer re-arms ≤ N s |
| REC-09 | M 🔒 | H | WGC capture of Rust at 1080p/1440p/4K @60/144/240; alt-tab, fullscreen-borderless, resolution change, monitor unplug (`DeviceRemoved`) | captured fps ≥ 99 % of target, frames_dropped ≤ 0.1 %, recovery from device removal ≤ 5 s, no black frames after resize |
| REC-10 | M 🔒 | H | NVENC (RTX), AMF (RX), QSV (Arc/iGPU) each H.264 + HEVC (+AV1 where supported): `list_encoders`, encode 10 min, 240 fps | each vendor selected by `EncoderPreference::Auto`; fallback to software MFT when HW unavailable (no crash); output decodes in ffprobe; bitrate within ±10 % of rate control |
| REC-11 | I | W | Media Foundation software-encoder smoke (hosted runners) | produces decodable 60 fps clip; `EncoderUnavailable` raised cleanly for missing HW |
| REC-12 | U | L | `Settings → RecorderConfig` mapping (fps/resolution Fit/rate control/keyframe interval) | exact translation, validation rejects out-of-range (see C-3) |
| REC-13 | M 🔒 | H | 2 h soak at 144 fps | no memory growth > 5 %, no handle leaks, no drift of A/V (see AUD-04) |

#### 6.2 Audio (separate tracks, sync, drift)
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| AUD-01 | U | L | Resampler (44.1/48/96 kHz ↔ 48 kHz) with sine sweeps | frequency error <0.1 cents, THD+N ≤ −60 dB, no clicks at block boundaries |
| AUD-02 | U | L | Drift controller with synthetic clocks ±50–200 ppm | corrected drift ≤ 1 ms over 2 h simulated; no audible glitch (max sample delta bound) |
| AUD-03 | U | L | Mixer: gains 0–2.0, clipping/limiting, mute, N sources | exact math vs reference; no overflow; Mix track = sum of enabled sources |
| AUD-04 | I | L | Mux AAC-ADTS fixtures + video; `media-check --expect-tracks N`; compare audio/video start/end with ffprobe | A/V offset ≤ 40 ms start and end; track order Mix first; roles/metadata as `AudioTrackInfo` |
| AUD-05 | I | L | Track model for `separate_tracks` on/off, sources disabled | track count = enabled sources + Mix; none uploaded without opt-in (privacy) |
| AUD-06 | M 🔒 | H | WASAPI per-process loopback (game, Discord), mic; default-device change, device unplug (`AudioDeviceLost`) | audio continues/resumes ≤ 2 s; no cross-bleed between game and voice tracks; mic opt-in honoured |
| AUD-07 | M 🔒 | H | Clap/beep sync test: record flash+beep, measure offset in clip | |offset| ≤ 40 ms after 2 h (hardware lab, scripted waveform) |

#### 6.3 Highlights (kinds, scoring, false-positive reduction)
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| HLT-01 | U | L | One test per `HighlightKind` using `telemetry-sim` scenarios and `GroundTruth` (clutch 1v3, team wipe 5, multi-kill 4/6.6 s, kill streak, long shot, headshot, round/match win) | detected kinds ⊇ truth; correct `player`, `opponents`, `team_size`, `count` |
| HLT-02 | U | L | False-positive set: `team-kill`, suicide/env deaths, disconnect noise, duplicates, replays, out-of-order | zero highlights credited to teamkills/suicides; duplicates do not double count; engine output identical for shuffled input |
| HLT-03 | U | L | Windows: pre/post-roll, merge of overlapping highlights, `peak_ms ∈ window`, window within match | `start ≤ peak ≤ end`; merged windows are disjoint; `event_ids` ⊆ ingested ids |
| HLT-04 | U | L | Score model properties (monotone in kills/opponents/headshot, bounded 0..=100, no NaN) | proptest; `min_score` filter honoured |
| HLT-05 | I | L | Full matches 1v1…8v8 × 5 seeds through engine | no panic; highlight count within sane bounds; deterministic across runs; throughput ≥ 50 k events/s |
| HLT-06 | I | L | Engine ↔ contracts: output serializes to golden `Highlight` shape; `HighlightSource::Telemetry{verified:true}` only for signed server events | contract fixtures stay green; manual highlights are never `verified` |
| HLT-07 | E | L | T2.6 clutch scenario → WS `HighlightDetected` within 2 s | see E2E-01 |
| HLT-08 | M 🔒 | H | Real tournament scrim with plugin on a Rust server: compare auto-clips vs human review (precision/recall) | precision ≥ 90 %, recall ≥ 85 % on kills/clutch/wipes (targets to be ratified) |

#### 6.4 CSL integration & authenticity
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| CSL-01 | U | L | Signing KAT (independent Python HMAC), tamper, skew ±300/301 s, malformed headers | covered by `signature_known_answer` + `csl-telemetry` tests |
| CSL-02 | I | L | `telemetry-sim post <scenario>` against backend for `bad-signature`, `skewed-timestamp`, `server-mismatch`, `oversize-batch`, `replayed-seq`, `duplicates`, `out-of-order` | each response meets its `Expectation`; nothing stored for rejected requests (DB check) |
| CSL-03 | I | L | Server registry: register → secret shown once → rotate → old secret rejected; secret hashed/encrypted at rest | rotation effective ≤ 1 s; DB contains no plaintext secret |
| CSL-04 | I | L | Seq persistence across plugin restart and secret rotation (decision C-9) | behaviour per ADR; no silent event loss |
| CSL-05 | I | L | `CslDirectory` adapters against a mock HTTP directory (contract tests, no live 8v8.gg) | maps tournament/team/player; handles 404/timeouts; never invents endpoints |
| CSL-06 | E | L | Clip authenticity: client-claimed `verified` ignored; `verified` set only from server events | forged client clip metadata is stored unverified (T2.6) |
| CSL-07 | M 🔒 | H | Oxide/Carbon plugin on a real Rust dedicated server (needs Rust server + .NET) | emits all event kinds; survives reload; no client-side effect; batch ≤ 500; clock skew ≤ 300 s |
| CSL-08 | M | — | External: written confirmation from CSL/Facepunch regarding EAC (tracked blocker, not testable) | n/a |

#### 6.5 R2 upload, resume, dedupe, bandwidth
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| UP-01 | I | L | `ObjectStore` against moto (:5102): create/presign/list/complete/abort/head/delete; part-size boundaries (5 MiB min, last part short, 10 000 parts) | all ops succeed; ETags round-trip; abort leaves no object; quirk Q-1 respected |
| UP-02 | I | L | Presigned URL TTL ≤ 15 min and per-part scoping (URL for part 3 cannot write part 4 / another key) | enforced by signature; expired URL rejected (clock-shifted) |
| UP-03 | I | L | Uploader resume: abort after N parts / kill process / network flap (toxiproxy-like TCP proxy in test) | resumes from `completed_parts`; final object sha256 == source; no re-upload of finished parts |
| UP-04 | I | L | Dedupe: same sha256+size registered twice | 409 with existing clip id; no second object |
| UP-05 | I | L | Bandwidth limiter (`max_upload_kbps`, in-match throttle) with a rate-measuring local sink | average within ±20 % of limit over 30 s; throttle toggles within 2 s of `MatchUpdate` |
| UP-06 | I | L | Quota / size cap / content-type pinning | 413/403 as spec; content-type mismatch rejected |
| UP-07 | I | L | Corruption: part bit-flip, wrong ETag list on complete | `complete` rejected or checksum mismatch detected; clip status `Failed{retryable}` |
| UP-08 | M | external | Live Cloudflare R2: multipart, CORS-less PUT, lifecycle (abort stale uploads), egress presigned GET | same as UP-01 against real R2 (**pending credentials**; moto is not proof of R2 compatibility) |

#### 6.6 UI flows
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| UI-01 | U | L | Desktop React components with mocked Tauri `invoke`/events using golden fixtures (`fixtures/contracts/**` shared with TS) | render states: idle/buffering/error, clip list sort/filter, upload progress, notices |
| UI-02 | E | L | Playwright (Chromium) against the Vite build with a fake Tauri bridge: sign-in device flow, settings change persisted, manual clip, favorite/tag/delete, play clip | all flows complete; no console errors; a11y smoke (axe) no serious violations |
| UI-03 | I | L | TS contract mirror test: every fixture parses with the generated/handwritten TS types and re-serializes equal | guarantees `contracts.ts` ↔ `csl-contracts` parity |
| UI-04 | E | L | Visual regression screenshots (light/dark, 1280×800 and 1920×1080) | diff ≤ 0.1 % |
| UI-05 | M 🔒 | W/H | Real Tauri/WebView2 window: hotkeys (Alt+F10/F9), tray, global shortcuts while Rust is focused, asset-protocol clip playback | works with Rust fullscreen-borderless; no focus steal |

#### 6.7 Backend: auth, RBAC, realtime
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| BE-01 | I | L | Migrations on empty PG16 (`csl_qa_*`), re-run idempotent, down/up if provided | clean; schema matches expectations (indexes, FKs) |
| BE-02 | I | L | Device flow with fake OpenID provider: start/poll/expire/deny/complete; strict `return_to`/realm/`claimed_id` regex; replayed assertion | only valid assertions approve; `check_authentication` performed server-side |
| BE-03 | I | L | Tokens: opaque, SHA-256 at rest, 15-min access, rotating refresh with reuse detection → family revoked | DB holds no raw tokens; reuse invalidates both |
| BE-04 | I | L | RBAC matrix: every route × {anon, player, editor, admin} (generated from API.md) | exact 401/403/2xx; admin audit log row per mutation |
| BE-05 | I | L | Clip registration idempotency on `id`; ownership checks; `DELETE` removes object + row | other users get 404/403; no cross-user leakage |
| BE-06 | I | L | WebSocket: `Hello` first, ping/pong time sync (offset error ≤ RTT/2), auth via subprotocol and `?access_token=`, per-user fanout, reconnect, slow-consumer backpressure | messages golden-shaped; no cross-user highlight delivery |
| BE-07 | I | L | Rate limiting (429) and request size limits | thresholds per config; `Retry-After` present |
| BE-08 | I | L | Telemetry ingest correctness (CSL-02) and idempotency under concurrency (N parallel posts of same batch) | exactly one copy stored; counters correct |
| BE-09 | I | L | Fuzz JSON bodies (cargo-fuzz or proptest on handlers) | no 5xx, no panics |

#### 6.8 Admin features
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| ADM-01 | I | L | Highlights queue filters (tournament/match/team/player/kind/min_score/status/sort/cursor) over seeded DB | results exact; stable pagination; no N+1 (query count bound) |
| ADM-02 | I | L | Download presign (original quality), review (approve/reject/needs_edit + note), assign, collections | state machine enforced; only editor/admin; audit log |
| ADM-03 | I | L | Storage analytics totals vs S3 emulator listing | equals ± in-flight uploads |
| ADM-04 | E | L | Playwright admin dashboard: login as editor, filter, preview, approve, download | flows pass; RBAC hides admin-only controls and server rejects anyway |
| ADM-05 | M | W | Browser matrix (Chromium/Firefox/WebKit) smoke | no layout break |

#### 6.9 Performance targets (<3–5 % FPS loss)
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| PERF-01 | M 🔒 | H | Rust benchmark scene (fixed route, CSV via PresentMon/CapFrameX) with/without recorder at 60/144/240 fps, per vendor encoder | avg FPS loss ≤ 3 % (NVENC) / ≤ 5 % (AMF, QSV); 1 % lows loss ≤ 5 %; recorded in BENCHMARKS.md with method |
| PERF-02 | M 🔒 | H | Recorder CPU/GPU/mem during 30 min buffer | CPU ≤ 5 % of one core avg, RAM ≤ `max_memory_mb` + 150 MB, GPU 3D ≤ 3 % |
| PERF-03 | I | L | Pipeline micro-benchmarks (`criterion`): muxer, ring buffer, mixer, resampler, highlight engine | no regression > 10 % vs baseline in CI trend |
| PERF-04 | I | L | Backend ingest load: 500-event batches × 50 rps for 5 min (`telemetry-sim post` loop) | p99 < 200 ms, zero errors, DB CPU sane |
| PERF-05 | I | L | WS fan-out 2 000 clients, highlight latency | p99 server→client < 250 ms |
| PERF-06 | E | L | Telemetry→highlight latency (sim → `HighlightDetected`) | p95 ≤ 2 s |
| PERF-07 | M 🔒 | H | Upload impact on game FPS with throttle on/off | in-match throttle keeps FPS loss ≤ 1 % extra |

#### 6.10 Security & anti-cheat constraints
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| SEC-01 | U | L | Static policy scan (CI script): forbid `WriteProcessMemory`, `ReadProcessMemory`, `CreateRemoteThread`, `SetWindowsHookEx`, `NtReadVirtualMemory`, `MinHook`/`detours`, `OpenProcess` with `PROCESS_VM_*`, input injection (`SendInput`), `LoadLibrary` into foreign processes in `crates/**`, `apps/**` | zero matches outside an allow-list with justification (WASAPI process loopback uses `ActivateAudioInterfaceAsync`, not OpenProcess VM rights) |
| SEC-02 | I | L | Secret scan (gitleaks) + binary strings scan of release desktop/recorder for R2/S3 keys, `AKIA`, private keys | none; presigned TTL ≤ 15 min asserted |
| SEC-03 | I | L | `cargo audit`, `cargo deny`, `pnpm audit`; lockfiles committed | no high/critical unwaived advisories |
| SEC-04 | I | L | Release build gating: dev mocks/fake data compiled out (`cfg`/feature check; grep symbol table) | none in `--release` artefacts |
| SEC-05 | I | L | Authz fuzz/IDOR: access other users' clips/uploads/parts | 403/404 always |
| SEC-06 | M 🔒 | W | Named pipe ACL (other local user cannot connect; request size limits) | access denied |
| SEC-07 | M 🔒 | H | Run Rust with EAC enabled on a test account with recorder + app running (WGC/WASAPI only) | no EAC kick/ban across 20 sessions; plus external confirmation (CSL-08). Record as evidence, never as "approved" |
| SEC-08 | I | L | Privacy: voice/mic never uploaded unless enabled; `local_path` never in any request body (finding C-5) | request-capture test on mock backend |
| SEC-09 | I | L | Telemetry authenticity (CSL-02/03/06) | forged data never produces `verified` highlights |

#### 6.11 Installer / update
| ID | Lvl | Env | Method | Pass criteria |
|---|---|---|---|---|
| INS-01 | I | W | Build MSI/NSIS in CI, silent install/uninstall in a Windows runner VM; WebView2 bootstrapper | exit 0; files/registry/shortcuts as manifest; uninstall removes app, keeps user clips |
| INS-02 | I | W | Code signing verification (`signtool verify /pa`) | valid chain on installer and exes |
| INS-03 | I | L/W | Updater: signature verification with wrong key/tampered manifest/downgrade attack | rejected; valid update applies; rollback on failed start |
| INS-04 | M 🔒 | H | Upgrade path v(N-1)→v(N) keeps settings, library, queued uploads; recorder restarted after update (see C-12) | no data loss |
| INS-05 | M 🔒 | H | Clean Windows 10/11, no VC++/WebView2 present, UAC prompts, autostart | first-run succeeds |

#### 6.12 End-to-end (T2.6, `tests/integration/tests/e2e_pipeline.rs`)
| ID | Lvl | Env | Scenario |
|---|---|---|---|
| E2E-01 | E | L | `e2e_clutch_from_telemetry_to_admin_dashboard`: register server → sim `clutch` → WS highlight (Clutch{3}, verified) → simulated recorder SaveClip → media-check → multipart upload to emulator → admin queue + download (sha256 equal) |
| E2E-02 | E | L | `e2e_adversarial_telemetry_produces_no_highlights` (6 adversarial scenarios) |
| E2E-03 | E | L | `e2e_false_positive_reduction` (team-kill + all formats vs ground truth) |
| E2E-04 | E | L | `e2e_upload_resume_and_dedupe` |
| E2E-05 | E | L | `e2e_rbac_matrix` |
| E2E-06 | E | L | `e2e_clock_skew_alignment` (local clock −30 s/+2 s/+45 s) |
| E2E-07 | M 🔒 | H | Full chain with real recorder + real Rust server + plugin (pre-release gate) |

#### 6.13 Requirement → test traceability
| Requirement area | Tests |
|---|---|
| Recording 60–240 fps | REC-01..03, REC-09, REC-13, PERF-01..02 |
| Replay buffer | REC-04, REC-05, REC-07 |
| Crash recovery | REC-07, REC-08, INS-04 |
| NVENC / AMF / QSV | REC-10, REC-11 |
| Audio separate tracks / sync / drift | AUD-01..07 |
| Highlight kinds & false-positive reduction | HLT-01..08, E2E-03 |
| CSL integration / authenticity | CSL-01..08, SEC-09, E2E-02/06 |
| R2 upload / resume / dedupe / bandwidth | UP-01..08, E2E-04, PERF-07 |
| UI flows | UI-01..05 |
| Backend auth / RBAC / WS | BE-01..09, E2E-05 |
| Admin features | ADM-01..05 |
| Performance (<3–5 % FPS loss) | PERF-01..07 |
| Security / anti-cheat constraints | SEC-01..09, CSL-08 |
| Installer / update | INS-01..05 |
| Contract stability | `contract_fixtures`, `contract_props` (automated, L) |

**Impossible in this container (need Windows and/or GPU hardware):** REC-08, REC-09, REC-10, REC-13, AUD-06, AUD-07, UI-05, PERF-01, PERF-02, PERF-07, SEC-06, SEC-07, INS-01..05, E2E-07, CSL-07 (needs a Rust dedicated server + .NET), HLT-08. REC-11 and the Windows-only unit tests run on hosted Windows CI (no hardware encoders). UP-08 requires real R2 credentials (not available).

#### 6.14 Proposed TESTING.md additions
```
## Quick start (Linux)
tools/qa/verify-all.sh                 # full suite + Markdown table (see tools/qa/README in script header)
tools/qa/pg.sh reset csl_qa_<name>     # DB for one test run (csl_qa_* only)
eval "$(tools/qa/s3-emulator.sh start | grep ^export)"   # moto on :5102
tools/qa/media-check.sh <clip.mp4> --expect-tracks N --fps F --min-duration S --faststart
cargo test -p csl-integration-tests    # contract golden fixtures, proptests, simulator tests
UPDATE_FIXTURES=1 cargo test -p csl-integration-tests --test contract_fixtures   # ONLY for ADR-approved wire changes; review diff
cargo run -p csl-integration-tests --bin telemetry-sim -- post <scenario> --url <backend>
Env vars: CSL_QA_DATABASE_URL (csl_qa_* only), CSL_QA_API_URL, CSL_S3_TEST_{ENDPOINT,ACCESS_KEY,SECRET_KEY,BUCKET}
Test DB name in this file (`csl_test`) should become `csl_qa_*`: the harness refuses any other name.
```
CI recommendation: Linux job runs `verify-all.sh --skip-windows`; Windows job runs `cargo check/test` for csl-capture/csl-audio + software-MFT smoke; nightly job runs proptests with `PROPTEST_CASES=4096` and `cargo test -- --ignored` for the known-issues crate to track fixes.

### 7. Decisions
* Golden fixtures are generated from Rust samples (not hand-typed) but verified in three ways (file == sample serialization, file → typed == sample, typed → JSON == file) and reviewed by eye for wire correctness; changes require `UPDATE_FIXTURES=1` + diff review. Serialization goes through JSON **text**, so `f32` appear exactly as on the wire.
* Strict whole-document equality was chosen (even additive optional fields change a fixture) because the task is "any accidental wire change fails CI"; additive changes are a one-command, reviewed update.
* Variant coverage uses exhaustive `match`es: adding a variant to a contract enum breaks compilation of the QA crate until a fixture is added.
* The simulator's `Expectation::Unspecified/NoneAccepted` encode contract ambiguity (C-9) instead of guessing; `reference.rs` is an executable QA reading of the spec, not an implementation to reuse.
* The telemetry-sim default secret/server id are public dev constants; the binary only speaks plain HTTP (no TLS) by design (local QA).
* `known_contract_issues.rs` tests are `#[ignore]` and assert desired behaviour, so un-ignoring them turns each finding into a regression test once fixed.
* moto port 5102; Postgres DBs `csl_qa_*` only (hard guard in `pg.sh` and `QaEnv::qa_database_url`).

### 8. Outstanding issues
* E2E tests are skeletons (6 ignored) until T1.08/T2.1–T2.4 land; `World::boot` needs a way to start the backend and an admin bootstrap.
* Contract findings C-1…C-17 await Agent 01 decisions; fixtures will need regeneration once C-5/C-6 introduce new DTOs (additive).
* TS mirror parity test (UI-03) cannot be written until `apps/desktop/src/lib/contracts.ts` exists; the fixtures are ready to be consumed.
* No hardware access: all 🔒 items are untested.
* `Cargo.lock` change not committed (see §2).

### 9. Dependencies on other agents
* Agent 01: decide C-4, C-5, C-6, C-9, C-10, C-12 (ADR); add missing DTOs.
* Agent 05: confirm replay/seq semantics and plugin seq persistence; expose a fake-OpenID/test mode knob is Agent 08's.
* Agent 08: test-mode config (overridable Steam OpenID endpoint, admin bootstrap CLI/seed, S3 endpoint env vars, `GET /health`), return `{accepted, duplicates}`; env var names for DB/S3.
* Agents 02/07: recorder IPC transport abstraction usable on Linux (Unix socket) and a gated simulated-recorder hook for T2.1/T2.6.
* Agent 04: must handle teamkill, suicide (`attacker == victim`) and out-of-order input (ground truth available from the sim).
* Agent 06: moto quirk Q-1; live-R2 validation (UP-08).
* Agent 13: CI jobs per §6.14.

### 10. Recommended next steps
1. Lead: merge, regenerate `Cargo.lock`, paste §6/§6.14 into TESTING.md, add `verify-all.sh` to CI.
2. Agent 01: triage the findings table; add DTOs and un-ignore `known_contract_issues` tests as they are fixed.
3. P2: fill `e2e_pipeline.rs` steps in the order T2.2 → T2.3 → T2.1 → T2.4 (each `TODO(T2.x)` marker is a function boundary).
4. Add the SEC-01 static policy scan and SEC-02/03 jobs (cheap, high value for the anti-cheat claim).
5. Schedule the hardware-lab matrix (REC-09/10, AUD-06/07, PERF-01/02, SEC-07) before any performance claim goes into BENCHMARKS.md.

## 2026-12-06 — T2.6 server-side end-to-end pipeline

(The lead added this section from Agent 12's hand-back: the agent's own write to this file was
refused by the harness. Content is condensed from the agent's report.)

### Tasks completed
* `tests/integration/tests/e2e_server_pipeline.rs` + `e2e_support/{mod,api,steam}.rs`: real `csl-api`
  binary, PostgreSQL 16 and moto S3. Full Steam OpenID through a fake provider (no auth shortcut).
  It runs only with `CSL_QA_E2E=1`; otherwise it skips.
* Independent highlight oracle: `tests/integration/src/oracle.rs`, `tests/highlight_oracle.rs`.
  It is written from the documented rules, not the engine code, and also runs offline.
* `tools/qa/e2e.sh` runner (`--strict` fails on reproduced findings). It honours `CSL_QA_VENV`.
* `telemetry-sim --first-seq` / `SimConfig::first_seq`.

### Coverage
* Admin and player device-code sign-in, including negatives: no CSRF, no login cookie, replayed
  assertion, device code reused.
* Server registration, with the secret never listed.
* ADR-0012 realtime: the player sees 0 feed entries mid-round and 9 at round end; staff see 9 live;
  no alive counts are sent to players.
* ADR-0014 verified highlights: forged or foreign highlight ids attach nothing.
* Duplicate clip upload gets 409.
* Uploads, with SEC-006 checked by a SigV4 oracle. A wrong-size part is caught by the backend at
  complete. Complete is idempotent.
* Quotas: 413 and 429.
* Admin queue → approve → collection → download, with an identical sha256.
* Telemetry negatives: replayed seq, bad signature, ±400 s skew, server mismatch, oversize batch,
  out-of-order seq.
* Secret rotation grace, and a deactivated server.
* GDPR export and `DELETE /v1/me`; the deleted account's socket gets `Goodbye{SessionRevoked}`.

### Results (agent run, base 71d8958)
* fmt clean; clippy clean.
* `cargo test --workspace`: 477 passed, 0 failed, 8 ignored.
* shellcheck clean.
* `e2e.sh`: 1 passed in 60.7 s.
* Highlight precision and recall were 1.0000 for every kind:
  * HTTP pipeline: 9 matches, 100 highlights.
  * Offline, live delivery: 52 matches, 757 highlights.
  * Offline, burst replay: 50 matches, 673 highlights.

### Findings
* **QA-E2E-01 (medium):** the declared sha256 is not checked against the uploaded bytes
  (`services/api/src/uploads.rs`, `complete`). Tracked as F-27 (async verifier). Until it lands,
  treat sha256 as client-declared.
* **QA-E2E-02 (low):** `quota::validate_env` was not called at startup. **Fixed by T2.8**
  (`validate_policy_env` in `main.rs`).
* **QA-E2E-03 (low, design limit):** a match is dropped whole if its start is more than 10 min old
  (`crates/csl-highlights/src/config.rs:137`). This happens on backlog replay after an outage.
  Document it for plugin authors, or add a stale-drop metric.
* **Observation:** revoked sessions' sockets close only on the 60 s periodic token check. There is
  no immediate push.
* **Observation:** highlight rows keep the SteamID after account deletion (game-server data).
  They expire with `CSL_RETENTION_HIGHLIGHT_DAYS`. Document this in the privacy docs.

### Outstanding
* moto does not verify presigned signatures. A MinIO or R2 leg would prove storage-side
  rejection.
* The desktop-side end-to-end steps are still `#[ignore]` in `e2e_pipeline.rs`.
* Missing coverage: an editor-role RBAC matrix, and refresh-token reuse.

### Dependencies
* Agent 08: F-27 (QA-E2E-01), and the API.md revocation-delay wording.
* Agent 04: QA-E2E-03.
* Agent 13: an `e2e.sh` CI job (PG 16 plus a moto/botocore venv, about 75 s).

## 2026-12-06 — F-39: e2e for T2.9 (sha256 verifier, quarantine, immediate revocation)

### Tasks completed
* `e2e_server_pipeline.rs` now runs the API with `CSL_MAINT_SHA256_INTERVAL_S=1`. The upload step still
  completes the QA-E2E-01 mismatch upload (complete returns 200 by design).
* New `verifier_flow` polls `GET /v1/admin/clips/{id}` (30 s bound) until `sha256_verification=mismatch` and asserts:
  * `quarantined_at` is set, and the clip no longer reads as uploaded;
  * the object is gone from moto (polled up to 10 s; it was already gone at the first check);
  * the clip is absent from every page of the admin queue, and the honest clip is listed;
  * admin download and `POST /v1/clips/{id}/upload` both give 409 with `reason: quarantined`;
  * the owner's websocket got `clip_quarantined{reason: sha256_mismatch}`;
  * exactly one `clip.quarantine` audit row exists;
  * the honest 11 MiB clip reaches `verified`.
* QA-E2E-01 is now a passing assertion, not a finding. `--strict` passes with 0 findings.
* New `revocation` step (two throwaway users):
  * Refresh-token reuse: a legitimate refresh leaves the socket open; the reuse returns 401 and the socket
    gets `Goodbye{SessionRevoked}` within 2 s.
  * Role change (`POST /v1/admin/users/{id}/roles`): the target's socket gets the Goodbye within 2 s, and the
    admin's own session stays valid.
* The GDPR step's Goodbye wait is cut from 75 s to 2 s and now requires `SessionRevoked`.
* Still gated on `CSL_QA_E2E=1`.

### Results
* `CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict`: **1 passed, 0 failed** in 58.6 s; "findings reproduced: 0".
  Run time is unchanged from the T2.6 run (60.7 s).
* Observed timings:
  * mismatch quarantined 1.0 s after upload;
  * honest clip verified, object deletion immediate;
  * refresh-reuse Goodbye 0.02 s;
  * role-change Goodbye 0.04 s;
  * account-deletion Goodbye was already queued when the 2 s wait started.
* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets -- -D warnings`: clean.
* `cargo test --workspace` (PG 16 + moto, `CSL_DATABASE_URL=postgres://postgres:postgres@localhost:5432/csl_test`): **502 passed, 0 failed, 8 ignored**.

### Files modified
* `tests/integration/tests/e2e_server_pipeline.rs` (only file; `tools/qa/e2e.sh` needed no change).

### Findings / product bugs
None new. The T2.9 behaviour matched API.md in every checked respect.

### Outstanding
* The account-deletion latency is only bounded, not measured, because the wait starts after the DB and store checks.
* Not covered: logout-triggered revocation and cross-instance push (F-08d, in-process only).
* The moto leg still cannot test presigned-signature rejection (storage side).
* Not covered: the verifier `error` path (missing object, retries) and the 5 GiB+ and byte-budget behaviour.

### Dependencies on other agents
* None. Agent 13: the CI `e2e.sh` job still needs adding, as before.

### Recommended next steps
* Add an editor-role RBAC matrix to the e2e.
* Add a logout-revocation case.
* Add a verifier `error` case: delete an object from moto before the tick and expect state `error`.

### F-39 addendum: merged state (ec47f12, includes 8b3d55c)
* `security_round2.rs` (Agent 11, now owned by QA) compiles and passes alongside the F-39 changes: 6 passed, 0 failed, 1 ignored (SEC-206, a known open issue with an ignore reason).
* `tools/qa/e2e.sh --strict` on the merged state: 1 passed, 0 failed in 65.5 s; findings reproduced: 0.

## 2026-12-07 T2.56 (F-72): e2e isolation for concurrent runs

### Tasks completed
* `e2e.sh`: database defaults to `csl_qa_e2e_<pid>_<epoch>_<rnd>` (override `CSL_QA_E2E_DB`), dropped at exit unless `CSL_QA_KEEP_DB=1`; moto port defaults to a free port (bind-tested + machine-wide claim dir), always started and stopped by the run; `CSL_QA_E2E_PORT` explicit keeps the old reuse-and-leave-running behaviour.
* `pg.sh prune <prefix> [hours]`: drops `csl_qa_<prefix>_<pid>_<epoch>_<rnd>` databases older than 6 h (default) whose pid is gone (`kill -0`); live-pid or recent databases are never touched. e2e.sh calls it at start.
* `common.sh`: `qa_unique_db`, `qa_claim_port`, `qa_release_port`.
* `verify-all.sh` (had fixed `csl_qa_verify` and port 5102): same isolation (unique DB, dropped at exit; free port, `CSL_QA_S3_PORT` override). Not run end to end (full workspace suite); shellcheck and the shared helpers are exercised by e2e.sh.
* `tools/qa/README.md` added. `s3-emulator.sh` / `pg.sh` keep explicit-argument defaults (5102) for manual use. `--strict` semantics and `findings reproduced: N` / `test result:` lines unchanged.

### Files
`tools/qa/common.sh`, `e2e.sh`, `pg.sh`, `verify-all.sh`, `README.md`.

### Tests (CSL_QA_VENV=/home/user/.moto-venv, PG 16)
* Two `e2e.sh --strict` started 2 s apart: A moto :5177 db csl_qa_e2e_1637_..._7d405f, B moto :5153 db csl_qa_e2e_1760_..._9396b5; both `test result: ok. 1 passed; 0 failed` (56.4 s / 55.9 s), `findings reproduced: 0`, rc 0, both DBs dropped.
* Explicit `CSL_QA_E2E_DB=csl_qa_e2e_custom CSL_QA_E2E_PORT=5144`: used both, 1 passed, dropped.
* prune: dead-pid old DB dropped; live-pid old DB and recent dead-pid DB kept.
* After runs: no leftover csl_qa_e2e_* databases or port claims; the lead's moto on :5121 untouched. `shellcheck -x tools/qa/*.sh` clean.

### Outstanding / dependencies
* None. A pre-existing `csl_qa_verify` database on this machine (old fixed name) is left alone; drop it manually if unused.
* Isolation assumes one machine (pid liveness); not valid for a shared remote PG across hosts.

## 2026-12-07 — T2.66 / F-79 (m-15): `#[ignore]` placeholder tests removed

Tasks completed: deleted the four `#[ignore]` tests in `tests/integration/tests/e2e_pipeline.rs`
(they only called `pending(...)`, which always errors) plus the unused scaffolding (`pending`,
`World`, `RealtimeProbe`, `SimulatedRecorder`, `truth_clutch`). The non-ignored
`e2e_environment_report` is kept; module doc updated.

Disposition (verified by grep of the covering code, not by trusting reports):
* `e2e_clutch_from_telemetry_to_admin_dashboard`: server side covered by `e2e_server_pipeline.rs`
  (register server, signed telemetry, pushed highlight scored vs oracle, upload, admin queue/
  download/review). The recorder + real desktop part is hardware-bound: release-checklist section 5
  "End to end" item.
* `e2e_upload_resume_and_dedupe`: covered in `e2e_server_pipeline.rs` `upload_flow` (resume returns
  `completed_parts == [1,3]`, same id idempotent 200, same content new id 409 `duplicate_clip`).
  Throttle +-20 % is a desktop-uploader measurement (BENCHMARKS.md), not server E2E.
* `e2e_rbac_matrix`: covered in `e2e_server_pipeline.rs` (`admin_flow` 403 for player reviewing,
  401 cases, `revocation` refresh-token reuse 401 + `Goodbye{SessionRevoked}`) and services/api
  `admin.rs`.
* `e2e_clock_skew_alignment`: offset estimation/mapping unit-tested in
  `apps/desktop/src-tauri/src/timesync.rs` and `csl-contracts` `ClockMapping`; real-recorder
  alignment is hardware-bound.

Files modified: `tests/integration/tests/e2e_pipeline.rs`, this report.

Tests: fmt --check clean; clippy -p csl-integration-tests --all-targets -D warnings clean; cargo test -p csl-integration-tests: 100 passed, 0 failed, 0 ignored (e2e_pipeline 1, e2e_server_pipeline 1 self-skips without env).

Dependencies on other agents (Agent 13/lead owns docs/release/release-checklist.md): add under
section 5 a bullet: "- [ ] **Clip window and clock alignment**: with the desktop clock offset by
-30 s, +2 s and +45 s, a highlight's saved clip (real recorder, `ClockMapping::server_unix_to_capture`)
contains the peak moment within pre/post-roll (+-1 s) after time sync (min-RTT over >=5 pings)."
The "End to end" bullet already covers clutch -> upload -> admin playback.

Outstanding: none. Next steps: none for F-79.
