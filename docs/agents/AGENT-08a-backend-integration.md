# Agent 08a — Backend integration (T2.2)

Date: 2026-12-07 · Branch: worktree of the main dev branch · Scope: `services/api` ↔
`csl-storage` / `csl-telemetry` / `csl-highlights`, ADR-0012 enforcement, admin SPA serving,
`migrate` subcommand, scale note (F-08d). Closes F-08a, F-08b, F-13a (backend half), SEC-003
(backend half), and the backend half of SEC-002 (engine-authored highlights in the clip path).

## Tasks completed

1. **R2 (F-08a).** `build_store()` constructs `csl_storage::R2Store` from `CSL_R2_*`
   (`store::build_r2_store`, `impl_dyn_store!(R2Store)` lives in the library so tests use it too).
   Config accepts the Terraform `backend_env` shape (`CSL_R2_ENDPOINT`, `_REGION`, `_PATH_STYLE`)
   as well as `CSL_R2_ACCOUNT_ID` (endpoint derived). Production mode fails fast, naming every
   missing variable; `http://` endpoints only for localhost. The memory store stays behind
   `--features dev-memory-store` + `CSL_DEV_MEMORY_STORE=1`.
2. **Telemetry (F-08b).** The handler now uses `csl_telemetry::ingest::verify_request_with`
   (secret list: current + previous secret while `prev_secret_expires_at` is in the future;
   `X-CSL-Server == body.server_id` → 400) and `validate_batch` (via it); the backend's own
   validator is gone. Plus two backend-only rules (`match_started` needs a key and a roster).
   New `seqguard` module: Postgres guard with the identical semantics of `InMemorySeqGuard`
   (high-water + 1024 window, `TooOld`, `Duplicate`), **async and inside the ingest
   transaction** (a rolled-back batch never burns seqs; `FOR UPDATE` serialises one server's
   batches). Parity with the in-memory guard is pinned by a randomized test. Unknown kinds and
   `TooOld` seqs are counted in `ignored` (contract doc, C-4); replays in `duplicates`.
   Missing/malformed headers stay 401 (not 400 as `IngestError::http_status` suggests) so server
   ids cannot be enumerated; existing tests rely on it.
3. **Highlights.** `highlights::EngineSink` implements the `HighlightSink` seam.
   * Engine granularity: **one `HighlightEngine` per game server**, per-match state inside keyed
     by `match_key` (so effectively `(server_id, match_key)`). A per-match engine was rejected on
     purpose: frontier, clock-offset estimate, clip floors and "a new `MatchStarted` closes the
     earlier matches" are server scoped in the engine; splitting would change detection results.
   * `bind_match_id` before every batch; `tick(now)` every `CSL_HIGHLIGHT_TICK_MS` (500 ms).
   * Snapshots: dirty engines persisted every `CSL_HIGHLIGHT_SNAPSHOT_S` (5 s) and on shutdown
     (`highlight_engine_snapshots`); at start `restore()` loads them and **replays
     `telemetry_events` received since the snapshot (−2 min margin)**, so a crash between
     snapshots loses nothing (engine de-duplicates by event id). Highlights that finalize during
     the replay are stored/pushed idempotently.
   * Finalized highlights → `highlights` row (server-authored, ADR-0014; new `server_id` column)
     → `ServerMessage::HighlightDetected` to the owning user (by SteamID); players without an
     account keep the row with `user_id` NULL for admin use. `Provisional` outputs are never
     pushed (they would leak "something happened" mid-round, ADR-0012).
   * Integration tests: signed telemetry → engine → row → WebSocket → clip registered with that
     `highlight_id` is verified; a different player citing it is not; account-less player;
     snapshot/replay restore; deterministic ids.
4. **ADR-0012 in realtime (SEC-003).** During a live round players get: no `FeedEvent`, no
   alive counts, and **no per-kill `MatchUpdate`** (timing would reveal kills); `MatchUpdate`
   only at match start / round start / round end. On `RoundEnded` the round's feed is replayed
   from `telemetry_events` (ascending) followed by `RoundEnded` and the score update; a kill of
   an already finished round arriving late is delivered immediately; kills without a `round`
   are withheld (never leaked). Staff observers (editor/admin connections **not on the roster**)
   keep the live view (alive counts, live feed); a staff user who is on the roster gets the
   player view. Own highlights are still pushed when final (ADR: desktop holds the notification
   until `RoundEnded`). Hub gained `subscribe_as(user, staff)`, `send_staff`, `connected_staff`.
5. **Admin SPA.** `spa.rs`: `/admin` from `CSL_ADMIN_DIR` with SPA fallback for extension-less
   paths, `immutable` caching under `/admin/assets`, real 404 (`no-store`) for missing files,
   `no-cache` for the shell, CSP from AGENT-09 **plus `frame-ancestors 'none'`**,
   `Referrer-Policy: no-referrer`, `nosniff` (`X-Frame-Options: DENY` was already global).
   A `CSL_ADMIN_DIR` without `index.html` only logs a warning (the image always sets the
   variable, even when built without the SPA).
6. **CLI.** `csl-api [serve]`, `csl-api migrate` (needs only `CSL_DATABASE_URL`, idempotent),
   `--version`/`--help`. `CSL_AUTO_MIGRATE` (default true); `false` ⇒ refuses to start while
   migrations are pending.
7. **Scale note (F-08d).** Documented in the module docs of `src/hub.rs` and README: Postgres
   `LISTEN/NOTIFY` behind `Hub::send`/`send_staff` (the only fan-out entry points), shared rate
   limiter, one engine owner per game server (advisory lock), migrate job. Not implemented.

## Files

Created: `services/api/src/{seqguard.rs,spa.rs}`,
`services/api/migrations/20261207100001_integration.sql` (`telemetry_seq_state`,
`telemetry_seq_seen`, `highlight_engine_snapshots`, `game_servers.prev_secret_*`,
`highlights.server_id`, index `telemetry_events(server_id, received_at)`),
`services/api/tests/{r2_storage,highlights_engine,spa,seqguard,cli}.rs`, this report.
Modified: `src/{main,config,telemetry,highlights,realtime,hub,store,db,maintenance,lib,app}.rs`
(`app.rs`: 3 lines mounting the SPA), `Cargo.toml` (+`csl-highlights`, tower-http `fs`),
`tests/common/mod.rs` (`spawn_full` with store/sink override), `tests/telemetry_realtime.rs`
(ADR-0012 tests; batch seq order fixed), `README.md`.

## Tests

* `cargo clippy -p csl-api --all-targets -- -D warnings`: clean · `cargo fmt --all --check`: clean.
* `cargo test -p csl-api`: all green (unit 15; auth 17; admin 15; clips_uploads 8; telemetry_realtime 16 incl. 3 new ADR-0012/replay-window/grace tests; highlights_engine 3; seqguard 3; spa 2; cli 3; r2_storage 1).
* `cargo test --workspace` (with `CSL_S3_TEST_ENDPOINT` set): 419 passed, 0 failed.
* `r2_storage` against moto 5.x on port 5121 (`CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5121`):
  register → create upload (3 parts of 5/5/1 MiB) → presign → PUT → complete → staff download
  URL → bytes sha256-identical — passed.

## Findings / outstanding issues

* **Rotation grace is not produced yet.** The columns and verification exist
  (`game_servers.prev_secret_enc/_expires_at`), but `admin::servers_rotate` (Agent 08b area)
  still kills the old secret immediately. Request: on rotate, move the current `secret_enc`
  into `prev_secret_enc` with `prev_secret_expires_at = now + grace` (e.g. 10 min). Batches
  signed with the old secret during grace are stored under the *new* epoch.
* `csl_telemetry::batch::validate_batch` does not require `match_key` on `match_started`
  (backend adds the check); suggest moving it into the crate (Agent 05).
* Highlights finalized while no engine tick runs (process down) are only emitted after restart
  + replay; the desktop's replay buffer (150 s) may already have rolled over. Unavoidable.
* Staff observers get live data only via WebSocket pushes of matches touched after they
  connect (no catch-up `MatchUpdate` for staff on connect).
* `highlights.status = 'delivered'` means "queued to at least one local socket"; under a
  multi-instance hub this moves to the listener (see hub docs).
* Dedupe-capacity/`Late` handling of the engine after a restart relies on the replay margin
  (2 min); a plugin outage > margin simply starts a fresh frontier.

## Dependencies on other agents / contract change requests

* **Agent 08b (admin.rs):** rotate → populate `prev_secret_*` (above). `GET /v1/admin/highlights`
  may now also show highlights of players without an account (`user_id` NULL) and `server_id`.
* **Agent 07 (desktop):** must not surface `HighlightDetected` content before `RoundEnded`
  (ADR-0012); `FeedEvent`s now arrive only after the round ended, in order, before `RoundEnded`.
* **Agent 09 (admin):** `/admin` is served same-origin; `connect-src 'self'` — no
  `VITE_API_BASE_URL` needed.
* **Lead / infra (`infra/deploy`):** `CSL_AUTO_MIGRATE=false` + `csl-api migrate` job now
  possible; image `CSL_ADMIN_DIR=/srv/admin` works as is; env.example gains
  `CSL_R2_ENDPOINT/REGION/PATH_STYLE`, `CSL_AUTO_MIGRATE`, `CSL_HIGHLIGHT_*`.
* **Contracts:** no change required. (Optional: a `ServerMessage::HighlightRetracted` if
  provisional highlights are ever surfaced; not needed now.)

## Next steps

Desktop side of ADR-0012 (T2.3); multi-instance hub when a second API instance is planned;
real-telemetry calibration of the engine thresholds (F-04b).

---

# 2026-12-06 — T2.8: backend follow-ups F-25 + additive contract field F-19 (Agent 08)

Base: `claude/csl-capture-multi-agent-9c4sq9` merged at 9736c2f (≥ 71d8958). Commits:
`bb09bdc` contracts (F-19 + `ReauthRequired`, incl. API persistence), `b9716d9` api (F-25),
`af807a8` plugin (F-19 emit), plus a docs commit (API.md, DECISIONS.md, this report).

## Tasks completed

**F-19 — `map` (lead-approved additive, ADR-0011 compatible; one line added under ADR-0011).**
* `csl-contracts`: `map: Option<String>` with `#[serde(default, skip_serializing_if =
  "Option::is_none")]` on `TelemetryEventKind::MatchStarted`, `MatchContext`, `LiveMatch`;
  `telemetry::is_valid_map_name` + `MAX_MAP_NAME_CHARS = 64` (1–64 chars, not blank, no control,
  zero-width, word-joiner or bidi-override characters). Unit test for old/new JSON + the rule.
* Backend: migration `20261208100001_t28_map_and_upload_capacity.sql` (`matches.map text`,
  CHECK 1..64 chars as a backstop). Ingest rejects an invalid map (400, batch not applied); a
  re-sent `match_started` without a map keeps the stored one (`COALESCE`). Clip registration
  copies `map` from the server's match row only (the client's `match_context.map` is discarded
  with the rest of the claimed context); admin clip responses carry it inside
  `AdminClipItem.clip.match_context`; `GET /v1/matches/live` returns it. Null when unknown —
  nothing is inferred.
* Oxide plugin 1.1.0: `map` = `server.level` when it passes the same rule; omitted when
  `server.levelurl` is set (custom map: the level name would be a guess) or invalid; never
  truncated. Uncompiled here; staging checklist item 6 added in the plugin README.
* Golden fixtures regenerated (`UPDATE_FIXTURES=1`): 12 files gain `"map"`, new
  `api/error_code_reauth_required.json`; proptest strategies cover `map`.

**F-25 (services/api).**
1. Startup: `csl_api::validate_policy_env()` runs `ratelimit::validate_proxy_env()`,
   `quota::validate_env()` and the retention policy parse right after `Config::from_env`;
   `serve` exits with `invalid configuration: …` naming the variable before touching the DB or
   R2. `CSL_MAINT_*` are validated by `Config`.
2. Maintenance (`maintenance.rs` rewritten): three jobs with their own intervals — prune
   (`CSL_MAINT_PRUNE_INTERVAL_S` 600), `account::process_pending_deletions`
   (`CSL_MAINT_DELETIONS_INTERVAL_S` 300, batch `CSL_MAINT_DELETIONS_BATCH` 100),
   `account::retention_tick` with the process `RETENTION` policy
   (`CSL_MAINT_RETENTION_INTERVAL_S` 3600, batch `CSL_MAINT_RETENTION_BATCH` 1000). `0`
   disables a job; first run one interval after start (no hammering when crash-looping).
3. `ApiErrorCode::ReauthRequired` (contracts) + `ApiErr::reauth_required(window)`; both 403
   step-up paths use it (body unchanged: `code: "reauth_required"`, `reauth_window_s`).
4. HSTS `max-age=31536000; includeSubDomains` on every response (incl. errors/fallback) only with
   `CSL_TLS_TERMINATED_UPSTREAM=true` (warning if the public URL is not https).
5. Upload integrity at complete (`src/integrity.rs`): after the existing part-plan and HEAD size
   checks, **one ranged GET of the first 1 KiB** (`Store::read_prefix`; default implementation
   = 60 s presigned GET + `Range: bytes=0-1023`, body read chunk-wise and capped even if the
   provider ignores the range) must be an ISO-BMFF `ftyp` box (size sane, inside the window,
   whole brands) with an MP4-family brand, not a QuickTime/HEIF/audio major brand, followed by a
   known top-level box (`moov`/`mdat`/`free`/…) whose size fits in the object. Otherwise the
   object is deleted, the upload aborted, the clip reset to `not_uploaded`, 400
   `validation_failed` `reason: not_mp4`. Verified against moto: the read is a 206.
   **Residual risk** (documented in the module): the client `sha256` is still not verified, so a
   polyglot that starts like an MP4 passes; mitigated by pinned `video/mp4` + attachment on
   downloads (SEC-014), staff-only downloads, and dedupe only affecting the liar's own clips.
   **Full verification** belongs in an async verifier job (stream once into SHA-256, constant
   memory, `FOR UPDATE SKIP LOCKED` queue, quarantine on mismatch); per-part S3 checksums do not
   give the plain SHA-256. Not implemented.
6. Global in-flight cap: `CSL_UPLOAD_INFLIGHT_MAX_BYTES` (256 GiB default, `0` off, must be ≥
   `CSL_MAX_CLIP_BYTES`) over the declared sizes of `created`/`uploading` uploads younger than
   `CSL_UPLOAD_INFLIGHT_STALE_S` (12 h, ≥ 900). Checked in the create transaction after the
   quota check under `pg_advisory_xact_lock` (no overshoot, multi-instance safe; lock order user
   row → advisory lock, so no deadlock). Over the cap: 429 `rate_limited`,
   `reason: upload_capacity`, `Retry-After: 60` (the uploader already retries 429); no storage
   call is made; resumes are never refused. 429 rather than 503 so no new error code is needed.

## Files

Created: `services/api/src/integrity.rs`, `services/api/tests/t28_backend.rs`,
`services/api/migrations/20261208100001_t28_map_and_upload_capacity.sql`,
`tests/integration/fixtures/contracts/api/error_code_reauth_required.json`.
Modified: `crates/csl-contracts/src/{api,clip,realtime,telemetry}.rs`;
`services/api/src/{app,auth/mod,clips,config,dev_store,error,lib,main,maintenance,realtime,store,telemetry,uploads}.rs`,
`services/api/tests/{admin,cli,clips_uploads,common/mod,r2_storage,security_round1,telemetry_realtime}.rs`,
`services/api/README.md`; `tests/integration/src/{contract_cases,sim}.rs`,
`tests/integration/tests/{contract_fixtures,contract_props}.rs`, 12 fixture JSON files;
`crates/csl-highlights/src/sim/mod.rs`, `crates/csl-telemetry/src/batch.rs` (one `map: None`
each, required to compile); `plugins/oxide-csl-telemetry/{CSLTelemetry.cs,README.md}`;
`API.md`, `DECISIONS.md` (one paragraph under ADR-0011).

## Tests

* New: `t28_backend` (6: non-MP4 html/zip/QuickTime/zeros rejected + object deleted + only
  `read_prefix:…:1024` read; valid MP4 completes; in-flight cap incl. exact-cap, resume, release
  on complete; stale/aborted uploads do not count; HSTS on/off incl. 404; maintenance drains 5
  queued deletions in batches of 2 and applies audit retention; disabled job does not run),
  `cli::serve_fails_fast_on_invalid_policy_environment` (5 variables),
  `telemetry_realtime::match_map_is_optional_validated_and_persisted`, map assertions in
  `live_match_endpoint_tracks_state` and `match_context_is_kept_only_for_rostered_players`
  (forged client map discarded), typed `ReauthRequired` in `security_round1`,
  `r2_storage` now also uploads a non-MP4 to moto and expects 400 + object gone, unit tests
  `integrity::*` (3), `config::t28_settings_parse`, contracts `map_name_is_optional_additive_and_validated`.
* `cargo fmt --all --check`: OK. `cargo clippy --workspace --all-targets -- -D warnings`: clean.
* `CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5141 cargo test --workspace` (Postgres 16 `csl_test`
  cluster, moto 5141, stopped afterwards): **485 passed, 0 failed, 10 ignored**. csl-api:
  `lib 37 passed; admin 8; auth 17; cli 4; clips_uploads 15; highlights_engine 3; r2_storage 1
  (ran against moto: 206 ranged GETs in the moto log); security_round1 16; seqguard 3; spa 2;
  t28_backend 6; telemetry_realtime 17`. Contracts: `contract_fixtures 15 passed`,
  `contract_props 19 passed`, `csl-contracts lib 26 passed`.
* `apps/admin`: `pnpm install` OK, `pnpm typecheck` OK, `pnpm test`: **Tests 181 passed (181)**
  (golden fixtures with `map` and the new error-code file parse).
* Not run: `cargo check --target x86_64-pc-windows-msvc` (no Windows-only code touched); the C#
  plugin is not compiled anywhere.

## Outstanding issues

* `sha256` not verified server-side (see above); async verifier job not built.
* `ConVar.Server.level` / `levelurl` are assumed from the Rust server API, not compiled or run.
  Plugin `samples/` (Agent 05, signed) do not include `map`; they still parse.
* The cap counts *declared* bytes of active uploads (the API never sees the bytes); uploads
  abandoned for < 12 h hold capacity until stale. Ops can tune `CSL_UPLOAD_INFLIGHT_STALE_S`.
* `apps/desktop/src-tauri/fixtures/samples.rs` already does not compile against the contracts
  (`LiveTeam.alive: 4` vs `Option<u32>` since T2.0); it will also need `map` (not touched —
  separate workspace, Agent 07).

## Dependencies on other agents

* **Agent 09 (admin, hand-maintained `apps/admin/src/api/contracts.ts`):** add
  `'reauth_required'` to `API_ERROR_CODES` (handle it by re-login + retry), `map?: string | null`
  to `MatchContext` and show it where the match is shown; optionally show
  `reason: upload_capacity` / `not_mp4` messages.
* **Agent 07 (desktop, `apps/desktop/src/lib/contracts.ts`):** `map?: string | null` on
  `MatchContext` and `LiveMatch` (map art only when present, F-19); treat 400 `reason: not_mp4`
  on complete as permanent (do not retry); 429 `upload_capacity` is retryable after
  `Retry-After`. Fix `src-tauri/fixtures/samples.rs` (`alive`, `map`).
* **Agent 06 (uploader):** confirm 400 on complete is not retried and 429 honours `Retry-After`.
* **Agent 05 (telemetry):** add the `is_valid_map_name` check to
  `csl_telemetry::batch::validate_batch` (backend checks it today in `backend_checks`);
  optionally regenerate `samples/` with a `map`.
* **Lead / infra:** env.example + deploy: `CSL_TLS_TERMINATED_UPSTREAM=true` behind the edge,
  `CSL_UPLOAD_INFLIGHT_*`, `CSL_MAINT_*`. TASKS.md: F-19, F-25 done (except the sha256 verifier,
  suggest a new follow-up).

## Recommended next steps

Async sha256 verifier job (new F-item); TS mirror updates above; staging check of the plugin's
`server.level`; a live R2 check of the ranged GET (moto verified only).

---

# 2026-12-06 — T2.9: async sha256 verifier + quarantine (F-27, QA-E2E-01) and prompt session revocation (F-31) (Agent 08)

Merged `claude/csl-capture-multi-agent-9c4sq9` (fast-forward to 1acbc19). Commits:
`3b750ce contracts: add sha256 verification state and clip_quarantined (F-27)`,
`2418da1 api: push session revocation to open sockets (F-31)`,
`dd6f40f api: verify declared clip sha256 asynchronously and quarantine mismatches (F-27)`,
`0065f6d api: document sha256 verification and prompt session revocation (T2.9)`, plus this
report. Not pushed.

## Tasks completed

### F-27: asynchronous sha256 verifier (`services/api/src/verifier.rs`)
1. **State** (migration `20261209100001_t29_sha256_verification.sql`, forward-only): `clips`
   gains `sha256_verified` (`pending|verified|mismatch|error`, CHECK, default `pending`, so
   existing rows are queued), `sha256_attempts`, `sha256_next_attempt_at` (lease/backoff),
   `sha256_checked_at`, `sha256_last_error`, `quarantined_at`, plus a partial queue index
   (`upload_status='uploaded' AND sha256_verified='pending'`).
2. **Job**: runs in its own maintenance task (`maintenance::spawn_verifier`) so long hashes
   never delay pruning/deletions/retention. Each tick claims up to `CSL_MAINT_SHA256_BATCH`
   (20) due clips with `FOR UPDATE SKIP LOCKED` and a byte budget `CSL_MAINT_SHA256_MAX_BYTES`
   (20 GiB, running sum; the first clip is always taken so one huge clip cannot starve).
   The claim increments `sha256_attempts` and sets a lease (180 s + size at 4 MiB/s), so it is
   multi-instance safe and a crash only delays a clip. Objects are hashed with
   `buffer_unordered(CSL_MAINT_SHA256_CONCURRENCY)` (2, 1..=16). Interval
   `CSL_MAINT_SHA256_INTERVAL_S` (60, `0` disables).
3. **Streaming**: new default method `Store::hash_object(key, max_bytes)`: presigned GET
   through the store trait, body read chunk by chunk into `sha2::Sha256` (constant memory,
   never buffers the object), reads at most `max_bytes + 1`, 10 s connect / 60 s read timeout,
   no redirects, an overall per-object timeout of 120 s + size at 4 MiB/s. 404 (and a 403
   disambiguated by HEAD, needed for moto) means the object is missing.
4. **Outcomes**: match → `verified`; size or hash differs → quarantine; transient failure →
   back to `pending` with exponential backoff 60 s..1 h, `error` after
   `CSL_MAINT_SHA256_MAX_ATTEMPTS` (5); missing object → `error` at once. `error` clips stay
   available but are shown as unverified; operators can re-queue them via SQL
   (`services/api/README.md`).
5. **Quarantine** (`verifier::quarantine`, one transaction, guarded on `pending`+`uploaded` so
   it is idempotent and races with deletion/retention are harmless):
   `upload_status='not_uploaded'`, `quarantined_at`, `sha256_verified='mismatch'`; removed from
   every collection (positions compacted, collection rows locked first in id order, same order
   as the admin routes); the object (and the `approved_object_key` copy if any) queued in
   `pending_object_deletions` with reason `sha256_mismatch` and deleted right after commit;
   audit row `clip.quarantine` (system actor) with owner, declared and actual sha256, size,
   `object_deleted`, `collections_removed`; realtime `clip_quarantined {clip_id, reason}` to the
   owner. Effects: hidden from the admin queue and every list that requires `uploaded`;
   `GET /v1/admin/clips/{id}` still shows it (with the state) for investigation; download →
   409 `reason: quarantined`; adding it to a collection → 404; upload create for that clip →
   409 `reason: quarantined` (the client must delete it and register a new clip). Retention
   deletes quarantined rows after `clip_object_days`.
   **Delete vs move: delete.** S3/R2 have no move; copy+delete of objects > 5 GiB needs
   `UploadPartCopy`, which is not in `csl_storage::ObjectStore` (Agent 06's crate); keeping
   bytes known to differ from what the user declared (possibly hostile) has no product use, and
   the audit row keeps the forensic facts (both hashes, size, owner). An admin "hold for
   forensics" mode can be added later if ops asks for it.
6. **Dedupe decision** (`409 duplicate_clip`): considers `pending`, `verified` and `error`
   hashes, **not** `mismatch`. Requiring `verified` would break F-06a (the client re-registers
   right after upload, before the verifier has run) and open a window where duplicates are
   created; dedupe is per owner, so a lie can only hide the liar's own clips; once disproven the
   hash stops counting immediately. Implemented in `clips::fetch_clip_by_sha` and by rebuilding
   the unique index `clips_owner_sha_idx` with `AND sha256_verified <> 'mismatch'`, so the owner
   can register the real content afterwards.
7. **Contracts (additive, ADR-0011)**: `Sha256Verification` (`pending|verified|mismatch|error`,
   `#[serde(other)] Unknown`, default `Pending`); `AdminClipItem.sha256_verification`
   (`#[serde(default)]`) and `AdminClipItem.quarantined_at` (optional, skipped when absent);
   `ServerMessage::ClipQuarantined { clip_id, reason }`. 8 golden fixtures generated, an
   older-producer compatibility test (new fields stripped) and proptest round-trips added.
   Noted in DECISIONS.md under ADR-0011 for the lead to confirm.
8. **R2 `x-amz-checksum-sha256`**: not relied on. developers.cloudflare.com was blocked by
   this session's network policy, so R2 support could not be verified from official docs.
   Also, S3-style multipart checksums are checksums of part checksums ("composite"), not the
   plain SHA-256 of the file; this is from general S3 knowledge and was not verified here
   either. Proposed as a new F-item below. Documented in SECURITY.md and `src/integrity.rs`.
9. **QA-E2E-01** can now be resolved. Service-level tests:
   `t29_backend::verifier_verifies_honest_uploads_and_quarantines_mismatches` (dev store) and
   the moto leg of `tests/r2_storage.rs` (an MP4-headed upload with a wrong declared sha
   completes 200, `run_once` reports 1 mismatch, the object is gone from the bucket, admin shows
   `mismatch`). Complete still returns 200 by design (the backend never sees the bytes; hashing
   is asynchronous), so the e2e must change as described under "Dependencies".

### F-31: immediate `Goodbye{SessionRevoked}`
1. `Hub` connections now carry the session's refresh-token family and a one-shot revocation
   signal (outside the bounded message queue, so a full queue cannot delay it).
   `Hub::revoke_families(&[Uuid])` / `Hub::revoke_user(UserId)`.
2. Triggers: logout (`revoke_family`), refresh-token reuse (`rotate_refresh` reuse branch),
   role change sign-out and `DELETE /v1/me` (`revoke_user_families`, after commit). The socket
   loop `select!` is `biased` with revocation first; the socket sends
   `goodbye {reason: session_revoked}` and closes.
3. The session is also re-checked once right after registration (closes the race where a
   revoke lands between auth and registration). The periodic re-check stays as the backstop
   with `CSL_WS_REVALIDATE_S` (default 60, 1..=3600) and now checks the family, not just the
   user.
4. **F-08d limitation**: the push is in-process. With several instances, sockets on other
   instances close at the next re-check (≤ `CSL_WS_REVALIDATE_S`). The same applies to
   `clip_quarantined`. Documented in API.md, SECURITY.md and `src/realtime.rs`.

### Documentation
- **API.md**:
  - upload integrity paragraph (sha256 is client-declared until verified);
  - 409 `reason: quarantined` on upload create and admin download;
  - dedupe wording and the admin item fields;
  - `clip_quarantined` and a session revocation paragraph.
- **SECURITY.md**: threat-model rows "Upload content" and "Revoked sessions", and a sha256 trust paragraph.
- **`services/api/README.md`**: new env vars and an operations note.

## Files
* Created:
  - `services/api/src/verifier.rs`
  - `services/api/migrations/20261209100001_t29_sha256_verification.sql`
  - `services/api/tests/t29_backend.rs`
  - 8 fixtures under `tests/integration/fixtures/contracts/`:
    - `api/admin_clip_item_{verified,quarantined}`
    - `api/sha256_verification_{pending,verified,mismatch,error,unknown}`
    - `realtime/server_clip_quarantined`
* Modified:
  - `crates/csl-contracts/src/{api.rs,realtime.rs}`
  - `tests/integration/src/contract_cases.rs` and `tests/integration/tests/{contract_fixtures.rs,contract_props.rs}`
  - `services/api/src/`:
    - `{store.rs,dev_store.rs,maintenance.rs,admin.rs,clips.rs,uploads.rs,account.rs}`
    - `{integrity.rs,lib.rs,hub.rs,realtime.rs,config.rs,auth/mod.rs}`
  - `services/api/tests/{t28_backend.rs,r2_storage.rs}` and `services/api/README.md`
  - `API.md`, `SECURITY.md`, `DECISIONS.md` (one ADR-0011 note) and this report.

## Tests
Setup: PostgreSQL 16 (`pg_ctlcluster 16 main start`), moto on its own port 5151 with
`CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5151`. Moto was stopped afterwards.
```
cargo fmt --all --check                                   -> clean
cargo clippy --workspace --all-targets -- -D warnings     -> clean (no output)
cargo test --workspace                                    -> exit 0, 52 test binaries,
                                                             500 passed; 0 failed; 8 ignored
  t29_backend:        test result: ok. 5 passed; 0 failed; 0 ignored; ... finished in 4.64s
  r2_storage (moto):  test result: ok. 1 passed; 0 failed; 0 ignored; ... finished in 3.29s
  t28_backend:        test result: ok. 6 passed; 0 failed; 0 ignored; ... finished in 61.80s
  security_round1:    test result: ok. 16 passed; 0 failed; 0 ignored; ... finished in 3.70s
  telemetry_realtime: test result: ok. 17 passed; 0 failed; 0 ignored; ... finished in 7.29s
  csl-api lib:        test result: ok. 40 passed; 0 failed; 0 ignored; ... finished in 0.14s
  csl-contracts:      test result: ok. 27 passed; 0 failed; 0 ignored; ... finished in 0.00s
  contract_fixtures:  test result: ok. 15 passed; 0 failed; 0 ignored; ... finished in 0.02s
  csl-localdb:        test result: ok. 8 passed; 0 failed; 0 ignored; ... finished in 0.02s
CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh         -> exit 0
  test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 57.80s
  deleted account's socket got Goodbye { reason: SessionRevoked } after 0.0 s
  findings reproduced: 1 (QA-E2E-01; expected until the e2e is updated, see below)
```
New tests:
- `verifier_verifies_honest_uploads_and_quarantines_mismatches`:
  - verified and mismatch outcomes, object deleted, audit row, collection removal;
  - queue/download/re-upload refused, `clip_quarantined` received;
  - dedupe ignores the disproven hash.
- `verifier_retries_gives_up_and_respects_its_budget`: backoff, `error` after max attempts, missing object, byte budget.
- `maintenance_loop_runs_the_verifier`.
- `revoked_sessions_get_goodbye_within_one_second`: logout, refresh reuse, role change and `DELETE /v1/me`, each asserted under 1 s with the backstop set to 3600 s.
- `periodic_recheck_is_the_configurable_backstop`: a DB-only revoke closes within 2 s at a 500 ms interval.
- Unit tests for timeouts/backoff, hub revocation with a full queue, and config parsing.

`cargo check --target x86_64-pc-windows-msvc` was not re-run; no Windows code was touched.

## Outstanding issues
* Complete still returns 200 for a mismatching upload (by design). Detection is
  asynchronous: by default within about 60 s plus hashing time.
* R2 `x-amz-checksum-sha256` behaviour is unverified (the network policy blocked the
  Cloudflare docs), and so is the composite multipart checksum statement.
* Revocation push and `clip_quarantined` are process-local (F-08d); other instances rely on
  the `CSL_WS_REVALIDATE_S` backstop.
* The claim locks up to `batch` candidate rows for the duration of the claim statement even if
  the byte budget then updates fewer. It is short and uses `SKIP LOCKED`, so harmless.
* `error` clips are not re-queued automatically (SQL in the README).
* Every existing clip starts `pending`, so the first runs after deploy hash the backlog at the
  configured budget (20 GiB per minute by default). Tune `CSL_MAINT_SHA256_MAX_BYTES` with R2
  read operations and egress in mind.

## Dependencies on other agents
* **Agent 12 (QA, `tools/qa/e2e.sh` / e2e test):**
  - Set `CSL_MAINT_SHA256_INTERVAL_S=1` (and optionally `CSL_WS_REVALIDATE_S`) in the e2e API env.
  - After the mismatch upload, poll `GET /v1/admin/clips/{id}` until `sha256_verification == "mismatch"`. Then assert:
    - `quarantined_at` is set;
    - the object is gone from moto;
    - the clip is absent from the admin queue;
    - download returns 409 `reason: quarantined`;
    - upload create for it returns 409 `reason: quarantined`;
    - the honest clip becomes `verified`;
    - the player socket received `clip_quarantined`.
  - Then drop the QA-E2E-01 finding.
  - Tighten the deleted-account Goodbye wait from 75 s to about 1 s.
  - Add refresh-reuse and role-change revocation checks.
* **Agent 09 (admin, `apps/admin/src/api/contracts.ts`):**
  - Add `type Sha256Verification = 'pending' | 'verified' | 'mismatch' | 'error'` (unknown values fall back to unverified).
  - Add `sha256_verification?: Sha256Verification` and `quarantined_at?: number | null` on `AdminClipItem`.
  - Show a badge/filter.
  - Handle 409 `reason: quarantined` on download.
* **Agent 07 (desktop TS + Rust):**
  - Handle `clip_quarantined {clip_id, reason}`: mark the clip not uploaded, tell the user, and do not retry. A 409 `quarantined` on upload create means delete and re-register.
  - Handle the now-immediate `goodbye {reason: session_revoked}`.
* **Agent 06 (uploader):** treat 409 `reason: quarantined` on upload create as permanent.
* **Lead:**
  - Confirm the additive ADR-0011 change (DECISIONS.md note).
  - Add `CSL_MAINT_SHA256_*` and `CSL_WS_REVALIDATE_S` to env.example / deploy.
  - Open a new F-item: "verify R2 `x-amz-checksum-sha256` / full-object checksum support from Cloudflare docs". It needs developers.cloudflare.com allowed in the network policy.
  - Keep F-08d covering cross-instance revocation and `clip_quarantined` fan-out.

## Recommended next steps
1. QA e2e update (above).
2. TS mirror updates.
3. The R2 checksum F-item.
4. F-08d `LISTEN/NOTIFY` fan-out, which would make revocation and quarantine notifications multi-instance.
5. Optionally, an admin "re-verify" action for `error` clips.
6. A staging run of the verifier against real R2 (only moto so far).

## 2026-12-07 — T2.13a backend round-2 security fixes + code review M-1

(The lead added this section from Agent 08's hand-back, because the agent's own write to this
file was refused. It is condensed.)

### Tasks completed
* **SEC-202 / ADR-0012a.** Staff now get the player view.
  * Nobody receives `LiveTeam.alive`, over WebSocket or REST.
  * `match_update` is sent only at match/round start and end.
  * The kill feed is held until the round ends and then flushed just before `round_ended`.
  * `GET /v1/matches/live` returns `null` to anyone not playing in that live match.
* **SEC-013.** A WebSocket token in the query string is refused with 400. Tokens are accepted
  only via `Sec-WebSocket-Protocol: csl.v1, bearer.<token>` or `Authorization: Bearer`.
* **SEC-021.** WebSocket caps, each answering 429 with Retry-After:
  * `CSL_RL_WS_UPGRADE_IP_PER_MIN` (120)
  * `CSL_RL_WS_UPGRADE_USER_PER_MIN` (30)
  * `CSL_WS_MAX_PER_USER` (8)
  * `CSL_WS_MAX_PER_IP` (64)
* **SEC-204.** `DELETE /v1/me` requires a login within the last 10 minutes; otherwise it returns
  403 `reauth_required`.
* **SEC-207.** Deleting an account also deletes the user's highlights. The editor name in
  `clip.assign` audit rows is anonymised. Tournament telemetry (90-day retention) and match
  rosters/results (no retention rule yet) are kept on purpose; SECURITY.md documents this.
* **SEC-208.** The export is now `format_version` 2. Additive fields: `clip_states`, `audit`
  (capped at 10k), `matches` (capped at 5k) and `telemetry_events_count`.
* **SEC-209.** Thumbnail rules:
  * size must be 128 B–512 KiB;
  * the file must start with a JPEG SOI marker plus a JFIF/Exif header, checked at complete;
  * a thumbnail on a quarantined clip returns 409;
  * quarantining a clip deletes its thumbnail.
* **SEC-219.** Callback text fix.
* **Review M-1.** Upload create is now two-phase:
  1. reserve (`state='creating'`) under the capacity lock and commit;
  2. call R2 with no transaction or connection held;
  3. finalise, or cancel and return 502.

  Maintenance cancels reservations stuck in `creating` for more than 10 min.
  `CSL_DB_MAX_CONNECTIONS` now defaults to 20. Migration
  `20261210100001_t213a_two_phase_upload_create.sql`.
* **QA e2e.** The staff positive control is now "0 mid-round, all at round end, never `alive`"
  (the lead authorised this change).

### Tests
* fmt/clippy clean.
* `cargo test --workspace` with PG 16 and moto: **529 passed, 0 failed, 9 ignored**.
* New `services/api/tests/security_round2.rs` (12 tests).
* `m1_slow_provider_does_not_starve_auth_or_ingest` fails against the old `uploads.rs`.
* `tools/qa/e2e.sh --strict`: 1 passed, 0 findings. Staff saw 0 entries mid-round and 9 at round
  end.

### Outstanding issues
* T2.14 made the e2e test require `CSL_REQUIRE_S3`. Because CI sets that for the whole workspace
  job, the `rust-linux` job would fail. **The lead fixed this** by switching the check to
  `CSL_REQUIRE_E2E`, which only e2e.sh and the CI `e2e` job set.
* Open sockets outlive the 15-min access token until the session is revoked or expires
  (decision needed).
* Socket caps and the hub are per-process (F-08d).
* Match rosters have no retention rule (needs a CSL decision).

### Dependencies
* **Agent 07:**
  * delete-dialog wording (SEC-207);
  * `reauth_required` on delete-account;
  * thumbnails ≥ 128 B with a JFIF/Exif header;
  * back off on WebSocket 429 using Retry-After.
* **Agent 11:** update the privacy inventory and close the fixed findings.
* **Agent 01:** consider moving `MIN_THUMBNAIL_BYTES` into contracts.

## 2026-12-07 — T2.15 backend follow-ups: F-45, F-34, F-49, perf H1/H2, code-review minors

(Agent 08. Pasted by the lead from the hand-back; the harness refused the agent's own write. Commits 40e3209..4e6cd72.)

### Tasks completed
- **F-45** (40e3209): each socket sleeps until its access token's `expires_at`, then sends `Goodbye{token_expired}` and closes 1008. Test: no early send, goodbye 1.4–3 s after a 1.5 s expiry, other sessions unaffected, expired token → 401 at upgrade.
- **F-34** (7ff0b8e, 9c1803a): `EngineSink` warns when `ignored_stale`/`ignored_clock` rise; admin-only `GET /v1/admin/stats/telemetry` returns `TelemetryEngineStats` (new additive contract type), 404 without an engine; `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` (60 s..=72 h, default 600000) also overrides restored snapshots; redundant map check removed (`library_rejects_every_invalid_map_name`).
- **F-49** (f149a79): off-roster editor/admin sockets get 0 feed entries and no `alive` key mid-round; all kill ids in order before `round_ended`.
- **H1 / m-1** (77a5c04): set-based telemetry persistence — one seq-guard lock per batch (`seqguard::check_and_record_batch`, equivalent to the in-memory guard over 300 random batches), UNNEST insert with `ON CONFLICT DO NOTHING RETURNING seq`, de-duplicated `alive` flush, one fix-up UPDATE.
- **H2** (9285063, migration `20261211100002_t215_queue_trigram.sql`): pg_trgm GIN indexes on tournament name, `csl_team_names_text(team_names)` and `users.display_name`; `CREATE STATISTICS` on the team expression; queue query unprepared. Explicit `quarantined_at IS NULL` filter added with a test (Agent 10's claim that quarantined clips reached the queue was false: quarantine sets `not_uploaded`).
- **m-2** (04d63ed) complete/abort race via conditional UPDATE (409 or idempotent). **m-3** (1e49de3) verifier lease accounts for queueing. **m-4** (5ee4743, b1a02a4) maintenance `catch_unwind`, `job_panics()`, `Maintenance::shutdown/abort`; storage analytics gains `sha256_pending`, `sha256_oldest_pending_at` (additive). **m-5** (367645a) `Goodbye{server_shutdown}` + 1001 on shutdown. **m-6** (cbb3dc4) memoised round-ended lookup. **m-7** (b1c6654) 12 FK/anonymisation indexes. **m-8** (4e6cd72) `DELETE /v1/me` deletes objects inline for ≤10 s, maintenance finishes; still 204. **m-10** (4f3aae4) `create_family` in one transaction. **m-11** (70601b3) `PageQuery` from contracts, part planning via `csl_storage::plan_parts_with`, `CSL_PART_SIZE_BYTES` capped at 5 GiB, wire strings from serde names (`wire.rs`). **m-12** (68029e3) no `anyhow` in library code. **m-13** (ceb6c81) drop `tower`, reqwest 0.13 in csl-api. **m-23** (ddf6544) `ratelimit::Limit` table of 12 classes, formulas pinned. **m-25** (7ff0b8e, 554e7b6) `csl_contracts::api::ApiReason` (`#[serde(other)] Unknown`) + `ApiErrorReason`; server emits reasons only via `ApiErr::with_reason`. **n-1/n-2** (2a0bd81) `#![forbid(unsafe_code)]` in csl-api and csl-localdb; `compile_error!` on release + `dev-memory-store`.

### Declined / deferred
| Item | Decision | Reason |
|---|---|---|
| Uploader `ApiReason` → contracts enum | Not switched | `Other(String)` keeps unknown reasons verbatim; the contracts enum folds to `Unknown`. Request to Agent 06. |
| m-9 refresh grace window | Deferred | Tokens hashed at rest; a replay window weakens reuse detection. Needs ADR + Agent 07. |
| H3 auth cache | Skipped | Would break immediate revocation (F-31) without cross-instance invalidation (F-08d). |
| m-23 limits on admin and `/v1/clips` | Not added | Authenticated routes; would throttle perf harness and desktop sync. |

### Files
Created: `services/api/src/wire.rs`, migrations `20261211100001_t215_fk_indexes.sql`, `20261211100002_t215_queue_trigram.sql`, `services/api/tests/t215_backend.rs` (12 tests). Modified: most of `services/api/src/`, `services/api/tests/{seqguard,telemetry_realtime}.rs`, `services/api/{Cargo.toml,README.md}`, `Cargo.lock`, `crates/csl-contracts/src/api.rs`, `crates/csl-localdb/src/lib.rs`, `API.md`, `SECURITY.md`.

### Tests
```
cargo fmt --all --check / clippy -D warnings: clean
CSL_REQUIRE_S3=1 cargo test --workspace (PG 16 + moto): 549 passed, 0 failed, 9 ignored
tools/qa/e2e.sh --strict: 1 passed; findings reproduced: 0 (staff saw 0 mid-round, 9 at round end)
apps/desktop/src-tauri cargo check: ok
```
New tests that fail on the old code: m-2 race, m-3 lease, m-4 panic, m-5 shutdown, m-8 slow store.

### Measurements (tools/perf api_load, release, PG 16, 4 vCPU, load 5–9 — noisy)
Telemetry ingest: 1×1×500 3513/3626 → 7591/10219 ev/s (p50 114/139 → 54.5/41 ms); 4×4×500 3858/4399 → 11343/20806 ev/s; 16×16×500 4437/5288 → 14542/17984 ev/s (p50 1132/935 → 296/273 ms); 16×16×100 4299/5575 → 13405/16842 ev/s.
Admin queue (100k clips, p50 at 1/8 in flight): tournament no-match 68.3/197.6 → 1.3/3.9 ms; team no-match 231/494.6 → 1.6/3.9 ms; team match 4.1/10.5 → 4.1/13.0 ms; tournament match 3.0/7.7 → 4.1/10.8 ms; player no-match 1.0 → 1.3 ms; newest 1.5 → 1.6 ms.

### Outstanding issues
reqwest 0.12 still via csl-telemetry, tests/integration, tools/perf; `store.rs` keeps its own HTTP clients and hashing beside csl-storage, two in-memory stores remain; shutdown goodbye is per-instance (F-08d); `job_panics()` not exported.

### Dependencies on other agents
- Agent 10: record H1/H2 in BENCHMARKS.md, close P-H1/P-H2.
- Agent 05: csl-telemetry → reqwest 0.13.
- Agent 06: move streaming SHA-256 / range GET into csl-storage; uploader `ApiReason` delegates to contracts keeping `Other(String)`.
- Agent 01: optional `as_str()` on `ReviewStatus`, `Role`, `Sha256Verification`.
- Agent 04: first-class `EngineConfig` override on snapshot restore.
- Agent 09: admin UI for telemetry stats and `sha256_pending` / `sha256_oldest_pending_at`.
- Agent 07: `Goodbye{token_expired}` → refresh + reconnect without backoff; `Goodbye{server_shutdown}` → reconnect with backoff.
- Agent 13: env.example (done by lead).

### Recommended next steps
Consolidate HTTP clients/in-memory stores (Agent 06); ADR for m-9; alerts on `sha256_oldest_pending_at` age and on `ignored_stale` growth.

## 2026-12-07 — T2.17 backend: F-51, F-53, F-58

### Tasks completed
* **F-51**: `GET /v1/admin/highlights?sha256_verification=pending|verified|mismatch|error`. Values are the `Sha256Verification` serde names (parsed through `wire::from_wire`, so the contract enum stays the source of truth). Anything else, including `unknown` and wrong case, is 400 `validation_failed` with an extra body field `field: "sha256_verification"`. `mismatch` is always empty in the queue because quarantined clips are excluded. Documented in API.md.
* **F-53**: `audio_tracks` is stored in the `metadata` JSONB column, so `AudioTrackInfo.sources` already round-tripped; proven by a test across register response, `GET /v1/clips/{id}`, `GET /v1/clips`, `GET /v1/admin/clips/{id}` and the queue (absent `sources` stays absent, never `null`). New additive field `AdminClipItem.contains_private_audio` (true when `tracks_may_contain_private_audio`, derived at read time from stored metadata so it also covers older clips; omitted when false). Registration logs a warn (`clip_id`, `user_id`).
  * **Choice, no rejection:** ADR-0013 and its amendment define no server-side `private_audio` error. Voice/Mic tracks are allowed in uploads when the user opts in ("upload voice tracks"), and that opt-in is not visible to the server. The gate is client-side, checked on the remuxed file. A 409/422 would therefore break legitimate opted-in uploads and invent an API code. So: record, log, flag to staff.
* **F-58 (backend)**: no metrics stack exists, so `GET /v1/admin/storage` gained `maintenance_job_panics` (`maintenance::job_panics()`), next to the existing `sha256_pending` / `sha256_oldest_pending_at`. The F-34 `ignored_*` counters were already exported at `GET /v1/admin/stats/telemetry` (T2.15), so nothing new was needed there. Recommended alert thresholds are in `services/api/README.md` ("Monitoring and alert thresholds"): oldest pending age warn > 10 min / page > 30 min; any job panic warns, 3 or more per hour pages; any `ignored_stale` increase warns, page above 1 % of `received` over 15 min; `ignored_clock` sustained increase warns.
* csl-storage helper switch: skipped as instructed.

### Files created/modified
* `crates/csl-contracts/src/api.rs` (additive, see below)
* `tests/integration/src/contract_cases.rs`, `tests/integration/tests/contract_props.rs` (one-line `contains_private_audio: false` in struct literals, see Dependencies)
* `services/api/src/admin.rs`, `services/api/src/clips.rs`
* `services/api/tests/t217_backend.rs` (new, 4 tests)
* `API.md`, `services/api/README.md`

### Contract changes (additive only, all `#[serde(default)]`)
* `AdminClipItem.contains_private_audio: bool` (`skip_serializing_if` false, so golden fixtures are unchanged).
* `StorageAnalytics.maintenance_job_panics: u64`.
No fixtures regenerated. Lead: note these under ADR-0011 / the ADR-0013 amendment in DECISIONS.md (I do not edit it).

### Tests performed
* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets -- -D warnings`: finished, no warnings.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5182 cargo test --workspace` (own moto, stopped afterwards): 428 passed, 0 failed, 8 ignored across 43 test binaries with results. New: `t217_backend` 4 passed (filter values, bad values 400 + `field` + 403 for players, sources round trip + flag across 4 clip shapes, storage counters).
* `CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict`: `findings reproduced: 0`, `ok`, `1 passed`; it dropped `csl_qa_e2e` itself.
* Leftover databases `csl_a08_*` (8) and `csl_qa_verify` were already present with no active connections; I did not create or drop them (my runs dropped their own).

### Outstanding issues
* `maintenance_job_panics` is process-local and resets on restart; alert on increase, not absolute value. No test forces a panic through the new field (the m-4 test in `t215_backend.rs` covers `job_panics()`; the field is a direct read).

### Dependencies on other agents
* Agent 01 / lead: contract fields above; tests/integration literals (Agent 10/12 area) were edited by me because the new struct fields otherwise break compilation of the workspace. Please accept or redo.
* Agent 09 (admin UI): query param is exactly `sha256_verification`; may show a badge from `contains_private_audio` (absent = false); `maintenance_job_panics` on storage stats (F-57).
* Agent 13 (ops): wire the thresholds in services/api/README.md into alerting.

### Recommended next steps
Mark F-51 and F-53 done and F-58 backend part done; Agent 06 csl-storage helper switch (F-55); admin UI for the new flag.

## 2026-12-07 — T2.21 (F-60): engine restore config, telemetry state stats, csl-storage helpers

Commits: e7e8a9a (code, API.md) plus a follow-up commit for the test fix and this report.

### Tasks completed
1. **`EngineSink::restore`** uses `HighlightEngine::restore_with_config(snapshot, self.cfg.clone())` (Agent 04's option B: the deployment's whole config wins). `override_max_event_age` is deleted; module docs updated. `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` still takes effect because `highlight_engine_config()` already carries it. New test `old_snapshot_restores_under_the_deployment_config` (t215_backend.rs) restores the pinned pre-change snapshot (copied to `services/api/tests/fixtures/snapshot_v1_2026-12-07.json`) under a 60 s age and asserts the stale drop; the existing `restored_engine_uses_the_configured_max_event_age` still passes.
2. **`GET /v1/admin/stats/telemetry`** now returns `expired_matches` (sum of `EngineStats::expired_matches`) and `state` (summed `state_counts()`). Documented in API.md.
3. **store.rs** uses `csl_storage::{streaming_sha256, ranged_get}` and re-exports `csl_storage::ObjectDigest`; the two LazyLock HTTP clients and the duplicated hashing/range code are gone. 404/403/416 handling and size limits are unchanged (the `hash_object` 403-then-HEAD disambiguation stays in store.rs). Verifier tests and the moto r2_storage test pass.
4. **Tidy-up:** `/health/ready` 503 now carries `Retry-After: 5` (API.md updated). Other T2.15 outstanding items need decisions or other agents, skipped.

### Contract changes (csl-contracts, additive, ADR-0011)
* `TelemetryEngineStats` gains `expired_matches: Option<u64>` and `state: Option<EngineStateSummary>`, both `#[serde(default, skip_serializing_if = "Option::is_none")]`, so the existing golden JSON is unchanged.
* New `EngineStateSummary` (all `u64`, `#[serde(default)]`): `servers, matches, ended_matches, scrims, players, pending, buffered, dedupe_ids, bound_match_ids, floors`.
* Golden test literal updated (`expired_matches: None, state: None`).

### Files
Modified: `crates/csl-contracts/src/api.rs`, `services/api/src/{highlights,store,app}.rs`, `services/api/tests/t215_backend.rs`, `API.md`. Created: `services/api/tests/fixtures/snapshot_v1_2026-12-07.json`.

### Tests
* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets -- -D warnings`: Finished, no warnings.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5183 cargo test --workspace --no-fail-fast`: every `test result` line is `ok`, 0 failed (largest suite 62 passed / 1 ignored; csl-api t215_backend 13 passed). The first run failed once on my own new test (an over-strict `servers == 1` assertion, since the fixture's server is also restored); fixed to `>= 1`.
* `CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict`: `findings reproduced: 0`, `ok`, `1 passed`.
* `(cd apps/desktop/src-tauri && cargo check --tests)`: Finished, no errors.
* Admin (contracts changed): `pnpm fixtures:sync` synced 206 fixtures (no diff), `pnpm typecheck` clean, `pnpm test` passed; `node_modules` removed.
* moto on 5183 stopped; leftover `csl_a08_*` test databases dropped. `target/` deleted at the end.

### Outstanding issues
* `state`/`expired_matches` are process-local and aggregated only (no per-server breakdown); add per-server if ops wants it.
* reqwest 0.12 via csl-telemetry, shutdown goodbye per-instance (F-08d), `job_panics()` not exported: unchanged.

### Dependencies on other agents
* Agent 09 (admin UI): optional display of `expired_matches` and `state` on the telemetry stats page; both can be absent (older servers). No admin source was edited.
* Agent 04: none; option B adopted, so tuning changes to the engine config now apply to restored engines after a restart.

### Recommended next steps
Mark F-60 done. Alert on a growing `state.dedupe_ids`/`state.players` with no traffic, and on `expired_matches` growth.

## 2026-12-07 — T2.30 (SEC-305, SEC-307, SEC-308, F-64 doc)

### Tasks completed

* **SEC-308 (done).** `Hub` has a `closing` flag set by `shutdown_all()` under the connection lock
  (`services/api/src/hub.rs`). `GET /v1/realtime` answers `503 unavailable` with `Retry-After: 5`
  once closing (`realtime.rs`, new `ApiErr::unavailable`), checked first, before the rate limit and
  token lookup. Belt and braces: `subscribe_*` after shutdown returns an already-revoked
  subscription (`Goodbye{server_shutdown}`) and is not registered, so an upgrade that passed the
  check just before the flag cannot linger. Tests: `upgrades_after_shutdown_began_are_refused_with_503_retry_after`,
  `subscribing_after_shutdown_returns_an_already_revoked_subscription` (`tests/t215_backend.rs`).
* **SEC-307 (done, option "delay").** Per ADR-0012/0012a staff follow the player view, so a live
  per-server view is out of line. `GET /v1/admin/stats/telemetry` now serves the newest snapshot
  that is at least 60 s old (`EngineSink::delayed_stats`, `DEFAULT_STATS_DELAY`). A snapshot is
  recorded on a request, at most every delay/4, so the data is 60-75 s old for a steady poller and
  never younger than 60 s however rarely or often one polls (polling more often does not shrink
  the delay). Before any snapshot is old enough the answer is empty (zero totals, no servers).
  Per-server structure and `pending` are kept: with the delay they no longer reveal "an event
  just happened" and the alert poller (`infra/deploy/poll-admin-alerts.sh`, which uses deltas over
  15 min windows) is unaffected apart from a ~1 min lag. I chose delay over totals-only because
  `servers[]` is what the runbook uses to find the offending game server. No contract change.
  `EngineSink::live_stats()` remains for tests. Test:
  `admin_telemetry_counters_are_delayed_so_they_do_not_show_live_round_activity` (2 s delay,
  time-based assertions). **Residual:** a compromised admin can still see round-level activity
  with a 60 s lag, which is after the round for most events; ADR-0012a should add one line saying
  admin telemetry stats are delayed (lead; I did not edit DECISIONS.md).
* **SEC-305 (partial: parser + tests; verifier wiring left as a follow-up, stated plainly).**
  `services/api/src/mp4_tracks.rs`: `Mp4Scanner` (incremental, byte-by-byte safe, stops as soon
  as `moov` ends, buffers only `moov`, skips other boxes by length, 64-bit and size-0 boxes
  handled, scan limit 16 MiB `DEFAULT_SCAN_LIMIT`, else `Unknown(BeyondLimit)`; track cap 64;
  truncated/malformed input never panics), `classify_audio_name` (the csl-capture vocabulary,
  fail closed: bare `Mix`, `Voice`, `Microphone`, `Game (system loopback)`, any list naming
  Voice/Microphone, and any unrecognised name count as private), `file_verdict` and `reconcile`
  (`contains_private_audio = declared || found`; unknown keeps the declared value;
  `declared_understates` is the "log a warning" signal). The name rules are a small copy of
  `crates/csl-capture/src/mux/handler.rs` (csl-capture is not a dependency); a test pins the full
  documented vocabulary. 8 unit tests.
  **Why not wired:** (1) `Store::hash_object` returns only `ObjectDigest`, and `streaming_sha256`
  lives in `csl-storage` (not my path), so tapping the stream needs either a `csl-storage` hook
  (e.g. an `on_chunk` callback or `streaming_sha256_with(url, max, &mut impl FnMut(&[u8]))`) or a
  second `Store` method in services/api that reimplements the GET loop with `StreamHasher`
  (public); (2) persisting the result needs a forward-only migration (`clips.file_private_audio
  boolean NULL`, `file_audio_layout text NULL`, e.g. `unknown:beyond_limit`) plus changing the
  admin read path (`admin.rs` `item_from_row`) and the dev-store double. That is ~half a task, so
  I stopped at the tested building blocks.
* **F-64 doc.** `services/api/README.md`: no service account exists, tokens last 15 min, points to
  `docs/release/ops-alerting.md`; also documents SEC-307 and SEC-308.

### Proposal (NOT implemented): read-only monitoring credential

Goal: a poller that does not hold a staff refresh token (rotation forces a single poller and a
secret store write per poll) and cannot do anything except read two health endpoints.

* **Principal:** new role `monitor` (not part of the editor/admin ladder; never granted by Steam
  sign-in). Scope list, not a user: table `monitoring_credentials(id, name, secret_hash, created_by,
  created_at, last_used_at, revoked_at, expires_at)`; secret = 32 random bytes shown once,
  stored as SHA-256 (as device codes / server secrets are), created and revoked by an admin via
  `POST/DELETE /v1/admin/monitoring-credentials` (step-up required, audited).
* **Use:** `Authorization: Bearer csl_mon_<id>.<secret>` accepted by a dedicated extractor
  `RequireMonitor` on exactly: `GET /v1/admin/storage`, `GET /v1/admin/stats/telemetry`,
  `GET /health/ready`. Every other route rejects it (the existing `AuthUser` extractor does not
  recognise the prefix), so it cannot read clips, users or audit logs or write anything. It
  never reaches realtime.
* **Lifetime:** long-lived but bounded (default 90 days, `expires_at` mandatory), rotation by
  creating a new one and revoking the old (overlap allowed, unlike refresh tokens). Per-credential
  rate limit (e.g. 30 req/min) and an `audit_log` row on create/revoke/first use per day.
* **Data exposure:** the two endpoints are the delayed/aggregate views (SEC-307) and contain
  no personal data; `storage` must be checked to confirm it contains no per-user figures.
* **Leak handling:** revocation takes effect immediately (lookup per request, hash compare in
  constant time); `last_used_at` and last IP shown in the admin UI to spot misuse.
* **Alternative considered:** a static `CSL_MONITOR_TOKEN` env secret. Simpler (no migration) but
  not revocable without redeploy, not audited, one shared value. Acceptable as a stop-gap only.
* **Work:** migration, extractor + 3 route guards, admin endpoints, contracts DTOs (additive),
  runbook update (`ops-alerting.md` Credential section), tests that every other route returns 403.

### Files

Modified: `services/api/src/{hub,realtime,error,highlights,lib}.rs`, `services/api/tests/t215_backend.rs`,
`services/api/README.md`. Created: `services/api/src/mp4_tracks.rs`. Commits: `api:` x4.
No contracts, migration or app changes.

### Tests

* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets -- -D warnings`: clean (it caught a mis-split `impl`
  that had silently moved `tick`/`flush` out of the trait impl; fixed before commit).
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5184 cargo test --workspace`:
  647 passed, 0 failed, 13 ignored.
* `CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict`: 1 passed, 0 failed, exit 0.

### Outstanding / dependencies on other agents

* Agent 13 / lead: `docs/release/ops-alerting.md` should mention the ~60-75 s lag of
  `stats/telemetry` and the new "Credential" design once an ADR exists; ADR-0012a note for SEC-307.
* Agent 06 (csl-storage), optional: a chunk callback on `streaming_sha256` makes the SEC-305
  wiring a ~30 line change in the verifier.
* Agent 09 (admin): after the SEC-305 wiring, show "declared vs found" (needs additive contract
  fields on `AdminClipItem`, lead approval).

### Recommended next steps

1. SEC-305 wiring as described above (hook, migration, verifier, admin item, one e2e test with a
   real muxed file from csl-capture).
2. ADR for the monitoring credential, then implement.
3. Consider moving the handler-name vocabulary into csl-contracts (additive) so csl-capture and
   the server share one parser instead of a pinned copy.

## 2026-12-07 — T2.35 SEC-305 wiring (server file audio check)

Base `cfccdec`. Commits: `01b3d28`, `484a064`, `edf83fe` (all `api: ...`).

### Tasks completed
1. `mp4_tracks.rs` now classifies with `csl_contracts::audio_names` (pinned copy, `NamePrivacy`,
   `FileAudioVerdict`, `Reconciled` deleted). The scanner is unchanged. New
   `file_audio_check(&Layout, declared_private) -> FileAudioCheck` maps `UnknownReason` to
   `FileAudioCheckOutcome` and uses `FileAudioCheck::from_audio_track_names` / `unreadable`.
   Tests updated: `Voice (Game)`, `Game (none)`, `mix (game)`, `Mix ` are now Unrecognised
   (counted, still private).
2. `Store::hash_object_with(key, max_bytes, on_chunk)` (defaulted via
   `csl_storage::streaming_sha256_with`, 403 -> HEAD disambiguation kept). `hash_object` calls it
   with a no-op. `MemStore` (`dev_store.rs`, the dev/test double) overrides `hash_object_with`:
   it feeds the recorded head and then zeros up to `min(size, max_bytes)` (never the sentinel
   byte), also when a digest override is set.
3. Verifier: `hash()` builds a fresh `Mp4Scanner` (16 MiB limit) per attempt, taps the stream,
   and on a hash match produces the `FileAudioCheck` (declared flag from the claimed row's
   `metadata`; unparsable metadata fails closed to "declared private"). `finish()` persists it with
   the verdict, guarded by `sha256_verified = 'pending'`. Never rejects or quarantines. A
   `tracing::warn!` (clip id only) is logged when `declared_understates`. Mismatch, missing and
   error paths record no check (the object is deleted or unreadable).
4. Migration `20261212100001_t235_file_audio_check.sql` (forward-only, additive) on `clips`:
   `file_audio_outcome text NULL`, `file_private_audio boolean NULL`,
   `file_audio_declared_understates boolean NOT NULL DEFAULT false`,
   `file_audio_unrecognised integer NOT NULL DEFAULT 0`, `file_audio_checked_at bigint NULL`
   (Unix ms, like the other `*_at` columns in this schema, not `timestamptz`). Outcome strings are
   the contract's snake_case names; any other string reads back as `Unknown`.
5. Admin read path: `item_from_row` fills `file_audio_check` (None when `file_audio_outcome` is
   NULL) and `contains_private_audio = FileAudioCheck::effective_contains_private_audio(declared,
   check)`. Staff-only: the columns are selected only through the admin `ITEM_COLS`; user-facing
   serializers use `clip_from_row`/`CLIP_COLS`, which do not read them (the test asserts
   `/v1/clips` and `/v1/clips/{id}` contain no `file_audio`, and the admin item returns 403 to a
   player).
6. Tests (`services/api/tests/t235_file_audio.rs`, 7 tests, PostgreSQL + MemStore):
   tap sees every byte once, in order, not the sentinel; clean real MP4 -> `checked`, not
   understated, not shown to users; real MP4 with a `Voice` track declared clean -> flagged
   (`declared_understates`, effective flag true), still `verified` and in the queue; declared
   private + found private is not an understatement; moov beyond the scan limit
   (`beyond_scan_limit`, declared value kept); truncated / malformed / no-moov recorded as such and
   never rejected; unknown stored outcome reads back `Unknown`; migration re-applied on a database
   rolled back to the previous version (existing verified row reads as "never checked").

### Fixtures: real muxer output, not csl-capture as a dev-dependency
`csl-capture`'s test helpers are `cfg(test)` and need ffmpeg, so it is not added to
`services/api` dev-dependencies. Instead the two MP4s in `services/api/tests/fixtures/`
(`t235_clean.mp4` 12 KB: `Video`, `Mix (Game)`, `Game`; `t235_voice.mp4` 17 KB: `Video`,
`Mix (Game + Voice)`, `Game`, `Voice`) were written once by `csl_capture::mux::write_mp4` (real
libx264 + AAC, 64x64, 6 frames, 0.3 s) via a temporary, uncommitted test in csl-capture. The
truncated, malformed, no-moov and beyond-limit cases are cut or built from those bytes.

### Tests performed
* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets -- -D warnings`: clean.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5131 cargo test --workspace`:
  671 passed, 0 failed, 11 ignored (summed over all `test result` lines).
* `CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict`: `findings reproduced: 0`,
  1 passed, 0 failed.

### Outstanding / dependencies on other agents
* Agent 09 (admin): `AdminClipItem.file_audio_check` is now populated; the dashboard can show
  "declared vs found" (`declared_understates`, `unrecognised_tracks`, `outcome`).
* Clips verified before this migration have no check (field absent); an operator can re-queue
  them with `UPDATE clips SET sha256_verified = 'pending', sha256_attempts = 0 ...` to get one.
* The 16 MiB scan limit means non-faststart uploads are `beyond_scan_limit`; the muxer always
  writes faststart. API.md's "Server file audio check" section (lead) can state the column set.

### Recommended next steps
1. Lead: note the migration and fixtures in TESTING.md/CHANGELOG.md.
2. Optional: a tiny admin filter `file_audio_understates=true` on the queue if staff want it.

## 2026-12-07 — T2.39 (F-66 non-faststart scan, F-67 recheck of pre-T2.35 clips)

Commits (`api: ...`): `77dd3c1` (F-66), `9f2a27e` (F-67).

### F-66: non-faststart MP4s are read
`services/api/src/mp4_tracks.rs`: `Mp4Scanner::new(skip_limit, moov_cap)` and
`scan(bytes, skip_limit, moov_cap)`. `DEFAULT_SCAN_LIMIT` is replaced by `MAX_MOOV_BYTES`
(16 MiB). The verifier passes `skip_limit = object size` (the tap never sees more) and
`MAX_MOOV_BYTES`.
* Boxes are skipped by length up to the skip limit: `ftyp, big mdat, moov` is now `checked`.
  Memory stays bounded: only a `moov` payload (at most 16 MiB) is buffered; byte-by-byte feeding
  and "never panics" are covered by the existing tests.
* Outcomes, now: `moov` payload > 16 MiB, or a size-0 `moov` (unknown length) -> `BeyondLimit`
  (`beyond_scan_limit`); a size-0 box that is not `moov` (swallows the rest of the file, so no
  `moov` can follow) -> `NoMoov` (was `BeyondLimit`); a box that claims to end past the object
  -> `Truncated` (was `BeyondLimit`); object ends without a top-level `moov` (including a big
  `mdat` with nothing after it) -> `NoMoov`.
* The scanner reads handler names only, never `stco`/`co64`; the integration test reorders the
  committed fixtures to `ftyp, mdat, moov` and leaves the (now stale) offsets alone, documented
  in the test and module docs.
* Tests: unit (40 MiB mdat skipped in odd chunks then byte-by-byte moov; oversize moov refused
  at its header, exact-cap accepted; size-0 moov/mdat; cap and skip limit independent) and
  `services/api/tests/t235_file_audio.rs` (`non_faststart_file_is_checked` for the clean and the
  voice fixture, `big_mdat_without_moov_is_no_moov_...`, `oversized_moov_is_beyond_the_scan_limit`).

#### Wording for other agents' files (not edited by me)
* Contract doc comment on `FileAudioCheckOutcome::BeyondScanLimit` (`crates/csl-contracts/src/api.rs`,
  currently "`moov` does not end within the server's scan limit (not a faststart file): not
  read."). Proposed: "`moov` is larger than the server's 16 MiB buffer cap (or has unknown
  length): not read. Non-faststart files whose `moov` comes after the media data are read."
  Also `NoMoov`: "the file has no top-level `moov` box (including a box that runs to the end of
  the file)"; `Truncated`: "the file ends inside a box, or a box claims more bytes than the
  file has".
* API.md "Server file audio check": replace "(non-faststart uploads are `beyond_scan_limit`)"
  style text with: "The server reads `moov` wherever it is in the file (boxes before it are
  skipped by length while the SHA-256 stream passes); `beyond_scan_limit` now means only a
  `moov` larger than 16 MiB (or of unknown length). `no_moov` = no top-level `moov`;
  `truncated` = the file ends inside a box." Also the sentence in the same section about the
  "first 16 MiB" if present.

### F-67: recheck of clips verified before the file audio check
Design: a separate flag, never a reset of sha256 state. Migration
`20261213100001_t239_file_audio_recheck.sql` (forward-only, additive) adds to `clips`:
`file_audio_recheck_requested bool NOT NULL DEFAULT false`, `file_audio_recheck_attempts int`,
`file_audio_recheck_next_at bigint` (lease/backoff), `file_audio_recheck_failed_at bigint NULL`,
and a partial index on the flagged rows.
* Operator command (a binary subcommand: there are no other admin maintenance endpoints and an
  endpoint would need new contract types): `csl-api recheck-file-audio [LIMIT]` (LIMIT 1..=10000,
  default 500; needs only `CSL_DATABASE_URL`; refuses if migrations are pending). Implemented as
  `verifier::request_file_audio_recheck(&PgPool, limit)`: marks at most LIMIT clips with
  `upload_status = 'uploaded' AND sha256_verified = 'verified' AND quarantined_at IS NULL AND
  file_audio_checked_at IS NULL`, skipping clips already marked (idempotent, `FOR UPDATE SKIP
  LOCKED`), clips whose earlier recheck gave up last. It writes one `audit_log` row per call that
  marked something (`clips.file_audio_recheck_requested`, no actor, `{marked, limit}`; it is a
  database-level operator action, so there is no admin session to attribute it to). Prints
  `marked N clip(s); A marked clip(s) awaiting the verifier; R eligible clip(s) not yet marked`.
* The verifier loop (`maintenance::spawn_verifier`) runs `verifier::recheck_once` after each
  `run_once`: claims marked clips with the same batch / bytes / concurrency / lease / backoff
  (`CSL_MAINT_SHA256_*`) on its own columns (never competes with the `pending` queue), streams the
  object through the same hash + scanner, and on a hash equal to the recorded `sha256` writes the
  `file_audio_*` columns and clears the flag. `sha256_verified`, `sha256_checked_at`,
  `upload_status`, review state are never written, so the clip stays `verified`, uploaded and in
  the editor queue throughout (tested: admin item, `/v1/admin/highlights`, user view).
* A clip quarantined meanwhile is not claimed / not updated (guards). Failures (object missing,
  bytes no longer hash to the recorded value, storage errors after `CSL_MAINT_SHA256_MAX_ATTEMPTS`)
  clear the flag, set `file_audio_recheck_failed_at`, write an `audit_log` row
  `clip.file_audio_recheck_failed` with the reason, and leave verification state as it was
  (operator follow-up; a changed object is NOT quarantined here).
* Tests (PostgreSQL + MemStore): `services/api/tests/t239_recheck.rs` (bounded batches 2+1+0,
  idempotence, pending/quarantined never marked, state unchanged while marked and after,
  `sha256_checked_at` untouched, flags cleared, give-up on missing/changed object with audit rows,
  column defaults) and `services/api/tests/cli.rs::recheck_file_audio_subcommand_...`.

### Runbook text for Agent 13
**Give pre-SEC-305 clips a file audio check (F-67).** Needed once, after deploying the build with
migration `20261213100001`, for clips verified before `20261212100001` (staff see no
`file_audio_check` on them). Safe at any time: marked clips stay `verified`, uploaded and in the
editor queue; users see no change; the check is staff-only.
1. `csl-api migrate` (or `CSL_AUTO_MIGRATE`), and make sure at least one API instance runs with the
   sha256 verifier enabled (`CSL_MAINT_SHA256_INTERVAL_S` not 0).
2. Run `csl-api recheck-file-audio 500` with the production `CSL_DATABASE_URL` (any host that can
   reach the database; start smaller, e.g. 50, the first time). Output: `marked N clip(s); A marked
   clip(s) awaiting the verifier; R eligible clip(s) not yet marked`.
3. The running verifier re-streams the marked objects (each is one full read from R2, subject to
   the same per-run byte budget, `CSL_MAINT_SHA256_MAX_BYTES`, so large backlogs take several
   minutes per batch). Watch `A` fall to 0 by running the command again (it marks the next batch
   if any), and the log lines `file audio recheck run` (`checked`, `retried`, `failed`).
4. Repeat until it prints `0 eligible clip(s) not yet marked` and `0 ... awaiting`. Re-running is
   harmless (idempotent).
5. Check failures: `SELECT at, target_id, details FROM audit_log WHERE action =
   'clip.file_audio_recheck_failed' ORDER BY at DESC;` (object missing, or bytes no longer match
   the recorded sha256 -> investigate; such clips are not changed and are retried last by the next
   run of the command).
Audit: `SELECT * FROM audit_log WHERE action = 'clips.file_audio_recheck_requested'`.

### Tests performed
* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets -- -D warnings`: clean.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5139 cargo test --workspace`
  (moto, PostgreSQL 16): 679 passed, 0 failed, 11 ignored (summed over all `test result` lines).
* `CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict`: `findings reproduced: 0`,
  1 passed, 0 failed.

### Outstanding / dependencies on other agents
* Agent 01/lead: contract doc comments and API.md wording above (not my paths).
* Agent 13: runbook above. Agent 09: nothing new (`AdminClipItem.file_audio_check` fills in as
  rechecks complete).
* Optional later: surface recheck backlog in `GET /v1/admin/storage` (needs a contract field).
* Note: the shared scratchpad dir held other agents' `edit*.py` helper scripts; I overwrote
  `edit1.py`..`edit3.py` there with my own temp scripts before noticing (scratch only).

### Recommended next steps
1. Lead: record migration `20261213100001` and the new subcommand in CHANGELOG/TESTING.
2. After the operator pass in production, the recheck columns can stay (cheap) or be dropped by a
   later forward migration.

## 2026-12-07 T2.42: review fixes R-01, R-03, R-04, R-05, R-10, R-11, R-12, R-14, R-15

Source: `docs/reviews/review-2026-12-07-t232-t239.md`. Commits: `651bc76` (R-01), `01cdb64` (the rest).

### Status per finding

| ID | Status | What changed |
|---|---|---|
| R-01 | Fixed | `mp4_tracks.rs`: every track whose handler type is not `vide` is classified by name. `Malformed` for zero tracks, no `vide` track, a `trak` without `hdlr`, more than one `hdlr` per `mdia`, more than one `mdia` per `trak` (reviewer's suggestion, same rule), and a second top-level `moov`. The scanner keeps walking top-level boxes by length after the first `moov` (no extra I/O, 16 bytes of state), so the scan is now complete only at the end of the object (`is_done()` is true only then). A truncated or size-0 box after a good `moov` keeps the `moov` result. Tests: reviewer repros built from the committed fixtures (`soun` patched to `meta`/`text`, `cmov`-only `moov`, audio-only, no `hdlr`, doubled `hdlr`, doubled `mdia`, `moov moov mdat`, `moov mdat moov`, empty and size-0 second `moov`), byte-by-byte equals whole-buffer, plus an end-to-end test in `t235_file_audio.rs`. |
| R-03 | Fixed | A recheck whose bytes no longer match the verified sha256 now goes through the same quarantine transaction as the main verifier (`quarantine_from(.., "verified")`: `sha256_verified = 'mismatch'`, `quarantined_at`, `not_uploaded`, collections compacted, objects queued and deleted, `clip.quarantine` audit with `detected_by: file_audio_recheck`, `ClipQuarantined` to the owner), plus the existing `clip.file_audio_recheck_failed` audit and `file_audio_recheck_failed_at`. If the clip was quarantined or deleted meanwhile, it falls back to the old give-up path. ADR note needed from the lead/Agent 01 (see below). |
| R-04 | Fixed | Clips with `file_audio_recheck_failed_at` set are not marked unless `--include-failed`; they are reported as `gave_up` and are not part of `remaining`. `--include-failed` is a single explicit retry pass (a clip that fails again is marked again by the next `--include-failed` run, so do not loop on it). |
| R-05 | Fixed | Eligibility is: never checked, or (stored outcome is not `checked` and `file_audio_rechecked_at IS NULL`). New migration `20261214100001_t242_recheck_followup.sql` adds `file_audio_rechecked_at` (nullable, no rewrite). `finish_recheck` sets it and clears `failed_at`. A recheck that stays unreadable (e.g. `malformed`) is final, which keeps the loop finite. The `finish` of the main verifier does not set it. Limitation: a clip already rechecked once with an unreadable result is not re-read after a later scanner improvement without SQL (`UPDATE clips SET file_audio_rechecked_at = NULL WHERE ...`). |
| R-10 | Fixed | The `clips.file_audio_recheck_requested` audit row now has `operator` (`user@host` from the CLI), `limit`, `include_failed`, `first_clip_id`, `last_clip_id`, `uploaded_at_min`, `uploaded_at_max`. `target_id` stays NULL (a batch action). `request_file_audio_recheck` now takes `RecheckOptions { limit, include_failed, operator }`. |
| R-11 | Fixed | New audit action `clip.file_audio_understated` (target_type `clip`, target_id = clip, no actor, details `source` = `verifier`/`recheck`, `outcome`, `unrecognised_tracks`), written only when the check was actually stored (verifier and recheck), next to the existing warn. Not done: ops-poller counter and queue server-side filter (not in the lead's decision; a contracts/admin change). |
| R-12 | Documented | The T2.39 index migration is already applied, so it is left untouched (checksum). The new migration's comment says why the index stays and that sqlx supports `-- no-transaction` for `CREATE INDEX CONCURRENTLY` in a one-statement migration file for any future index on `clips`. |
| R-14 | Fixed | `verifier.rs` module doc lines rewrapped. |
| R-15 | Fixed | `declared_private(clip, metadata)` logs a warn when stored metadata does not parse. |

### CLI

`csl-api recheck-file-audio [LIMIT] [--include-failed]` (flag before or after LIMIT). Output:

```
marked N clip(s); A marked clip(s) awaiting the verifier; R eligible clip(s) not yet marked
G clip(s) skipped because an earlier recheck gave up on them (see audit_log `clip.file_audio_recheck_failed`); `--include-failed` retries them once     (only when G > 0)
done: no clip is left to mark or waiting for the verifier                    (when R = 0 and A = 0)
all eligible clips are marked: run again once the awaiting count reaches 0   (when R = 0 and A > 0)
```

### Updated runbook text for `docs/release/ops-alerting.md` (lead to apply; steps 2 to 5)

2. Run `csl-api recheck-file-audio 500` with the production `CSL_DATABASE_URL` from any host that can reach the database (start smaller, e.g. 50, the first time). It prints `marked N clip(s); A marked clip(s) awaiting the verifier; R eligible clip(s) not yet marked`. Clips verified before the file audio check existed, and clips whose stored check was unreadable (for example `beyond_scan_limit` from an older build), are eligible. The operator is recorded in the audit log.
3. (unchanged) The running verifier re-reads each marked object once from R2 ... Watch the log lines `file audio recheck run` (`checked`, `retried`, `failed`).
4. Run the command again (it marks the next batch) until it prints `done: no clip is left to mark or waiting for the verifier` (that is `0 eligible clip(s) not yet marked` and `0 ... awaiting`). Re-running is harmless (idempotent). A recheck that still cannot read a file's layout is final, and a clip a recheck gave up on is skipped (and counted in the extra `skipped` line), so this always ends.
5. Check failures: `SELECT at, target_id, details FROM audit_log WHERE action = 'clip.file_audio_recheck_failed' ORDER BY at DESC;`. A missing object or a storage failure leaves the clip verified and uploaded; investigate. If the stored bytes no longer match the recorded sha256, the clip is quarantined like any sha256 mismatch (`clip.quarantine` audit row with `detected_by = file_audio_recheck`): this is an integrity incident, investigate how the object changed. To retry the skipped clips once after fixing the cause, run `csl-api recheck-file-audio 500 --include-failed` (a single pass; do not repeat it until `0`, a clip that fails again is retried again). Requests are audited as `clips.file_audio_recheck_requested` (operator, range of clips). Clips whose declaration understated the file leave `clip.file_audio_understated` rows (target = clip).

### Tests

```
cargo fmt --all --check                                  ok
cargo clippy --workspace --all-targets -- -D warnings    Finished, no warnings
CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5137 cargo test --workspace
                                                         695 passed; 0 failed; 12 ignored (summed over all "test result" lines)
CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict   findings reproduced: 0; ok (1 passed)
mp4_tracks unit tests 20 (14 before); t235_file_audio 10; t239_recheck 5 (was 3); cli 5
```

### Outstanding / dependencies on other agents

* Lead / Agent 01: ADR-0013 amendment 3 note that a file audio recheck can quarantine (R-03), and the threat-model limits sentence (R-02). Apply the runbook text above to `docs/release/ops-alerting.md`; its alert poller could count `clip.file_audio_recheck_failed` and `clip.quarantine` rows with `detected_by = file_audio_recheck` (page-level), and `clip.file_audio_understated` (info).
* Agent 09 (admin): a quarantined clip from a recheck shows as `mismatch`/quarantined with no file audio check; nothing else changes in the contract.

## 2026-12-07 T2.46: ADR-0016 read-only monitoring credential (F-64), phase 1 (API only)

Commits (worktree `/home/user/rustplusplus/.claude/worktrees/agent-a478e344a56fdb9c0`):
`58f4a20` migration, `Limit::MonitorCredential`, `CSL_RL_MONITOR_PER_MIN`, README row;
`59c07c5` extractor, routes, handlers, prune, route table; `61a592c` tests.
`crates/csl-localdb` is unchanged (nothing in this task touches it).

### Tasks completed (ADR-0016 Agent 08 checklist)

1. Migration `services/api/migrations/20261215100001_adr0016_monitoring_credentials.sql`, exactly the
   checklist SQL (forward-only).
2. `auth::authenticate_token` refuses any `csl_mon_` bearer with `403 forbidden` before the query,
   logging `warn!` with the credential id when the token parses (never the token). `AuthUser`,
   `RequireEditor`, `RequireAdmin` and the realtime upgrade (`Authorization` and
   `Sec-WebSocket-Protocol`) all go through it, so a new route is closed by default.
3. `auth::monitor::RequireMonitor` (`Credential { id, expires_at } | Admin(AuthUser)`): strict
   `MonitoringToken::parse`, one indexed lookup by id, constant-time compare (`subtle::ct_eq`) of
   `hash_token(secret)` against the stored hash (a zero hash is compared when the id is unknown so
   both paths do the same work), then revoked/expired. Every failure is one `401 unauthorized` body
   and counts against `Limit::AuthIp` (over budget: 429). An accepted credential counts against
   `Limit::MonitorCredential` (`mon:<id>`, `CSL_RL_MONITOR_PER_MIN`, default 30, 429 + `Retry-After`).
   `last_used_at/ip` is written at most once a minute by one `WITH old AS (... FOR UPDATE) UPDATE`,
   which also yields the previous value, so the `.use` audit row (first request of a UTC day) is
   decided atomically. Responses to a credential carry `X-CSL-Credential-Expires-At`. Any other
   bearer is resolved as a user and must be admin (else 403). Admin tokens are not subject to the
   per-credential limit.
4. Routes `GET /v1/monitor/storage` (`MonitoringStorageHealth`; aggregate SQL only: the totals and
   uploads queries were factored out of `admin::storage` into `admin::storage_counters`, so the
   monitor route never runs the `top_users` or `by_day` queries) and `GET /v1/monitor/telemetry`
   (`state.sink.stats()`, 404 without an engine). No other handler takes `RequireMonitor`.
5. Admin: `GET /v1/admin/monitoring-credentials` (newest first, `status` from
   `MonitoringCredentialStatus::at`, `created_by_name` by join, LIMIT 500), `POST` (admin +
   `require_recent_login`, `validate()` -> 400 `validation_failed` with `field` `name` or
   `expires_in_days`, 5 active -> 409 `conflict` under `pg_advisory_xact_lock`, secret from
   `crypto::random_token()`, token from `MonitoringToken::format`, 201 with `Cache-Control: no-store`),
   `DELETE /{id}` (admin, no step-up, 204 idempotent, 404 unknown, immediate).
6. Audit (`target_type = monitoring_credential`): `.create` (actor admin, details name/expires_at),
   `.revoke` (only on the first revoke), `.use`, `.rejected` (details `reason`: `bad_secret`,
   `revoked` or `expired`; ip). No row contains the token, the secret or the hash. Maintenance
   `prune` deletes rows whose `revoked_at` or `expires_at` is older than 90 days.
7. `CSL_RL_MONITOR_PER_MIN` (default 30, must be > 0) in `config.rs`, row in `services/api/README.md`.
8. Tests: `services/api/tests/t246_monitoring.rs` (15 tests), see below.
   `app::ROUTES` / `RouteAccess` / `RouteSpec` are exported from `app.rs`.

### Notes and small deviations (no security design change)

* **Rejected-audit throttle** (at most once per credential per hour) is enforced in the database
  (`INSERT ... WHERE NOT EXISTS` over `audit_log`, under a per-credential advisory lock), not in
  memory, so it also holds across API instances. Unknown ids and malformed tokens write no row.
* **`warn!` path.** `authenticate_token` has no request path, so the log line carries the id and the
  `http` tracing span (`method`, `path`) of the request it is emitted in.
* **Route sweep and public routes.** The sweep sends the token (valid, never-issued and malformed:
  all three are 403, which also proves the refusal happens before any lookup) to every
  `(method, path)` of `app::ROUTES` and every other method on each path. Bearer routes and HEAD on
  GET bearer routes: exactly 403 `forbidden`. The two monitor routes: 200 with the valid token, 401
  otherwise. Unrouted methods and the server-secret route (`/v1/telemetry/batch`): never 2xx. Routes
  that read no credential at all (`/health*`, `/v1/time`, device flow, `/v1/auth/refresh` (token in
  body), `/auth/steam/*`) are marked `Open` and are exempt from the "no 2xx" rule on their routed
  methods, because `/health` returning 200 is correct. `route_table_matches_the_router_source`
  fails when `app.rs` gains a path or a `get/post/put/patch/delete` handler that `ROUTES` does not
  list (compares against `include_str!("../src/app.rs")`; I checked it fails when a route is added).
* A trailing space after the token in the `Authorization` header is stripped by HTTP and
  `bearer_from_headers` and is the same valid token; upper-case, `=` padding and truncated tokens are
  the same 401.
* Revoking an already-expired credential still sets `revoked_at` (status reads `revoked`).
* `crates/csl-contracts/src/monitoring.rs` still says "Planned" in its module doc (Agent 01 / lead).

### Tests performed

```
cargo fmt --all --check                                  ok
cargo clippy --workspace --all-targets -- -D warnings    Finished, no warnings
CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5177 cargo test --workspace
                                                         717 passed; 0 failed; 12 ignored (summed over all "test result" lines)
cargo test -p csl-api --test t246_monitoring             15 passed; 0 failed
CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict   findings reproduced: 0; ok (1 passed)
```
`t246_monitoring` covers: route table vs router source; the sweep (HTTP, HEAD, realtime by header and
by subprotocol); monitor routes (token 200 + expiry header, admin 200 without it, editor/player 403,
none 401, storage keys equal the allow-list, no user id or display name, values equal
`/v1/admin/storage`, telemetry equals the admin snapshot, 404 without an engine); the same 401 body
for revoked, expired, wrong secret, unknown id and malformed tokens; failures counting against
`AuthIp` (3 allowed, then 429); the 31st request 429 with `Retry-After`, other credentials and admins
unaffected; create needs admin, a recent login (`reauth_required`), valid input; 6th active 409,
revoked/expired free a slot, 9 concurrent creates give exactly 5 x 201; revoke immediate, idempotent,
404, editor 403, no step-up, audited; list order/status/creator (and `created_by` null after the
creator is deleted); the hash stored is SHA-256(secret) and neither token, secret nor hash appears in
the audit log or the list; `last_used` and `.use`/`.rejected` throttling; prune at 90 days.

### Outstanding issues

* Per-process rate limits (as for every limit, F-08d). `.use`, `.rejected` and `last_used` are
  database-backed and instance-safe.
* Phase 2 (admin UI) is Agent 09; the runbook below is Agent 13.

### Dependencies on other agents / requests

* **Lead, API.md** (planned -> implemented):
  * Lines 49-50: replace `**planned (ADR-0016)**: monitoring credential or admin` by
    `monitoring credential or admin (ADR-0016)` in both `/v1/monitor/*` rows.
  * Lines 152-154: remove `; **planned (ADR-0016)**` from the three `monitoring-credentials` rows.
    Add to the POST row: 400 `validation_failed` carries `field` (`name` or `expires_in_days`).
  * Line 115: change the heading to `**Monitoring credentials (ADR-0016, F-64).**` and drop
    `; not implemented`.
  * Rate-limit paragraph (near line 186): add `monitoring credential on /v1/monitor/*
    (CSL_RL_MONITOR_PER_MIN, 30 per credential per minute)`.
  * Add to the credential bullets: failed credential authentications count against the per-IP auth
    limit (429 once over it); the `.rejected` audit row has `details.reason`.
* **Lead / Agent 01:** drop "Planned" from the `csl_contracts::monitoring` module doc.
* **Agent 13, `docs/release/ops-alerting.md` "Credential" section** (replace the two bullets and the
  "Never commit tokens" paragraph):
  1. Create the credential: in the admin UI, or with `curl` and a staff access token whose login is
     under 10 minutes old: `POST /v1/admin/monitoring-credentials {"name":"alerts poller (cron on
     ops-1)","expires_in_days":90}`. The `token` in the 201 is shown once; put it in the scheduler's
     secret store as `CSL_MONITOR_TOKEN`. It can read only `GET /v1/monitor/storage` and
     `GET /v1/monitor/telemetry` (aggregate counters, no personal data); every other route and the
     realtime socket answer 403. Up to 5 can be active, so several pollers are fine.
  2. Replace the poll-failure row's "token expired or admin role revoked" by: 401 = credential
     revoked, expired or mistyped (page), 403 = the script calls the wrong route, 429 = polling faster
     than 30 per minute per credential.
  3. Rotation (at most every 90 days, and when an admin leaves): create a new credential, store it,
     verify one poll, then `DELETE /v1/admin/monitoring-credentials/{id}`. Overlap is allowed.
  4. Leak response: revoke (immediate, no re-login needed), create a replacement, then query
     `audit_log` for `monitoring_credential.use` / `.rejected` rows of that credential id (the `ip`
     column shows the source; `.use` is once per UTC day, `.rejected` once per hour).
  5. Add the secret-scanning pattern `csl_mon_[0-9a-f]{32}\.[A-Za-z0-9_-]{43}`.
  6. Remove the staff refresh-token workaround, the "run a single poller" advice, the
     `CSL_ACCESS_TTL_S` option and every mention of `CSL_ADMIN_TOKEN`. Fly: `fly secrets set
     CSL_MONITOR_TOKEN=<token>`.
* **Agent 13, `infra/deploy/poll-admin-alerts.sh`:** require `CSL_MONITOR_TOKEN` instead of
  `CSL_ADMIN_TOKEN` (keep passing it through a header on stdin); `get /v1/monitor/storage` and
  `get /v1/monitor/telemetry` (jq paths unchanged: `maintenance_job_panics`, `sha256_pending`,
  `sha256_oldest_pending_at`, `.totals.*`). `curl -f` hides the status, so use
  `curl -sS -D <headers file> -o <body file> -w '%{http_code}'`: on 401 print `PAGE: monitoring
  credential rejected (revoked, expired or wrong)`, 403 `PAGE: wrong route (old script?)`, 429
  `WARN: polling too fast`, other failures keep exit 3. Read `X-CSL-Credential-Expires-At` (Unix ms)
  from the headers of the storage response and `raise 1 "monitoring credential expires in N days"`
  when it is under 14 days. Update the header comment (`CSL_MONITOR_TOKEN`, no refresh needed).
* **Agent 09:** phase 2 UI per the ADR (DTOs in `csl_contracts::monitoring`).

### Recommended next steps

1. Lead applies the API.md edits above; Agent 09 builds the admin page; Agent 13 updates the runbook
   and poller once this is deployed (the migration is the only schema change).
2. After deploy: create the first credential by `curl`, run the poller against the two new routes,
   then retire the staff refresh token.

## 2026-12-07 — T2.48: ADR-0017 present-day refresh fixes (D17-04 i, D17-11)

**Tasks completed.** The retry window itself is not implemented.
* **D17-04 (i).** `clamp_staff_family` is an `UPDATE … RETURNING`, so it locks the family row and
  reads the latest committed version. It now also returns `revoked_at`. `rotate_refresh` drops
  `revoked_at` and `expires_at` from the joined locking `SELECT` and decides on the values read
  after the token row lock. Lock order: token row, then family row. `revoke_family`,
  `revoke_user_families` and the reuse branch only lock families (the reuse branch has already
  locked the token), so there is no cycle. `issue_tokens` ignores the new third value. A waiter
  now sees a family revoked by the transaction it waited for and answers 401 without issuing a
  pair.
* **D17-11.** `no_store()` in `app.rs` wraps routes in `Cache-Control: no-store` and
  `Pragma: no-cache`, overriding any value, on 200 and error responses. Applied to
  `POST /v1/auth/refresh`, `/v1/auth/device/token`, `/v1/auth/device` (returns the device code), and
  the server-secret routes `POST /v1/admin/servers` and `.../{id}/rotate` (the list GET shares the
  route, so it gets the headers too). Steam sign-in completion (`/auth/steam/callback`) returns
  an HTML page and no tokens, so it is not wrapped (asserted in a test). The T2.46 monitoring
  credential route is not in this base. After the merge, wrap it with `no_store(...)` so it matches
  (a one-line change; its inline header can stay or go).

**Files.** Modified `services/api/src/auth/mod.rs`, `services/api/src/app.rs`. Created
`services/api/tests/t248_backend.rs`. `authenticate_token` was not touched.

**Tests.**
* `refresh_waiting_on_token_lock_sees_family_revoked_meanwhile`: connection 1 holds the token row
  lock and revokes the family uncommitted, the refresh blocks (checked via `pg_stat_activity`),
  then commit. Before the fix: `left: 200` (rotated in a revoked family), test failed. After: 401,
  no new refresh row.
* `token_responses_are_no_store`: device start, device token (pending, complete, consumed,
  unknown), refresh (200, reuse 401, unknown 401), server register and rotate.
* `cargo fmt --all --check` OK; `cargo clippy --workspace --all-targets -- -D warnings` clean.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5187 cargo test --workspace` with
  PostgreSQL 16 and moto: every `test result` line `ok`, 0 failed.
* `tools/qa/e2e.sh --strict`: `1 passed; 0 failed` on 3 of 4 runs. The first run failed in
  `e2e_server_pipeline` after about 41 s and I did not capture the cause; three immediate
  reruns passed (about 57 s). I believe it is a transient (it ran straight after the full
  workspace test run), but did not prove it.

**Outstanding.** The e2e transient above. D17-04 (ii) (successor `FOR SHARE`) belongs to the window
work and is not done.

**Dependencies on other agents.** None. The desktop client's D17-09 is T2.49 (Agent 06/07).

**Next steps.** Merge with T2.46 and wrap the monitoring-credential create route in `no_store()`.
Then the retry window (RC-5 successor lock, RC-6 audit and counters).

## 2026-12-07 — T2.55: ADR-0017 refresh retry window (F-54)

**Tasks completed.** The window is implemented as ADR-0017 specifies, **default off**
(`CSL_REFRESH_GRACE_S=0`, today's behaviour; existing tests unchanged and green). Nothing in the
checklist was wrong or impossible against the code; one item is only partly testable (item 3f).

### Checklist status

| # | Item | Status |
|---|---|---|
| 1 | Migration `20261216100001_adr0017_refresh_retry_window.sql` (all columns, all-or-none CHECK, `successor_armed`, both indexes, `access_tokens.first_used_at`) | done, verbatim from the ADR |
| 2 | `EpochKeyRing` (current + previous, random 63-bit epoch ids, redraw on collision with the previous, lazy + timer rotation, zeroized, `Debug` redacted, never persisted) on `AppState`; `derive_successor` (RC-7 encoding), `ip_mac`; `issue_tokens` split into `issue_pair`; `vouched_ip` | done (`crypto.rs`, `ratelimit.rs`, `auth/mod.rs`, `state.rs`) |
| 3 | `rotate_refresh(state, token, client_ip)` in new `auth/refresh.rs`: Decision 6 lock order (token `FOR UPDATE`, successor `FOR SHARE`, then family), (d) read after the locks, reasons in the ADR's order, `RefreshOutcome::Replayed`, arm only when G>0 + vouched + 43 base64url bytes, predecessor erasure in the rotating transaction, family erasure in `revoke_family`, `revoke_user_families` and the reuse branch, (d) branch erases and commits, `authenticate_token` sets `first_used_at` before serving (an error fails the request, no spawn), RE-4 a to e | done |
| 3f | `clamp_staff_family` on the refresh path uses `fetch_optional` (`clamp_staff_family_opt`; a deleted family is `Invalid`) | done; **no test**: a family deleted under a refresh needs the cascade delete, which deadlocks with the refresh's token lock (the pre-existing RE-3 case), so it cannot be made deterministic |
| 4 | Audit once per token (`auth.refresh_grace {seconds_since_use}`), `auth.refresh_reuse {reason}`, per-reason counters, logged every prune tick | done (counters in `AppState.refresh_stats`) |
| 5 | Config: `CSL_REFRESH_GRACE_S` (0 or 30..=120, below the access TTL, default 0), `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP` (default false, `warn!` at startup) | done; documented in `services/api/README.md` (`.env.example` does not exist; `infra/deploy/env.example` is Agent 13's, see below) |
| 6 | `prune` erasure with `WHERE id IN (SELECT … FOR UPDATE SKIP LOCKED)` and `used_at < now - G` | done |
| 7 | `Cache-Control: no-store` on token responses | already done in T2.48 (asserted again for the 401 reuse here) |
| 8 | API.md and README notes | README done; API.md edits below for the lead |
| 9 | Tests | done, see below |

**Design notes (all within the ADR).**
* With `G = 0` a reuse is labelled `outside_window` (condition (a) fails for any elapsed time), so
  the audit row of every reuse now carries `{reason}`. This is the only visible change with the
  window off (the audit `details` were `{}`); behaviour, status codes and revocation are as before.
* A used row whose `successor_id` row no longer exists is `successor_used` (fail closed).
* The key ring is also driven by a maintenance timer (every `ceil(G/2)` s, only when G>0) so an
  idle process drops expired keys.
* `revoke_family_in(conn, family, reason)` is the transaction body of `revoke_family`, made `pub`
  so tests can interleave a revocation with a refresh.
* The refresh handler passes the already-resolved `ClientIp` string; `vouched_ip` additionally
  rejects an address inside `CSL_TRUSTED_PROXIES`. 6to4 `2002::/16` and the whole IETF block
  `2001::/23` (Teredo and the like) are not vouched, a superset of the ADR's Teredo rule.

### Files

Created: `services/api/src/auth/refresh.rs`,
`services/api/migrations/20261216100001_adr0017_refresh_retry_window.sql`,
`services/api/tests/t255_refresh_window.rs`.
Modified: `services/api/src/{auth/mod.rs, auth/routes.rs, crypto.rs, config.rs, ratelimit.rs,
maintenance.rs, state.rs, main.rs}`, `services/api/Cargo.toml` (`hmac 0.12`, `zeroize 1`),
`services/api/README.md`. **`Cargo.lock` (repo root) changed**: two dependency lines added to
`csl-api` (`hmac 0.12.1`, `zeroize`, both already in the lock file).

### Tests (PostgreSQL 16, moto)

* `tests/t255_refresh_window.rs`, 29 tests: lost response (replay x3 byte-identical, no new rows,
  `last_refreshed_at` and expiries unchanged, one `auth.refresh_grace` audit row, no `Goodbye`,
  `A1` works, `R1` rotates and erases `R0`'s nonce, a later `R0` replay is `successor_used`);
  IPv6 /64 bucket; two concurrent refreshes with one token (6 rounds, identical pairs); G=0 is
  today's behaviour; every reason code (`outside_window`, `successor_used`, `not_armed` for a
  private address and for a pre-migration row, `no_nonce`, `key_unavailable` after a ring reset
  and with a second `AppState` on the same database, `ip_mismatch`, `consecutive_replay`,
  `derivation_mismatch`, `access_used` via `GET /v1/me` and via the realtime upgrade), each
  asserting 401, family revoked as `refresh_reuse`, access tokens deleted, nonce material erased,
  one audit row with that reason and `Goodbye{session_revoked}` on a socket; unvouched address
  classes never arm; the local-IP override; counters; `first_used_at` set once, and a failing
  write fails the request closed (trigger raising); revoke paths erase; prune erases old nonces and
  keeps young ones; logout during a replay (T3/T7: skipped rows, then 401 and no armed row);
  revocation committed while a replay waited on the token lock; **prune never waits for rows a
  replay holds** (T4); rotation of `R1` vs replay of `R0` (40 rounds: 12 replayed before the
  rotation, 28 `successor_used`, never a used successor); the race matrix (all 20 ordered pairs of
  rotate, replay, logout, revoke-all, prune, both spawn orders, 2 reps, for a fresh and an old
  chain, then all five at once x 12 x 2) asserting no database error (so no 40P01) and the
  invariants; no token, hash, nonce, MAC or epoch in captured TRACE logs or audit rows.
* Unit tests: derivation (deterministic, label/epoch/key/nonce/`R0` separation, 43-byte rule),
  IP MAC, ring (two keys, drop after two rotations, lazy time rotation, reset), `vouched_ip`
  (global unicast, mapped v4, Teredo, 6to4, proxy set, override), config bounds (0, 30, 60, 120 ok;
  1, 29, 121, 900, -5, abc and G >= access TTL are errors).
* Mutation check: replacing prune's `SKIP LOCKED` subselect with a blocking `ORDER BY id DESC FOR
  UPDATE` makes `prune_never_waits_for_rows_a_replay_holds` fail (prune waited). The random matrix
  alone did **not** catch that mutation (the windows are microseconds), which is why the
  deterministic T3/T4 tests exist; treat the matrix as a smoke test.
* `cargo fmt --all --check` OK. `cargo clippy --workspace --all-targets -- -D warnings` clean.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5137 cargo test --workspace`:
  `passed 755, failed 0, ignored 12` (sum of every `test result` line; moto on 5137, stopped).
* `CSL_QA_E2E_DB=csl_qa_e2e_t255 CSL_QA_E2E_PORT=18755 CSL_QA_VENV=/home/user/.moto-venv
  tools/qa/e2e.sh --strict`: `findings reproduced: 0`, `test result: ok. 1 passed; 0 failed`
  (56.03 s). The e2e runs with G=0, so it checks only that nothing changed.

### Outstanding issues

* No test for a family deleted under a refresh (see 3f).
* The window is untested against a real reverse proxy; the proxy-trust path is covered by
  `X-Forwarded-For` in tests only. That is the runbook gate below.
* The counters are logged, not yet exposed in admin stats or the ADR-0016 monitor view
  (follow-up in the ADR).

### Dependencies on other agents

* **Agent 01 / lead, API.md.** In the `POST /v1/auth/refresh` row replace "**Planned (ADR-0017 …;
  not implemented, off by default …)**" with "**ADR-0017, implemented (T2.55), off by default**"
  and keep the rest. Add after it: "A replayed token inside the window answers 200 with the same
  body as its first use; the first replay writes audit `auth.refresh_grace {seconds_since_use}`
  (later replays are only counted). Reuse audit rows carry `{reason}`: `outside_window`,
  `successor_used`, `not_armed`, `no_nonce`, `key_unavailable`, `ip_mismatch`,
  `consecutive_replay`, `derivation_mismatch`, `access_used`." In the environment table add
  `CSL_REFRESH_GRACE_S` (0, or 30..=120 and below `CSL_ACCESS_TTL_S`, default 0) and
  `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP` (default false; tests and LAN only). Note under the access
  token description that the first authenticated request of each access token writes
  `first_used_at` (one conditional UPDATE per token; the realtime upgrade counts).
* **Agent 13 (runbook, and `infra/deploy/env.example`).** Add both variables, commented, default
  `0`. Runbook text:
  > **Refresh retry window (ADR-0017).** `CSL_REFRESH_GRACE_S` ships as `0` (off). The window
  > treats two refresh requests from the same client IP as the same client, so it is meaningful
  > only when the API resolves the real client IP. Gate, once per deployment and again after any
  > proxy or edge change: (1) behind Caddy or Fly set `CSL_TRUST_PROXY=1`; behind Cloudflare or any
  > additional edge set `CSL_TRUSTED_PROXIES` to the edge ranges and `CSL_CLIENT_IP_HEADER`
  > (`cf-connecting-ip`), and lock the origin to the edge; (2) sign in from a known network and
  > read the `ip` of the newest `auth.*` audit row: it must be your real public address, not the
  > proxy's or a private one; (3) only then set `CSL_REFRESH_GRACE_S=60`, restart, and watch the
  > `refresh counters` log line: many `replays` with `ip_mismatch` near 0 suggests misresolved
  > addresses (turn it off again); `key_unavailable` spikes right after a deploy are expected.
  > Never set `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP` in production. With `CSL_TRUST_PROXY=1` behind
  > an extra public CDN hop every client resolves to the CDN's address: keep the window off.
* **Agent 11.** Re-verify the ADR-0017 SECURITY.md rows against `auth/refresh.rs`, and check the
  RE-4 notes in this change (a: plain unlocked predecessor read in `evaluate_replay`; b:
  `authenticate_token`; c: `Successor::NoLink`; d/e: `vouched_ip` and `EpochKey::draw`; f:
  `clamp_staff_family_opt`).
* **Agents 07 and 09.** No change from this work; the client rules in the ADR still apply.

### Recommended next steps

1. Lead merges and applies the API.md edits; Agent 13 adds the runbook gate and env vars.
2. Keep G=0 in every deployment until the gate has passed; then turn it on in staging first.
3. Follow-up: expose the refresh counters in admin stats or the monitor view.

## 2026-12-07 — T2.58: ADR-0017 follow-ups F-73 and F-74

### Tasks completed
* **F-73 (I-01).** Two deterministic tests in `services/api/tests/t255_refresh_window.rs`. Both
  hold the family row from a separate connection and use `pg_stat_activity.query` of the blocked
  backends (`wait_event_type = 'Lock'`) to prove *which* lock each refresh waits on, then release.
  * `replay_waits_on_the_successor_share_lock_behind_a_rotation_of_it` (T1/T2): the rotation of R1
    holds R1 and waits for the family; the replay of R0 must block on `... FOR SHARE`; after
    release the rotation is `Rotated` and the replay is `Reuse(SuccessorUsed)` (never a pair with a
    used R1), family revoked, no armed row, no access tokens.
  * `rotation_of_the_successor_waits_for_a_replay_that_holds_it_shared` (mirror): the replay holds
    R0 and R1 (share) and waits for the family; the rotation of R1 blocks on `FOR UPDATE OF t`;
    after release the replay returns the identical pair and the rotation succeeds.
* **Mutation check (done).** Removed `FOR SHARE` from the successor select in
  `auth/refresh.rs`: both new tests failed (the wait for a `FOR SHARE` waiter times out, and the
  mirror test never sees the rotation queue). Restored; the tree is unchanged
  (`git diff` empty for `refresh.rs`).
* **`clamp_staff_family_opt` with a deleted family: no test added.** The `None` arm cannot be
  reached with a non-deadlocking setup. `refresh_tokens.family_id` is `ON DELETE CASCADE`, so
  deleting a family must lock/delete every token row. The refresh holds the presented token row
  `FOR UPDATE` before it touches the family, so a concurrent `DELETE` either (1) ran earlier, in
  which case the token row is gone and the first query returns `Invalid` (a different arm), or (2)
  runs later and waits for the refresh's token-row lock while the refresh needs the family row the
  delete already holds, a lock cycle PostgreSQL breaks with `40P01` (an error, not `None`). The arm
  stays as defence in depth (D17-04 (i), RE-4f).
* **F-74 (I-02): fixed in code.** `EpochKeyRing` (`services/api/src/crypto.rs`) now stores the
  draw time of the demoted key and drops it 2G after it was *drawn*, checked on every access, so a
  late demotion (idle timer) no longer extends its life. Usable lifetime is exactly 2G from draw,
  independent of any timer; memory residency is at most 2G plus one tick. The idle timer now runs
  every `crypto::tick_every(G) = clamp(G/4, 1, 5)` s (was `ceil(G/2)`), used by `maintenance.rs`.
  Unit test `key_lifetime_is_bounded_by_two_periods_from_its_draw` (injected clock) covers a late
  demotion at 1.9G, the 2G cut-off, the idle tick bound (`2G <= gone <= 2G + tick`) and
  `tick_every`. Default G stays 0 (window off, no ring activity). ADR text "2G" is now accurate;
  no DECISIONS.md edit is needed.
* **Flake fixed on the way.** `no_token_material_in_logs_or_audit_rows` failed intermittently
  (about 1 run in 4 at the base commit, more often with 31 tests): other tests run without a
  subscriber and can leave the `reuse detected` callsite cached as disabled. Added
  a process-wide (`OnceLock` + `set_global_default`) log capture instead of a thread-local one
  (a first attempt with `rebuild_interest_cache()` still flaked). 8/8 consecutive runs pass.

### Files modified
* `services/api/tests/t255_refresh_window.rs` (new tests, helpers `wait_for_waiter_running`,
  `hold_family`; flake fix)
* `services/api/src/crypto.rs` (ring drop rule, `tick_every`, unit test)
* `services/api/src/maintenance.rs` (timer interval)
* this report

### Tests performed + results
* `cargo test -p csl-api --test t255_refresh_window`: `test result: ok. 31 passed; 0 failed`
  (8 consecutive runs).
* `cargo test -p csl-api --lib crypto`: `test result: ok. 9 passed; 0 failed`.
* `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean.
* `cargo test -p csl-api` (all targets): 264 passed, 0 failed.

### Outstanding issues
* None for F-73 / F-74. The `clamp_staff_family_opt` `None` arm remains untested (reason above).

### Dependencies on other agents
* Lead: mark F-73 and F-74 done in TASKS.md. SECURITY.md's derivation-secret row may drop the
  "about 3G" caveat (key now at most 2G usable, 2G + <=5 s resident).

### Recommended next steps
* None required; keep `CSL_REFRESH_GRACE_S=0` until the deployment gate passes.

## 2026-12-07 — T2.64 / F-77: stuck-upload reaper, realtime 400

### Tasks completed
* **Reaper** `uploads::reap_stale_uploads` (`services/api/src/uploads.rs`), run by a new
  maintenance job `upload_reaper` (`maintenance.rs`). Selects uploads in `created`/`uploading`
  with `created_at` older than the age (matches the bucket lifecycle, which counts from
  initiation), one upload per transaction with `FOR UPDATE SKIP LOCKED` (a row held by a live
  request is skipped, never waited for; no cross-row lock order, so no deadlock). Per row: provider
  `abort_multipart` (`Ok`/`NotFound` = success; any other error leaves the row for the next
  run and is counted as `provider_abort_failed`), then in the same transaction `state='aborted'`
  (existing terminal state, no migration), `reset_idle_clips` (the same helper client abort and
  M-1 use: clip -> `not_uploaded` unless another active upload exists, which is what releases
  the quota/daily-cap reservation), and an `audit_log` row `upload.reaped` (actor NULL,
  target `upload`, details `{clip_id, owner_id, state, age_s}`). Logged as
  `reaped stuck uploads {reaped, provider_abort_failed}`.
* Race: completion committing first removes the row from the candidate set (clip stays
  `uploaded`); reaper first makes `complete` answer `409 upload was aborted` (exactly the
  client-abort answer). Residual (same as a client abort today): a `complete` that already
  finished the provider-side assemble but loses the DB update leaves an orphan object under the
  clip's key, overwritten by the next upload of that clip.
* **Config deviation**: `CSL_UPLOAD_INFLIGHT_STALE_S` already exists (F-25, default 12 h, "active
  uploads older than this stop counting towards the capacity cap"), so reusing it would have
  changed capacity semantics. The reaper age is the new `CSL_UPLOAD_REAP_AFTER_S`, default
  259200 (3 days = `multipart_abort_after_days` default in `infra/terraform/r2/variables.tf`,
  ARCHITECTURE.md §8). Bounds in `Config::validate`: 3600..=31536000 and >= `CSL_UPLOAD_INFLIGHT_STALE_S`.
  Also `CSL_MAINT_UPLOAD_REAPER_INTERVAL_S` (3600, 0 disables, max 604800) and
  `CSL_MAINT_UPLOAD_REAPER_BATCH` (100, 1..=100000).
* **Realtime**: `GET /v1/realtime` without upgrade headers answers **400** and this is kept.
  `WebSocketUpgrade` is an extractor, so axum rejects a non-upgrade request before the handler
  body (rate limit and token check) runs; it is 400 with and without a valid token, the body is
  axum's plain-text rejection (not the JSON error envelope). It leaks nothing and is correct HTTP
  semantics for a non-upgrade request. Pinned by a test; no code change.
  Suggested API.md wording (append to the `GET /v1/realtime` row): "A plain GET without the
  WebSocket upgrade headers answers `400` (plain-text body) before authentication is checked,
  with or without a token; `401` applies only to an upgrade request without a valid token."
* README row added for the three variables.

### Files created/modified
* `services/api/src/uploads.rs`, `maintenance.rs`, `config.rs`, `services/api/README.md`
* `services/api/tests/f77_upload_reaper.rs` (new), this report

### Tests performed + results
* `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean.
* `CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5133 cargo test -p csl-api` (own moto on 5133, stopped
  afterwards; lead's 5121 untouched): 271 passed, 0 failed (1 doc test ignored).
* `f77_upload_reaper`: 7 passed: stale reaped / young untouched, idempotent (no second audit
  row or provider call), quota released (413 while stuck, 200 after reap), NotFound provider
  session = success, race (completion wins; reaper wins -> 409; locked row skipped within 5 s),
  moto (multipart session gone from `?uploads` listing; already-missing session = success),
  realtime 400, default age = 3 d. Config unit tests cover bounds.

### Outstanding issues
* Provider abort errors other than NotFound are retried every run, indefinitely, until the
  bucket lifecycle removes the session (the row then still reaps on the next success).

### Dependencies on other agents
* **Agent 13 (infra/deploy/env.example)**: `check-env-reference.sh` fails until these exist
  (put next to `#CSL_UPLOAD_INFLIGHT_STALE_S=43200`, line ~109, and next to the other
  `CSL_MAINT_*` lines):
  ```
  #CSL_UPLOAD_REAP_AFTER_S=259200
  #CSL_MAINT_UPLOAD_REAPER_INTERVAL_S=3600
  #CSL_MAINT_UPLOAD_REAPER_BATCH=100
  ```
  Keep `CSL_UPLOAD_REAP_AFTER_S` >= the Terraform `multipart_abort_after_days` * 86400 if that is
  raised (the bucket rule would otherwise drop parts first; harmless, NotFound is success).
* Lead: API.md realtime wording above; mark F-77 done; note the variable name differs from the task text.

### Recommended next steps
* None required.

## 2026-12-07 - T2.78 (F-84): trigram GIN indexes with fastupdate = off

### Tasks completed
* New migration `20261217100001_t278_trigram_fastupdate_off.sql`: `ALTER INDEX ... SET
  (fastupdate = off)` then `gin_clean_pending_list()` on `clips_tournament_name_trgm_idx` and
  `clips_team_names_trgm_idx` (the two admin-queue indexes) and also
  `users_display_name_trgm_idx` (same pg_trgm pattern, used by the player filter and
  `GET /v1/admin/users?query=`; drop that line pair if only the clips pair was wanted).
  The comment notes the trade-off (slightly slower inserts into clips/users on those columns).
  No other migration touched.
* Test `services/api/tests/t278_gin_fastupdate.rs` asserts `pg_class.reloptions` contains
  `fastupdate=off` for all three indexes after migrations.

### Tests
* `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean.
* `cargo test -p csl-api`: 272 passed, 0 failed, 1 ignored (includes the new test; no S3 needed).
* `tools/perf/scripts/gin_pending.sh` not re-run (not needed for correctness). Expected effect:
  the pending list stays empty, so no-match searches stay at the post-flush figures
  (0.16-0.65 ms, 24 buffers) instead of 2.1-2.8 ms / 206 buffers after bulk inserts. Not measured.

### Outstanding issues
* Insert cost increase for clips/users is not measured.

### Dependencies on other agents
* Agent 10: optionally re-run `gin_pending.sh` against this branch and record in BENCHMARKS.md.

### Recommended next steps
* None required.

## 2026-12-07 - T2.80 (review findings T77-02, T77-03, T77-04, T77-09 backend part)

### Tasks completed
* **T77-02** (`uploads.rs` reaper). Chosen option: HEAD after NotFound (the `ObjectStore` trait already has `head`, no new provider API). When `abort_multipart` answers NotFound, the reaper HEADs the clip key; if the object exists the session was assembled by a `complete` and the row is left alone (counted in new `ReapReport.assembled_at_provider`, no abort, no clip reset, no quota release, no audit). Simpler than a `completing_at` state, needs no change in `complete`, and also covers a `complete` whose answer was lost. Doc comment rewritten. Residual: a row whose object was assembled but never committed stays active (the reaper skips it each run, quota stays held) until the client retries `complete`; that is the correct state (the bytes exist).
* **T77-03.** Reaper reworked into claim (single `UPDATE ... WHERE id = (SELECT ... FOR UPDATE SKIP LOCKED) RETURNING`, sets a 10 min lease in `reap_next_at`) -> provider call with no lock/transaction -> finalize (tx, re-lock, re-check state still active, abort row, reset clip, audit). Failure: `reap_attempts+1`, `reap_next_at = now + min(15min * 2^attempts, 24h)`; rows in backoff are excluded from the claim so newer uploads proceed. A run ends after `batch` handled uploads (failures no longer count), 10 provider failures, or a 10 min budget (`reap_stale_uploads_within` for tests). Migration `20261218100001_t280_upload_reap_backoff.sql` (new file, forward-only).
* **T77-04.** Key-ring tick now runs in its own task (`maintenance::spawn_key_ticker`, same stop channel); removed from the job `select!`. `crypto.rs` doc updated. `EpochKeyRing::holds` is now `pub` (was cfg(test)) so tests can observe the tick.
* **T77-09 (backend).** Wired, not removed: `CSL_RL_DEVICE_POLL_IP_PER_MIN` is read in `config.rs` (the `rl_device_poll_ip_per_min` field and the `DevicePollIp` bucket already existed); ratelimit.rs doc is now true. Unvalidated beyond number parsing (0 follows the other RL vars).

### Files
* Created: `services/api/migrations/20261218100001_t280_upload_reap_backoff.sql`, `services/api/tests/t280_backend.rs`.
* Modified: `services/api/src/uploads.rs`, `maintenance.rs`, `crypto.rs`, `config.rs`, `dev_store.rs` (test double: `fail_abort_ids`), `services/api/README.md`, `services/api/tests/f77_upload_reaper.rs`.

### Tests
* New: `an_upload_assembled_at_the_provider_is_not_reaped` (store complete_multipart, then reap), `reaper_skips_an_upload_assembled_on_a_real_s3_api` (moto: real part PUTs, complete_multipart, NoSuchUpload on abort, HEAD finds object), `failing_old_uploads_back_off_and_do_not_starve_newer_ones`, `a_run_is_bounded_by_failures_and_by_time`, `the_key_tick_fires_while_a_long_maintenance_job_runs` (key period 1 s state, pending deletions 1.5 s each; key erased while job still running).
* Existing race test (c) (explicit row lock skipped) kept: it still tests SKIP LOCKED on the claim.
* Results: fmt clean; clippy --workspace --all-targets -D warnings clean; `cargo test -p csl-api` (PG16 + own moto on 5187, CSL_REQUIRE_S3=1): 277 passed, 0 failed, 1 ignored.

### Outstanding issues
* The key-tick test needs a state built without `Config::validate` (production minimum G is 30 s).

### Dependencies on other agents
* Lead: API.md/env.example lines below. Agent 13: T77-09 script half (scan `crates/csl-storage/src`) is theirs.
  * env.example: `#CSL_RL_DEVICE_POLL_IP_PER_MIN=600` (next to `CSL_RL_UPLOAD_COMPLETE_PER_MIN`).
  * API.md (upload reaper / ops section): "The stuck-upload reaper never aborts an upload the storage provider has already assembled (it HEADs the object after a NoSuchUpload); a provider failure backs that upload off 15 min doubling up to 24 h, and a run stops after 10 provider failures or 10 minutes."
  * No public API shape changed.

### Recommended next steps
* None required.

### T2.80 follow-up: stale object must not pin an upload (coordinator review)
* `ObjectStore::head` returns only `size_bytes`, `etag`, `content_type`: no `Last-Modified`, so the requested timestamp check is not possible without adding a field to `csl-storage` (not my path, not invented). Used instead: (1) skip only if the HEAD size equals the upload's declared `size_bytes`; (2) hard bound: an upload older than reap age + 7 days (`REAP_ASSEMBLED_GRACE`) is reaped even if a matching object exists; the object is kept, audit details carry `assembled_object_kept: true`, and `ReapReport.assembled_object_kept` counts it.
* Residual: a stale object of the same size from an older attempt still delays the reap by up to 7 days (quota held meanwhile), then resolves.
* Test `a_stale_object_does_not_pin_an_upload_forever` (memory store: wrong-size object reaped; matching object skipped; past the hard bound reaped, object kept, audit flag set). The moto test (matching size, skipped) still passes; moto has no Last-Modified in `ObjectHead`, so no moto timestamp test.
* Results: fmt clean, clippy clean, `cargo test -p csl-api` (PG16 + moto 5187, CSL_REQUIRE_S3=1): 278 passed, 0 failed, 1 ignored.
* Request for Agent 06/storage owner (optional): expose `last_modified` in `ObjectHead` to allow the `created_at - 5 min` check.

## 2026-12-07 - T2.86 (F-82 part 1): ADR-0018 phase 0, `single` unchanged

### Tasks completed (phase-0 ADR item -> code -> tests)
* **Migration** (Migration and rollout, Phase 0; Agent 08 task 3): `services/api/migrations/20261219100001_adr0018_cluster.sql`: `realtime_outbox` (+ `realtime_outbox_created_idx (created_at)`, `realtime_outbox_server_id_idx (server_id, id)`), `api_instances` UNLOGGED (all Decision 7 columns incl. `echo_at`, `maintenance_since`, `leader_pid`), `engine_stats_snapshots` (`id smallint CHECK (id = 1)`), `maintenance_runs (job PK, last_success_at, instance_id)`, partial index `highlights_push_created_idx (created_at) WHERE status IN ('detected','delivered')`. Tests (`tests/adr0018_phase0.rs`): `migration_adds_the_cluster_tables_and_indexes` (persistence, exact column lists, singleton check, index definitions), `catch_up_queries_can_use_the_new_indexes` (EXPLAIN with seqscan off for catch-up steps 2 and 3 and the RE-22 per-server feed), `single_mode_flow_never_writes_the_cluster_tables_and_takes_no_lock` (logins, server, match batch, clip, health, two states, prune: all four tables empty).
* **Prune of stale rows, both modes** (Decision 5): `maintenance::prune` deletes `realtime_outbox` rows older than 10 min and `api_instances` rows unseen for 10 min, in database time. Test `prune_deletes_stale_outbox_and_instance_rows_only`.
* **Config** (Decision 1; task 1): `ClusterMode {Single, Postgres}` (`CSL_CLUSTER_MODE`, exact lowercase, unknown = error), `Config::database_session_url` / `Config::session_url()` (`CSL_DATABASE_SESSION_URL`, default `CSL_DATABASE_URL`). Startup errors: unknown mode; session URL set but not a postgres URL (either mode); postgres mode without a usable session URL; `CSL_WS_REVALIDATE_S > 60` in postgres mode (single keeps 1..=3600). Messages never echo a URL. Memory-store error and the phase-0 refusal are in `cluster::check_startup`, called from `serve_api` before any connection. Tests: `config::tests::adr0018_cluster_settings`, `cluster::tests::*`, `tests/cli.rs::serve_validates_the_cluster_mode_and_refuses_postgres_in_phase_0` (real binary; fails before the unreachable database is touched).
* **`postgres` mode is refused in phase 0**: `check_startup` returns "CSL_CLUSTER_MODE=postgres is not implemented yet (ADR-0018 phases 1 and 2 ...)". The ADR does not say otherwise. Remove that branch with phase 2.
* **Guard and role locks** (Decision 1, RE-3, RE-13; task 2): `services/api/src/cluster.rs`: `Guard::spawn` (one dedicated `PgConnection` on the session URL, `application_name = csl-api-guard`), started only from `main.rs::serve_api`, closed at graceful shutdown. `single`: holds `CSLSINGL`, tries `CSLLDENG`/`CSLLDMNT` every 60 s and keeps what it gets; not getting `CSLSINGL` logs `error` (ADR text) every interval and keeps serving. `postgres` mode (reachable only from tests in phase 0): `single_instance_live` = the ADR's `pg_locks` existence check, never takes the lock. Any error or timeout ends the session (never a retry on the same session), then reconnect with 1 s..60 s backoff and a `warn`. Tests: `single_guard_holds_the_locks_and_releases_them_on_shutdown`, `a_second_single_guard_reports_the_conflict_and_gets_no_lock` (two AppStates; `build_state` takes no lock; takeover after the first shuts down), `postgres_mode_check_only_reads_pg_locks` (no lock taken, 50 simultaneous checks never a false positive, exact when held), `a_single_instance_on_another_database_is_not_a_conflict`, `a_dropped_guard_connection_does_not_affect_serving` (`pg_terminate_backend`), `an_unreachable_guard_database_is_retried_quietly`.
* **Tickers** (Decision 5; task 15 part): key-ring tick confirmed its own task since T2.80 (`maintenance::spawn_key_ticker`, test `t280_backend`). New `spawn_refresh_counter_ticker`: the `refresh counters` log leaves the prune arm and ticks at `CSL_MAINT_PRUNE_INTERVAL_S` (prune disabled = no counter log, as before). Test `the_refresh_counter_ticker_is_independent_of_prune` (prune blocked on a table lock, counters still logged).
* **README**: rows for `CSL_CLUSTER_MODE` and `CSL_DATABASE_SESSION_URL`, the `CSL_WS_REVALIDATE_S` cap, and an Operations note (extra connection, guard error, phase 0).

### ADR ambiguities resolved and defects found
1. **The ADR's `pg_locks` query has no `database` condition.** `pg_locks` lists advisory locks of every database of the server, so a `single` instance on another database (a second deployment, a test) would be reported as live. `single_instance_live` adds `database = (SELECT oid FROM pg_database WHERE datname = current_database())` (found by a flaky test). **ADR text should be amended**: the same applies to the squatter check query of Decision 4 (phase 2); the ownership predicate is safe because it filters `pid = pg_backend_pid()`.
2. **Catch-up step 2 cutoff must be a bound parameter or stable expression.** An inline `clock_timestamp()` (volatile) in `WHERE created_at >= clock_timestamp() - ...` cannot use `realtime_outbox_created_idx` (EXPLAIN shows a seq scan); the ADR reads `S` in database time first, which is the fix: bind it.
3. **The guard needs a liveness statement every tick.** When it already holds all three locks the ADR's description sends nothing, so a dropped connection would never be noticed. Each tick runs `SELECT pg_backend_pid()` and compares it with the session's pid (also detects a transaction-mode pooler swapping the backend).
4. "Usable session URL" (not defined): a `postgres://` or `postgresql://` URL that sqlx parses (sqlx itself accepts any scheme). No pooler heuristics; the phase-1 startup probe covers that. A set `CSL_DATABASE_SESSION_URL` is validated in `single` mode too, because the single-mode guard connects with it.
5. Guard connects on the session URL in both modes (the ADR names it only for listener and leader session); with the default it is the main URL, so no new setting is needed for existing deployments.
6. `realtime_outbox` column types: `created_at timestamptz DEFAULT clock_timestamp()`, `ended jsonb` = array of `[match id, winner|null]` (`IngestOutcome.ended`), `touched uuid[]`. The `event_matches` question is left to phase 1 (add a column in a later expand-only migration if `telemetry_events.match_id` differs). `api_instances`/`maintenance_runs` carry no foreign keys (UNLOGGED, pruned).
7. The guard does not set the Decision 4 TCP keepalive/`tcp_user_timeout` options (those are specified for the leader session); lock release after a silent loss on the guard therefore follows the server's defaults. Phase 2 moves the roles to the leader session.

### Files
* Created: `services/api/migrations/20261219100001_adr0018_cluster.sql`, `services/api/src/cluster.rs`, `services/api/tests/adr0018_phase0.rs`.
* Modified: `services/api/src/config.rs`, `lib.rs`, `main.rs`, `maintenance.rs`, `services/api/tests/cli.rs`, `services/api/README.md`.

### Tests
* `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean.
* `CSL_REQUIRE_S3=1 cargo test -p csl-api` (PG16, own moto on 37655): 294 passed, 0 failed, 1 ignored (doc test). New: 11 integration tests (`adr0018_phase0`), 1 CLI test, 2 config/cluster unit tests (72 lib unit tests total).
* `CSL_QA_E2E_DB=csl_qa_t286 CSL_QA_E2E_PORT=18786 tools/qa/e2e.sh --strict`: ok, findings reproduced: 0.

### Outstanding issues
* The two-AppState test for `single` conflict uses guards built from each state's config; the binary's own wiring (`serve_api` starts and closes the guard) is covered by the e2e run only indirectly (it starts, serves, stops).
* `CSL_CLUSTER_MODE=postgres` cannot start until phases 1 and 2.

### Dependencies on other agents
* **Lead / Agent 13 (infra, not edited here): `infra/deploy/env.example` must gain these lines** (CI `check-env-reference.sh` fails until they exist; put them next to `CSL_AUTO_MIGRATE` / `CSL_WS_REVALIDATE_S`):
  ```
  # ADR-0018 (F-08d): single = exactly one API instance (default); postgres is not implemented yet
  # and refuses to start. Never change it with more than one instance running.
  #CSL_CLUSTER_MODE=single
  # PostgreSQL URL for the dedicated session connections (guard lock; later LISTEN and the leader
  # session). Default CSL_DATABASE_URL. Direct connection or session-mode pooler, never
  # transaction mode.
  #CSL_DATABASE_SESSION_URL=
  ```
  and extend the `CSL_WS_REVALIDATE_S` comment with "at most 60 with CSL_CLUSTER_MODE=postgres". Only the two `#NAME=` lines are needed by the script.
* Agent 13: the API now holds one extra idle connection per instance (`max_connections` sizing); the guard error text is greppable for an alert.
* Agent 01: ADR-0018 text amendment for items 1 to 3 above.

### Recommended next steps
* Phase 1 (bus, listener, `hb`) and phase 2 (leader session, election, fencing). Reuse `cluster::LOCK_*`, `single_instance_live` (run it on the leader session) and the `application_name` convention.

## 2026-12-07 - T2.89 (F-82 part 2): ADR-0018 phase 1a, bus, listener, heartbeat, readiness, catch-up (`single` unchanged)

Scope: Agent 08 ADR tasks 4 to 7 and the phase-0 prune follow-up (T2.87 item 2). Tasks 8-10 and 17 (producers `rf`/`cq`/`in`, ingest outbox writes, listener-outage `Goodbye`) are phase 1b and are not wired: the handlers and dispatch points exist, tests drive them with test-side `NOTIFY`s and outbox rows. `CSL_CLUSTER_MODE=postgres` still refuses to start in `serve`. No wire or contract change. No new environment variable.

### Tasks completed (ADR task -> code -> tests)
All new tests are in `services/api/tests/adr0018_phase1a.rs` (29 tests) unless noted; unit tests in `cluster/bus.rs` and `cluster/handlers.rs`.

* **Prune follow-up (T2.87 item 2)**: `maintenance.rs` `PRUNE_OUTBOX_SQL` / `PRUNE_INSTANCES_SQL` (public consts) use `now()`. Test `the_outbox_prune_can_use_the_created_at_index` (20,020 rows, `ANALYZE`, no `enable_seqscan` trick: the planner picks `realtime_outbox_created_idx` and no `Seq Scan`; the old inline `clock_timestamp()` form shows a `Seq Scan` on the same data; the job still deletes exactly the 20 stale rows). Existing phase-0 prune test unchanged and green.
* **Task 4, `cluster::bus`** (`src/cluster/bus.rs`): typed `Message` enum (`rf hl cq in hb`) with random `m`, `encode` (7,000-byte cap, `EncodeError::TooLarge`), `decode` (`Decoded::{Message, Unknown, Malformed}`; unknown `v`/`k` ignored and counted in `BusStats`), `Message::rf_chunks` (150 ids), `Bus::{Local(LocalBus), Postgres(PgBus)}` held by `AppState.bus` (`Local` for `single`, so direct hub calls stay), and the commit helper `Bus::transact(pool, body)` with `Notifier`: on SQLSTATE `54000` at commit the whole body is re-run once from `BEGIN` on the same connection with a disabled notifier, counted (`BusStats::full_queue_reruns`), logged `error`, and after the re-run commits the RE-18 flag is raised (generation counters `raised`/`announced`, so a re-run that commits during a flagged send is not cleared by it). Test-only hook `PgBus::set_test_hook` (`#[cfg(debug_assertions)]`, returns SQL run inside the notifying transaction; the deferred `54000`/`55P03` constraint trigger exists only in the test database). Tests: unit `every_payload_holds_only_v_k_m_and_ids` (round trip), `the_encoder_refuses_a_payload_over_the_cap`, `a_thousand_families_are_chunked_under_the_caps` (7 chunks, each <= 150 ids and <= 7,000 bytes), `unknown_versions_and_kinds_are_ignored_not_errors`, `the_flag_survives_a_send_that_started_before_a_later_rerun`; integration `the_commit_helper_reruns_once_without_notifications_on_54000` (commits on the re-run, body ran twice, re-run notifier disabled, nothing received, flag set, log line; disarmed: one run and the notification arrives; a statement error and a `55P03` at commit are returned unchanged and not re-run; a second failure of the re-run is returned), `rf_chunks_travel_through_the_notifier` (1,000 families over a real `LISTEN`), `the_local_bus_never_notifies_and_runs_the_body_once`.
* **Task 5, listener** (`src/cluster/runtime.rs`): `PgListener` on the session URL with the four TCP options as startup options (`application_name csl-api-listener-<id8>`); `try_recv` loop where `Ok(None)` and every `Err` are a loss (drop listener and pool, reconnect, report loss); `hb` decoded and recorded inline in the receive loop before any queue; bounded priority queue (`rf`) and FIFO queue (`hl cq in`, 4,096 entries) with `try_send`, overflow drops, captures `t_lost`, schedules catch-up and never reconnects; startup probe over the **main pool** (`Cluster::start`), `54000` on the probe logs `error` "notification queue full; startup probe skipped", starts, and a background probe repeats every `probe_retry` (60 s) until it passes. Tests: `terminating_the_listener_backend_reconnects_and_catches_up` (`pg_terminate_backend`, `Err` 57P01: new backend, catch-up run, no supervisor restart, still decoding), `the_startup_probe_fails_startup_when_it_does_not_arrive` (listener on another database), `a_full_queue_on_the_probe_does_not_stop_startup` (armed trigger: starts, logs, retries fail while armed, passes once disarmed), `an_overflow_runs_catch_up_keeps_the_connection_and_the_echo` (queue of 4, FIFO worker blocked, 40 `in`: overflow, `listener_sessions` stays 1, echoes keep arriving, catch-up after release), `messages_are_routed_priority_and_fifo_and_unknown_ones_are_counted` (FIFO order, an `rf` handled while an `in` handler is blocked, unknown `v`/`k` and garbage counted), `a_bad_session_url_fails_startup_without_echoing_it`.
* **Task 6, leader session, heartbeat, supervision, readiness**: one dedicated `PgConnection` (`csl-api-leader-<id8>`, TCP options, read back from `pg_settings`, `warn` on mismatch); every `hb_interval` the lease statement `SELECT clock_timestamp()` (as microseconds) then the `hb` in its own `BEGIN; SET LOCAL synchronous_commit = off; SET LOCAL lock_timeout = '1s'; SELECT pg_notify; COMMIT`, each with the 3 s client timeout; any SQL error of that transaction = failed send (`ROLLBACK`, loss, no close), connection failure / client timeout / lease error = close and reconnect (backoff capped at `hb_interval`, each interval while down counts as a failed send); `c` carried by the bus flag until a successful flagged send; `hb` with `c` from anyone (own included) schedules catch-up; echo watchdog (no echo within 10 s for a registered successful send = loss, listener dropped); every task supervised (exit or panic = restart + loss); minimal `api_instances` upsert (`echo_at`, `leader_pid`) every 15 s; readiness `ClusterStatus::ready()` used by `/health/ready` only when `AppState::install_cluster` was called (never in `single`): 503 only when condition 1 (own send ok, no echo for 15 s) and condition 2 (another instance's `echo_at` < 30 s old, read over the main pool, false on error) hold, otherwise 200 with `error` "cluster bus degraded" (throttled to one per 60 s), latch released only after an echo and a catch-up that started after the latest listener reconnect. Tests: `the_hb_is_its_own_non_durable_transaction_on_the_leader_session` (settings recorded inside the transaction are `off`/`1s` and do not leak), `a_failed_hb_send_schedules_catch_up_and_never_closes_the_session` (`54000` and `55P03`: same leader pid and session count, catch-up polls; then `pg_terminate_backend` on the leader session reconnects), `the_catch_up_flag_is_cleared_only_by_a_successful_flagged_send` (stays set after failed flagged sends; a re-run committing during an in-flight flagged send keeps it set; clears after the next), `another_instances_c_flag_runs_catch_up_here` (two instances, one database), `a_half_open_listener_is_detected_and_readiness_follows_the_echo` (TCP relay stops forwarding: loss detected within 3 s at test scale, `/health/ready` 503 while the other instance is healthy and own sends succeed, stays 503 after the echo returns until the held-back catch-up finishes, then 200), `without_a_healthy_peer_readiness_stays_200_and_logs_degraded` (also with a peer whose `echo_at` is stale), `a_panicking_listener_task_is_restarted_and_catches_up` (injected panic), `a_saturated_main_pool_does_not_affect_the_echo`, `building_states_starts_no_cluster_connections`.
* **Task 7, catch-up** (`runtime.rs` scheduling, `handlers.rs` steps): runs on the FIFO task (so live `in` never overtakes a replayed one), at most one run per `catch_up_interval` (5 s), a loss captures `t_lost` (earliest wins), start `S` read in database time before step 1, `t_lost` advances to `S` only after all steps succeed, a failed run restores its captured value, echoes move only the current `t_lost`; step 1 `ALIVE_FAMILIES_SQL` (fail-closed: missing/revoked/expired = close), step 2 `OUTBOX_WINDOW_SQL` (ids only, cutoff `t_lost - 60 s` bound as a parameter, processed set 10 min, then load only new rows and run `realtime::publish_inner`), step 3 `HIGHLIGHT_WINDOW_SQL` (`detected` and `delivered`, `bigint` ms bound `max(t_lost_ms - 60000, now_ms - 300000)`, users with a local socket); step 4 (engine feed) is phase 2. Handler database errors, failed `hb` sends and `hb` with `c` are losses. `Handlers` trait + `StateHandlers` also hold the `rf`/`hl`/`cq`/`in` handlers (fail-closed `rf`, owner from the row, `hl` 5 min and `cq` 10 min horizons, `in` 10 min horizon outside catch-up) so 1b only plugs producers in. Tests: `catch_up_closes_a_socket_whose_family_row_is_gone` (also: a forged `rf` for a live family closes nothing; `rf` for a revoked one closes via the priority queue), `an_outbox_row_committed_during_the_gap_is_processed_once` (real `persist_batch` + outbox row written test-side), `catch_up_delivers_detected_and_delivered_highlights_of_local_users` (delivered-elsewhere row delivered; 5 min horizon and a user without a socket respected), `a_live_in_for_an_old_outbox_row_is_ignored`, `handler_errors_during_an_outage_are_delivered_by_the_retry` (all handlers and steps failing while echoes keep arriving, then the retry delivers `hl` and `in` once each), `a_failed_catch_up_step_keeps_t_lost_and_the_captured_window`, `two_losses_within_the_interval_give_one_run`, `the_window_does_not_grow_while_hb_sends_fail`, `catch_up_step_2_as_sent_uses_the_created_at_index` (EXPLAIN of `OUTBOX_WINDOW_SQL` as sent with the cutoff bound, 20,020 rows, natural plan uses `realtime_outbox_created_idx`; the inline `clock_timestamp()` form does not), `catch_up_steps_1_and_3_as_sent_use_their_indexes` (`highlights_push_created_idx`, `token_families_pkey`).

### ADR ambiguities/defects (for Agent 01; the safe reading was implemented)
1. The startup probe has no kind in the ADR. Implemented as an `hb` with `n=0` and `i` = own instance id, matched by its random `m`.
2. The echo must be registered before `COMMIT` (the echo can arrive before the commit call returns). A found race: the first `hb` must wait (bounded by `connect_timeout`) until the listener is listening, otherwise with a long interval its echo is lost and no later `hb` follows.
3. After LISTEN is re-established a second loss is reported so catch-up covers the reconnect gap. Catch-up is not gated on the listener: it also polls while the listener is down.
4. Phase 1a writes a minimal `api_instances` row (`echo_at`, `leader_pid`) because readiness condition 2 needs it; the ADR places the upsert in Decision 7 / phase 2.
5. TCP settings are read back from `pg_settings` on the leader session (not `SHOW`). The listener cannot read back because `PgListener` has no query API.
6. While the leader session is down, each interval counts as a failed send; reconnect backoff is capped at `hb_interval`.
7. `telemetry_events.match_id` equals `IngestOutcome.event_matches` for the scripted test match. Task 10 must keep checking this for every event kind.
8. Open: a flagged `hb` delayed more than 55 s, `t_lost` versus the sender's first un-notified commit, is not resolved because the `hb` payload has no timestamp. Agent 01 or Agent 11 should decide.
9. The test hook is `cfg(debug_assertions)`, so `cargo test --release` does not compile the tests using it. A Cargo feature is the alternative.
10. `PgListener` needs a pool, so a private one-connection pool is used (`eager_reconnect(false)`).
11. The readiness latch is evaluated lazily on each `/health/ready` request, not by a timer.
12. The 503 body text is "cluster bus unavailable"; API.md may need a note.

### Files
Created: `services/api/src/cluster/{bus,handlers,runtime}.rs`, `services/api/tests/adr0018_phase1a.rs`.
Modified: `services/api/src/{cluster,state,app,hub,realtime,config,maintenance}.rs` (module wiring, `AppState.bus` + `install_cluster`, `/health/ready`, `Hub::local_families`, two visibility changes, `now()` prune consts), this report.

### Tests performed
* `cargo fmt --all --check`: clean. `cargo clippy --workspace --all-targets -- -D warnings`: clean.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:37689 cargo test -p csl-api`: every binary ok, 0 failed (new file: 29 passed in ~14 s; earlier full run 329 passed, 1 ignored doctest).
* `adr0018_phase1a` in a loop: 10 of 10 consecutive passes (29 tests, ~15 s each) after the first-`hb` fix; before that fix one flake in 6 runs (`two_losses_within_the_interval_give_one_run`, item 2), plus one load flake fixed by a 5 s `op_timeout` in the test config.
* `CSL_QA_E2E_DB=csl_qa_t289 CSL_QA_E2E_PORT=18789 tools/qa/e2e.sh --strict`: ok, findings reproduced 0.

### Outstanding issues
* Producers (`rf`, `cq`, `in`), ingest outbox writes and listener-outage `Goodbye` are phase 1b (tasks 8-10, 17). `serve` still refuses `CSL_CLUSTER_MODE=postgres`.
* Items 8 and 9 above are open decisions.

### Dependencies on other agents
* No new environment variable: `check-env-reference` needs nothing for T2.89 (the earlier T2.86 lines are still pending).
* Phase 2 (serve wiring): build `Cluster::start` with `ClusterConfig::from_config`, `StateHandlers::new(state)` and `AppState::install_cluster`, and remove the `check_startup` refusal.
* Agent 13: connection budget per instance is `CSL_DB_MAX_CONNECTIONS` + 2 (listener + leader session), plus the phase-0 guard connection.
* Agent 01: ADR amendments for the items above; note the 503 text in API.md.

### Recommended next steps
Phase 1b (tasks 8-10, 17: producers on `Bus::transact`, outbox writes, `Goodbye`), then phase 2 (election, fencing, step 4 of catch-up, full `api_instances` upsert).

## 2026-12-07 - T2.93 (ADR-0018 phase 1b: producers, outage Goodbye)

Scope: `services/api` only. No wire/contract change, no new environment variable, no infra change.

### Task -> code -> tests
| Task | Code | Tests (`tests/adr0018_phase1b.rs`) |
|---|---|---|
| 8 `rf` at every revocation site | `auth/mod.rs` (`revoke_family`, `revoke_user_families`), `auth/refresh.rs` (reuse branch; `Effect` applied after commit); direct `hub.revoke_families` after commit stays | logout on A closes B's socket and a forged `rf` closes nothing; `rf` for a missing row closes the socket (fail-closed); rolled-back revocation sends nothing; 400 families chunk 150/150/100 and the origin's sockets close with no listener; origin closes with its listener stopped; trigger-forced 54000 on all three sites commits and closes; handled-while-pool-failing closes by catch-up |
| 9 `cq` in the quarantine transaction | `verifier.rs` (`quarantine_tx`, `Cq` last in the body, local delivery only after commit and only in `single` mode); `hl`/`cq` handlers take the owner from the row (1a), horizons 300000/600000 ms | forged `hl` reaches only the owner and an old `hl` is ignored; quarantine on A notifies the owner on B; rolled-back quarantine sends nothing; trigger-forced 54000 commits |
| 10 ingest outbox row + `in` | `telemetry.rs` (`persist_batch` -> `transact_owned(persist_in)`, outbox row is the last statement, after the seq-guard row lock); `ingest()` skips the direct `realtime::publish_ingest` in `postgres` mode | golden sequence identical in `single` and `postgres`; concurrent batches get ascending outbox ids; repeated `in` processed once; trigger-forced 54000 commits the batch and the plugin gets its ack |
| 10 `event_matches` decision | migration `20261220100001_adr0018_outbox_event_matches.sql` (expand-only, nullable `uuid[]`); `cluster/handlers.rs` `fan_out` reads it by seq | `the_stored_match_id_equals_event_matches_for_every_kind`: the outbox column equals `IngestOutcome.event_matches` for every kind and match-resolution path; `adr0018_phase0` column pin updated |
| 17 listener outage `Goodbye{server_shutdown}` | `cluster/runtime.rs` (`outage_tick`, `outage_tick_at`, supervised `outage` task, `outage_goodbyes`), `Handlers::listener_outage`, `Hub::goodbye_all_keep_serving` | once per outage with a healthy peer (injected clock); the task does it by itself; none without a live peer; none when every listener is down; none when the DB is unreachable |
| R94-06 (lead addendum) | `cluster/txn.rs`, `cluster/bus.rs`: `Rf` chunked in `BusTx::send` and `Notifier::send`; `PgBus::send_on` logs error, counts (`encode_failures`), raises the RE-18 flag, returns `Ok` | `an_encoder_error_never_aborts_the_fact`: 1,000-id `rf` through `send` commits as 7 chunks; a 300-id `Rf` standalone is `Ok`, counted once, flag raised, nothing on the wire |
| single-mode invariance | all producers check `Bus::is_cluster`/`BusTx::enabled` | `single_mode_producers_send_no_notify_and_write_no_cluster_rows` covers logout, user-wide revoke, refresh reuse, quarantine and ingest |

### Files
Created: `services/api/src/cluster/txn.rs`, `services/api/migrations/20261220100001_adr0018_outbox_event_matches.sql`, `services/api/tests/adr0018_phase1b.rs`.
Modified: `src/auth/mod.rs`, `src/auth/refresh.rs`, `src/verifier.rs`, `src/telemetry.rs`, `src/hub.rs`, `src/cluster.rs`, `src/cluster/bus.rs`, `src/cluster/handlers.rs`, `src/cluster/runtime.rs`, `tests/adr0018_phase0.rs` (column pin), `tests/adr0018_phase1a.rs` (outbox helper reads the producer's row).
1a internals touched, minimally: `flag_raise` and `full_queue_reruns` became `pub(super)`; `send_on` encode handling; `Notifier::send` chunking; runtime gained `outage_after`/`outage_check`, `OutageState`, `outage_tick(_at)`, the `outage` task. R94-01..05 and 07..14 untouched.

### Tests performed
* `cargo fmt --all --check`: ok. `cargo clippy --workspace --all-targets -- -D warnings`: ok.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:37793 cargo test -p csl-api`: all suites ok (lib 78, phase0 11, phase1a 29, phase1b 23, auth 17, t28 6, telemetry_realtime 18, and the rest unchanged, 0 failed).
* `adr0018_phase1b` looped 6 times: 6 of 6 passes (23 tests, ~19.5 s each). Clocks are injected (`outage_tick_at`, test hook plus the deferred 54000 trigger); no real 30 s sleeps.
* `CSL_QA_E2E_DB=csl_qa_t293 CSL_QA_E2E_PORT=18793 tools/qa/e2e.sh --strict`: ok, findings reproduced 0.

### Ambiguities and decisions for Agent 01
* `Bus::transact` (`AsyncFnMut`) cannot be used inside axum handlers (rustc "Send is not general enough"); `Bus::transact_owned` with an owned `BusTx` has the same RE-9 policy. Consider amending the ADR text to name it.
* `rotate_refresh` early read-only returns (invalid/replayed token) now commit an empty transaction instead of rolling back; harmless, same observable result.
* `cq` has no direct local delivery in `postgres` mode, so after a 54000 re-run the clip owner learns from the clips list (the ADR gives `cq` no catch-up).
* `run_highlights` and direct `hl` delivery are unchanged until phase 2: in `postgres` mode every instance still feeds its own engine.
* Match ids: `telemetry_events.match_id` (pre-conflict lookup plus fix-up) is not provably equal to the resolved id, hence the `event_matches` column; the handler never reads the former.
* Outage rule is polled (1 s) rather than event-driven; `Goodbye` is sent once per outage and the instance keeps serving (hub not marked closing).

### Outstanding issues
* `serve` still refuses `CSL_CLUSTER_MODE=postgres` (phase 2).
* Intermediate commits: the handlers/hub/runtime commit follows the telemetry commit that depends on it at runtime only; the branch head is green.

### Dependencies on other agents
* None new: no `env.example` or infra lines are needed (the T2.86 lines remain pending).
* Agent 11: the phase-0/1a review is parallel; this task changed 1a internals only as listed above.

### Recommended next steps
Phase 2: serve wiring, election and fencing, `hl` delivery and `run_highlights` per instance, step 4 of catch-up.

## 2026-12-07 - T2.95 (fixes for the T2.94 review of ADR-0018 phase 0/1a)

Aligned with the T2.96 amendment (items 5-8, 11). `single` mode untouched, `serve` still refuses postgres, no wire/contract change, task 19 not started, R94-07/08/11/13/14-poll-docs untouched.

### Finding -> fix -> test
* **R94-01** (t_lost at handler failure): `dispatch` stores `t_lost` in the queued item (`Queued { item, t_lost_at_receipt }`); `handler_failed` calls `report_loss_at(Some(t))` (pending = min(pending, t, current)). `rf` uses the current value (step 1 has no window). `StateHandlers::with_catch_up_margin` lets tests scale the 60 s margin (no `ClusterConfig` field needed: the margin lives in the handlers). Tests: reviewer's `r94_01_a_handler_error_after_a_long_queue_wait_is_still_delivered` (65 s, un-ignored, assertions unchanged; plumbing only: scenario moved into a helper, wait predicate counts completed runs) and new `r94_01_scaled_...` (4 s queue, 1 s margin).
* **R94-02** (latch ignores condition 2): `ready()` evaluates `peer_healthy()` while latched too; no healthy peer releases the latch and answers 200. Test: reviewer's `r94_02_...` un-ignored, unchanged.
* **R94-03** (latch needs no pending loss): release = echo since latch, `catch_up_ok_gen >= reconnect_gen`, no fault; `pending_loss()` dropped. Test `r94_03_the_latch_releases_although_a_loss_is_always_pending` (flood of `report_loss`; with the old term it needs 11.8 s, now 1.4 s, so the test limit is 6 s).
* **R94-04** (failed reconnects report no loss): `SessionEnd::Failed` calls `report_loss()`. Finding while testing: sqlx's pool connect retries inside `connect_timeout`, so one failed attempt can take seconds; the watchdog therefore also reports a loss every period while the listener is down after having worked (`listener_sessions >= 2 && !listening()`). Test `r94_04_catch_up_keeps_polling_while_only_the_listener_is_down` (1 run in 3 s before, >= 6 now).
* **R94-05** (racy "run finished"): new `ClusterStatus::catch_up_completed()` (incremented with the `RunRecord`). The five predicates in `adr0018_phase1a.rs` (`catch_up_closes_a_socket...`, `an_outbox_row_committed_during_the_gap...`, `catch_up_delivers_detected_and_delivered_highlights...`, `handler_errors_during_an_outage...`, `two_losses_within_the_interval_give_one_run`) and the review test now count completed runs. `adr0018_phase1a`: 10 of 10 passes.
* **R94-09**: decoder accepts any `c >= 1`; unit test `the_decoder_accepts_any_catch_up_value_from_one`.
* **R94-10**: `sent` registrations cleared when LISTEN is (re-)established, before `listening` is set (inside the existing tests' behaviour; no dedicated test, covered by the loops).
* **R94-12**: the re-run now happens only if the body sent at least one notification (`Notifier::sent()`); the 54000 test asserts the same `pg_backend_pid()` in both runs, no flag after a failed re-run (fresh `Bus` so case 1's flag cannot mask it), and that a body that sent nothing is not re-run.
* **R94-14** (cheap, done): "cluster bus degraded" is logged by the watchdog (`log_degraded_if_due`), no longer by `ready()`; the existing degraded test waits for the log without polling readiness.

### Files
`services/api/src/cluster/{bus,runtime,handlers}.rs`, `services/api/tests/{adr0018_phase1a,adr0018_review_t294}.rs`. `txn.rs` needed no change.

### Tests performed
* `cargo fmt --all --check` ok; `cargo clippy --workspace --all-targets -- -D warnings` ok.
* `adr0018_phase1a` x10: 29 passed each (13.3-14.9 s). `adr0018_phase1b` x5: 23 passed each. `adr0018_review_t294` x5: 5 passed each (~66.7 s, dominated by the 65 s demo).
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:37795 cargo test -p csl-api` (own moto): all suites ok, 0 failed (lib 79, phase0 11, phase1a 29, phase1b 23, review 5).
* `CSL_QA_E2E_DB=csl_qa_t295 CSL_QA_E2E_PORT=18795 tools/qa/e2e.sh --strict`: ok.

### Outstanding / dependencies / next
* Not done: R94-07 (phase 2), R94-08, R94-11, R94-13. Agent 13: Caddy `health_uri` must be `/health/ready` for N > 1.
* Next: phase 2 (serve wiring, election, fencing, task 19).

## 2026-12-07 - T2.98 (R97-01 blocker, R97-02, R97-06, R97-07 log)

### Done
* **R97-01**: `BusTx` now tracks `open` (true from before the raw `BEGIN` until a `COMMIT`/`ROLLBACK` is known to have ended the transaction). `Drop for BusTx` calls `close_on_drop()` on the connection while `open`, so a connection is never pooled inside a transaction: cancellation at any await point (body, `BEGIN`, `COMMIT`, `ROLLBACK`, the 54000 re-run), a panic, an aborted task, a body error whose `ROLLBACK` failed, and a `COMMIT` that failed with a non-server error (unknown outcome) all close it; the server rolls back when the session ends. A commit failing with a server (`Database`) error counts as ended (the 54000 case), so the re-run still reuses the same `PoolConnection` (same backend; R94-12 test unchanged). Chose the guard over `pool.begin()` because a `Transaction<'static>` cannot hand its connection back for the same-backend re-run.
* **R97-02**: `BusTx` counts sends; `transact_owned` re-runs a commit-time 54000 only if the body sent (`sent > 0`).
* **R97-06**: `PgBus::send_on` returns `Ok(false)` on an encode error and no longer raises the RE-18 flag itself. `BusTx`, `Notifier` (`transact`), `send_standalone` and the `hb` sender raise it only after their COMMIT succeeded. No test: no message can exceed the cap today (150-id chunks), so the path is unreachable (as the review said).
* **R97-07 (log)**: `quarantine_from` logs `delivery = "bus"` in postgres mode, `notified_sockets` only in single mode.
* **Audit**: the only other raw `BEGIN`/`COMMIT`/`ROLLBACK` via `execute` in services/api/src is `cluster/runtime.rs::send_hb`, on a dedicated (non-pooled) listener-side `PgConnection` under `timed()`; a timeout or I/O error is `HbError::Fatal` (connection discarded), a server error is rolled back explicitly. Not the same bug; unchanged. `crates/csl-localdb`: none.

### Test notes
* Un-ignored `r97_01_*` (both) and `r97_02_*` in `adr0018_review_t297.rs`; the requirement assertions are unchanged. **One probe fix:** the first test's "next borrower" probe ran `xact_start < statement_timestamp()` inside a fresh `pool.begin()` over the extended protocol, which is true for any healthy fresh transaction (and also in autocommit, since Parse/Bind/Execute set different statement timestamps), so it could never pass. It now runs in autocommit via `sqlx::raw_sql` (simple protocol); the assertion text and the `v2 == 0` check are unchanged.
* New `services/api/tests/adr0018_t298.rs`: after a cancelled body / body error / panic / aborted task the next pooled connection (1-connection pool) is not in a transaction and the row is lockable, in single and postgres mode; cancellation during the 54000 re-run; a body that did send is still re-run once. All 3 fail against the previous `txn.rs`.

### Results
* fmt ok; `cargo clippy --workspace --all-targets -- -D warnings` ok.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5198 cargo test -p csl-api` (own moto): every suite ok, 0 failed.
* Loops: `adr0018_review_t297` x5: 4 passed each; `adr0018_t298` x5: 3 passed each; `adr0018_phase1b` x5: 23 passed each; `adr0018_phase1a` x3: 29 passed (runs 1-2 captured, run 3 exit 0 with no failure).
* `CSL_QA_E2E_DB=csl_qa_t298 CSL_QA_E2E_PORT=18798 tools/qa/e2e.sh --strict`: "findings reproduced: 0", ok.

### Outstanding / dependencies / next
No cross-agent request. Tasks 20/21 (phase 2/3) not touched.

## 2026-12-07 - T2.100 (ADR-0018 phase 2a: leader session, election, lease, fencing, task 20)

### Done (task -> code -> tests)
* **Task 11 (leader, election)** -> `services/api/src/cluster/leader.rs` (new: `Role`, `Roles`, `LeaderError`, `try_lock`, fenced statements) and `cluster/runtime.rs` (`leader_task` / `leader_session` / `leader_tick`: dedicated `PgConnection`, never reconnected while leading, `pg_try_advisory_lock` per role, never retried on a session, `leader_closed` = `pg_advisory_unlock_all` then close, `demote_all` demotes first then closes) -> `tests/adr0018_phase2a.rs`: two electors, kill of the leader session (within 40 s), unlock_all / graceful handover, TCP mismatch warn.
* **Task 12 (lease, squatter)** -> 5 s / 3 s `hb`, lease check `< lease_max_age` (8 s, monotonic) before every leader action (`check_lease`), squatter query joined to `pg_stat_activity` and `api_instances`, filtered to the current database (T2.87) -> tests: stalled lease demotes, squatter logged (other DB not), 55P03 / 54000 in `hb` keep roles, `hb` client timeout demotes and reconnects.
* **Task 13 (fenced writes)** -> `fenced_snapshots`, `fenced_stats`, `fenced_highlight` (`INSERT ... SELECT ... WHERE <pg_locks pid = pg_backend_pid() ownership predicate> ON CONFLICT`); a 0-row snapshot/stats write demotes; a `54000` at the highlight commit re-runs without `hl`, raises RE-18 and keeps the role -> tests: non-holder writes 0 rows (new and existing key), terminated session writes nothing, lost lock gives `Fenced` + demote, highlight once and 54000 re-run, leader writes.
* **R94-07** -> `cluster::start_guard` returns `Some` only in `single` mode; in `postgres` mode no guard and the CSLSINGL check runs read-only on the leader session every 60 s (`single_instance_live`). Budget pool + 2 -> tests: no-guard / connection budget, two postgres instances never log the CSLSINGL error, single guard holds the roles.
* **Task 20 (T2.99)** -> `ready_at` / `outage_tick_at` rewritten: condition 1(a) own send ok and no echo in window, 1(b) listener down > `listener_down_window` (15 s); condition 2 = `condition2()` (peer `echo_at` fresh AND >= `peer_echo_lead` (10 s) later than the own in-memory echo, bound parameter); outage begins when condition 1 first holds and ends only on an own echo; `Goodbye` once per outage after `goodbye_after_unready` (15 s) of 503 at every poll while the main pool answers -> tests in phase2a (endpoint cut, half-open listener with leader session down, cut for all / staggered, reconnect without an echo, only leader session down, hanging session with healthy listener, `condition2` over generated sets) and the adapted phase1a/1b/t294/t297.
* **T2.87 item 7** -> `leader::TCP_OPTIONS` (four keepalive / user_timeout settings) set on the `single` guard and the leader session, read back with `SHOW`, mismatch warns (`tcp_warnings`).
* **Race fix**: `unechoed_since` is set after a successful send only if the registration is still pending (the echo can beat the post-COMMIT code).
* **Config**: `outage_after` replaced by `goodbye_after_unready`; new `peer_echo_lead`, `listener_down_window`, `lease_max_age`, `single_check_interval`, `squatter_interval`, `squatter_grace`, `instance_live`, plus debug-only `leader_after_connect_sql` / `GuardConfig::after_connect_sql`.

### Phase 2b plug points
`ClusterStatus::subscribe_roles()` / `holds()`, `check_lease(role)`, `fenced_snapshots`, `fenced_stats`, `fenced_highlight`, `HighlightRow::from_highlight`, `Role::key` (CSLLDENG / CSLLDMNT). `Roles` already carries engine and maintenance; nothing acquires work for them yet. `api_instances.roles` / `maintenance_since` are not written (2b).

### ADR ambiguities (safe reading taken; for Agent 01)
1. Detecting a half-open listener while the leader session is down needs an `hb` over the main pool (`pool_hb`); the task-20 relay test requires it.
2. With the tightened condition 2 the latch's catch-up gate is moot: the latch releases when the own echo returns (condition 2 turns false); the latch never overrides condition 2 (phase1a half-open test now expects 200 after the first echo).
3. The highlight transaction cannot use `BusTx` (pool connection); its policy is re-implemented on the leader connection inside the session loop; a 0-row insert is told apart by a second ownership query.
4. Strict "any error demotes" also covers data errors of the highlight insert: a poison row could cause demote flapping. Suggest narrowing to connection/lock-loss errors.
5. Squatter check uses a grace period (`squatter_grace` 10 s) and an immediate instance-row upsert on a new leader pid (`instance_wake`) to avoid false positives; `instance_live` 45 s.
6. Condition 1(b) clock is eager (set when the listener stops, cleared on LISTEN).
7. `peer_healthy` is bounded by `op_timeout`.
8. TCP read-back uses `SHOW` on the guard and the leader session.
9. Fencing choice: pg_locks predicate rather than an epoch row.
10. `serve` still refuses postgres mode, so "no guard" is tested through `start_guard` plus `pg_stat_activity`.
11. sqlx note: `raw_sql(..).execute(&mut *conn)` in the spawned leader task trips rustc "Executor not general enough"; `sqlx::query` is used.

### Test notes
* Each test uses a fresh database (advisory locks are per DB), a pausable TCP relay for half-open cases, and debug-only hooks (`test_advance_clock`, `test_drop_echoes`, `test_leader_sql`, after_connect SQL); no wall-clock sleeps across the 15 s windows.
* Fixed a flake in phase1a (`the_hb_is_its_own_non_durable_transaction...`: pool-hb probe fired at startup; now requires the leader to be down >= 2 x hb_interval) and a timing bug in phase1b (`the_outage_task_sends_the_goodbye_by_itself`: `t` taken after the cut).

### Results
* fmt ok; `cargo clippy --workspace --all-targets -- -D warnings` ok.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5231 cargo test -p csl-api` (own moto): every suite ok, 0 failed (82 unit; phase0 11; phase1a 29; phase1b 23; phase2a 23; t294 5; t297 4; t298 3).
* Loops: `adr0018_phase2a` x5: 23 passed each; `adr0018_phase1b` x3: 23 passed each; `adr0018_phase1a` x3: 29 passed each.
* `CSL_QA_E2E_DB=csl_qa_t2100 CSL_QA_E2E_PORT=18800 tools/qa/e2e.sh --strict`: "findings reproduced: 0", exit 0.

### Outstanding / dependencies / next
Not done (out of scope): tasks 14, 15, 16, 19, 21; the `serve` postgres refusal remains. No cross-agent change requests beyond the ADR points above (Agent 01 to rule on 1-4). Agent 13: Caddy `health_uri` must be `/health/ready` for N > 1. Next: phase 2b (engine and maintenance roles on top of the plug points).

## 2026-12-07 - T2.104 (step 1: merge, tasks 15/16/19/21, verification)

* Merged main; delivered tasks 15, 16, 19 and 21 (21: delivered-here set for highlight pushes in the `hl` handler and catch-up step 3, commit `029493e`). Merge commit `f590229`.
* Verification (step 1 portion, repeated at the end of step 2): `cargo test -p csl-contracts` 59 passed; `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5342 cargo test -p csl-api` every suite ok, 0 failed (own moto, stopped afterwards); `CSL_QA_E2E_DB=csl_qa_t2104 CSL_QA_E2E_PORT=18804 tools/qa/e2e.sh --strict`: "findings reproduced: 0", ok.

## 2026-12-07 - T2.104 (step 2: review fixes, rulings 1-4, engine leader, serve in postgres mode)

### Tasks completed
* (a) R102-01 demotion on every exit path (`DemoteOnDrop` guard, also on panic; restarted task competes again), R102-02 tick priority over fenced writes, R102-03 no re-acquire after demotion in the same tick, R102-06 lease statement checks pid and each held role in `pg_locks`. Demo tests in `adr0018_review_t2102.rs` un-ignored.
* (b) T2.103 rulings: pool hb is non-durable RE-19 form, never `c`, once per interval (R102-04); latch catch-up gate removed and R102-11 tautology fixed in `adr0018_phase2a.rs`; highlight transaction re-run only on commit-time 54000 after `hl` (R102-05); fenced-statement row errors (class 22/23/54) rolled back, skipped, logged with ids and SQLSTATE only, counted as `fenced_row_errors`, snapshot batch retried row by row, demote-once backstop (10 min, <= 1,024 keys); R102-08 TCP options applied with `SET` after connect.
* (c) Engine leader fed from `realtime_outbox` (`cluster/engine.rs`, `EngineDriver`); passive `EngineSink` in postgres mode; no snapshot/stats write over the pool in postgres mode (SS12 item 5); fenced flush before `Cluster::shutdown` (`ClusterRuntime::shutdown`).
* (d) `serve` postgres refusal lifted (memory-store refusal kept); `Cluster::start` wired in `serve_api`; e2e test of the real `serve` path (two `csl-api` processes: one engine leader, one maintenance leader, no guard connection, readiness 200 on both, revocation on A closes the socket on B). Deploy files left at "exactly ONE machine".

### Files
Created: `services/api/src/cluster/engine.rs`, `services/api/tests/adr0018_phase2b_fenced.rs`, `adr0018_phase2b_engine.rs`, `adr0018_phase2b_serve.rs`.
Modified: `services/api/src/cluster.rs`, `cluster/runtime.rs`, `cluster/leader.rs`, `cluster/handlers.rs`, `highlights.rs`, `state.rs`, `telemetry.rs`, `main.rs`; tests `adr0018_review_t2102.rs`, `adr0018_phase2a.rs`, `adr0018_phase2b.rs` (ppm assert relaxed to < 100_000: the notification queue is server-wide), `cli.rs` (postgres no longer refused).

### Tests
* fmt ok; `cargo clippy --workspace --all-targets -- -D warnings` ok; `cargo test -p csl-contracts` 59 passed.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5342 cargo test -p csl-api`: all suites ok, 0 failed (cli 6, phase1a 29, phase2a 24, phase2b 19, fenced 8, engine 6, serve 1, review_t2102 7).
* e2e strict: "findings reproduced: 0".
* Loops x5 per touched file, all green: phase1a 29, phase2a 24, phase2b 19, phase2b_fenced 8, phase2b_engine 6, phase2b_serve 1, review_t2102 7.
* New tests verified to fail without their fix: latch gate test (gate restored), engine restore-counter test (replay exclusion removed).

### Outstanding
* Deploy files must stay at "exactly ONE machine" until the lead approves; multi-instance rollout is not enabled by this change.

### Dependencies on other agents
* Agent 13 (infra/deploy docs): text saying postgres mode is "not implemented yet" is now stale; update when the lead releases multi-instance.

### Next steps
Lead review of the engine leader; then plan multi-instance rollout and BENCHMARKS measurements (none claimed here).

### ADR ambiguities for Agent 01 (safe reading taken)
1. Pool hb is gated to 2 x interval of leader-down before it is sent.
2. Restore for servers with no snapshot starts the outbox watermark at 0.
3. Row-error handling extends to snapshot, stats and commit-stage errors (skipped, counted, backstop demotion).
4. The ppm notification queue measure is server-wide, not per database.
5. Catch-up of the engine runs after step 3 of `run_catch_up`.
6. Stats row (`engine_stats_snapshots`) refresh cadence: leader writes every 5 s, non-leaders read cached.

## 2026-12-07 - T2.107

Fixes for the Agent 11 review T2.105 (`docs/reviews/review-2026-12-07-adr0018-phase2b.md`).
Commits `api: fix R105-0x ...` (one per item).

### Tasks completed
* **R105-01 (blocker)**: `inject_leader_panic` initialiser gated with `#[cfg(debug_assertions)]`.
  Audit of every `debug_assertions`/`inject_`/test hook in `services/api/src`: all other use sites
  were already gated; `OpOutput::Done` (built only by the debug-only `TestSql`) got
  `cfg_attr(not(debug_assertions), allow(dead_code))`. The integration test targets that drive the
  hooks (`adr0018_phase0, 1a, 1b, 2a, 2b, 2b_fenced, review_t2102`) are now `#![cfg(debug_assertions)]`
  so `cargo check --release -p csl-api --all-targets` is clean. R105-01 demo un-ignored. R94-13
  (dedicated feature with `compile_error!`) NOT done: kept `cfg(debug_assertions)`; it would touch
  every test file's invocation (needs `--features`), so it is left for a decision.
* **R105-02**: `seqguard::check_and_record_batch` takes `pg_advisory_xact_lock(hashtext('CSLSRV'),
  hashtext(server_id))` first (transaction-scoped, per server). It is taken in both modes (one cheap
  statement in `single`, no behaviour change) because the demo, and every caller, goes through the
  guard. Demo un-ignored.
* **R105-03**: `snapshots_op` reports skipped server ids (`OpOutput::SnapshotsPartial`, new
  `ClusterStatus::fenced_snapshots_skipped`; `fenced_snapshots` unchanged), the driver `mark_dirty`s
  them. Demo un-ignored.
* **R105-04**: the tenure task is wrapped in an abort-on-drop guard, so aborting the leader loop on a
  timed-out `EngineDriver::shutdown` aborts it. `EngineDriver` holds only the `PgPool`, not
  `AppState`. `AppState.cluster`/`engine` are `RwLock<Option<Arc<..>>>` (accessors return owned
  `Option<Arc<..>>`) with `uninstall_cluster()`, called by `ClusterRuntime::shutdown`: the
  `AppState -> ClusterStatus -> StateHandlers -> AppState` cycle is broken. R94-08: `Cluster::shutdown`
  aborts a task that misses the 6 s wait; `probe_task`'s probe is stop-aware. New test
  `tests/adr0018_t2107.rs`: runtime metrics `num_alive_tasks` back to baseline and `Weak`
  `ClusterStatus`/`EngineDriver` dead after `ClusterRuntime::shutdown` (verified to fail with the
  uninstall removed).
* **R105-05/06**: serve e2e now asserts pool connections 1..=3 per instance (pool's connections named
  through `PGAPPNAME`) plus 4 dedicated, readiness 200 on both, recovery (roles re-elected, ready 200)
  after both leader sessions are `pg_terminate_backend`ed, and an orderly teardown on SIGTERM
  (A's `api_instances` row deleted, handover under 20 s); a kill leaves the row. Engine failover
  test uses `snapshot_every = 1 h` (only the final flush can write the row; asserted 0 rows before the
  stop). Stats-row test: every read showing counters asserts age >= delay (no "if fast enough"); the
  post-failover read asserts 0 unconditionally. ppm assertion brackets the reported value between
  `pg_notification_queue_usage()` readings before/after the request (rounded up).
* **R105-11 (cheap ones)**: restore/tenure loop backoff 1 s doubling to 60 s (reset after a 60 s-long
  tenure or a lost role); `cluster_health_or_omit` (warn log, `cluster` omitted) in both storage
  routes; delivery-path prune of the delivered set throttled to min(ttl/4, 10 s)
  (`prune_delivered_at` itself unchanged for tests).
* **README** `CSL_CLUSTER_MODE` row and operations note updated (postgres starts, >1 instance
  unsupported until phase 3, budget pool+1 single / pool+2 postgres).

### Tests and results
* `cargo fmt --all --check` ok; `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo clippy --release -p csl-api -- -D warnings` clean; `cargo check --release -p csl-api
  --all-targets` clean; `cargo build --release -p csl-api` ok.
* `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=<own moto> cargo test -p csl-api`: 183 passed, 0 ignored in
  the final runs. In one of four full runs
  `adr0018_phase2b_fenced::a_class_23_error_of_the_highlight_insert_is_skipped_logged_and_counted`
  failed at `.expect("one error line")` (log capture via a thread-default tracing subscriber; 
  likely the known callsite-interest race between parallel tests in one process, not touched by this
  work); it passed in all 5 isolated loops and the other runs.
* Loops 5x: `adr0018_review_t2105`, `adr0018_phase2b`, `_fenced`, `_engine`, `_serve`,
  `adr0018_t2107`: all passed every time.
* `CSL_QA_E2E_DB=csl_qa_t2107 CSL_QA_E2E_PORT=18807 tools/qa/e2e.sh --strict`: "findings reproduced:
  0", ok, 1 passed.

### Outstanding issues
* R105-07..10 not done (ADR wording for Agent 01 / nits). R94-13 feature not done (see above).
* The flaky log-capture assertion above (suggest asserting on the `fenced_row_errors` counter or a
  global subscriber).
* No dedicated test for the restore backoff or for the `cluster_health` omission (hard to provoke
  without a hook); the serve e2e does not drive an `in` into B's engine end to end.
* `/health/ready` does not go 503 when only the leader session dies (not required by the ADR text
  I checked); the serve test therefore asserts recovery, not a 503.

### Dependencies on other agents
* Agent 13: add `cargo check --release --locked -p csl-api --all-targets` to the `rust-linux` CI job
  (or build the image). Lead: add the same to the CLAUDE.md verification list.
* Agent 01: ADR wording for R105-07 and R105-10; note that `single` mode now also takes the
  per-server advisory transaction lock in the seq guard.

### Recommended next steps
Phase 3 review items R105-07..09; decide R94-13.

## 2026-12-07 - T2.109 (deterministic log assertion, fenced row-error test)

Cause: `a_class_23_error_of_the_highlight_insert_is_skipped_logged_and_counted` captured logs with a
thread-default subscriber (`set_default`). With parallel tests in the binary, per-callsite interest
caching (computed against whichever dispatchers exist at first registration) can leave the callsite
disabled for a later thread-default subscriber, so the line was occasionally missing.

Fix (`services/api/tests/adr0018_phase2b_fenced.rs`): added `global_logs()`, a process-wide capture
(global default subscriber installed once via `OnceLock`), so the callsite is always enabled. The test
selects its line by `"highlight insert rejected"` plus its unique row id (the buffer is shared with
parallel tests), still asserts server id and `23503` on that line, and the no-title / no-owner-id
check still runs over the whole captured text. The counter and role assertions are unchanged.

Other ADR-0018 files (`phase0`, `phase1a`, `phase2a`, `phase2b`, and the two other tests in the
fenced file) use the same `set_default` pattern. They were not changed: they contain absence
assertions and a buffer `clear()` that a shared global buffer would make cross-test dependent, and
none has flaked. Recommended if one does: same `global_logs()` approach keyed on a unique field.

Verification: fmt and clippy (workspace, all targets, -D warnings) clean; `--test
adr0018_phase2b_fenced` 10/10 runs ok (8 passed each); full-run results below.
Full `CSL_REQUIRE_S3=1 cargo test -p csl-api` x2 (own moto): 444 passed, 0 failed, 40 binaries, both runs.

## 2026-12-07 — T2.113 (R105-08, R102-10, ADR-0018 docs alignment)

**Completed**
* R105-08: `check_lease` now bumps `demote_tx` before `demote_all`. A tick between the two steps
  either still sees the roles held (no election) or, once they are cleared, already sees
  `has_changed` and aborts its election. Debug-only hook `test_pause_check_lease` (field
  `check_lease_pause`, pause point `check_lease_pause_point`, every use site under
  `cfg(debug_assertions)`) pauses between the two steps. Test
  `r105_08_no_reacquisition_between_the_signal_and_the_demotion` (slow `hb` so an election is in
  flight; asserts `role_acquisitions` unchanged when the new session starts). I did not run the old
  ordering against the new test (the hook sits after the bump, so it does not apply to it).
* R102-10: fixed. While the leader task connects and during the bounded wait for the listener in
  session setup, queued fenced writes are answered at once with `NotLeader("any (no leader
  session)")` (`reject_op`); the backoff phase already did this. Not covered: the few short
  statements (pid, `SET`/`SHOW`) of session setup, which are bounded by `op_timeout`. Test
  `r102_10_a_write_during_session_setup_fails_fast` (a TCP socket that accepts and never
  answers; answer < 1 s with `connect_timeout` 4 s).
* Docs (separate commit, comments/README only): `services/api/README.md`, `src/hub.rs`,
  `src/ratelimit.rs`, `src/realtime.rs`, `src/verifier.rs`, `src/admin.rs` aligned with API.md §1
  "Deployment modes" and ADR-0018 (bus in postgres mode, per-instance limiter and caps, stats
  60-75 s single / 60-85 s postgres, panics and `ignored_*` counters per mode, exactly one instance
  until phase 3). No `F-08d` references remain outside `cluster.rs` (its own ADR-0018 header).

**Files**: `services/api/src/cluster/runtime.rs`, `services/api/tests/adr0018_review_t2102.rs`,
the doc files above.

**Tests** (PG16, own moto on :5187, stopped afterwards): `cargo fmt --all --check` clean;
`cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo check --release --locked -p
csl-api --all-targets` ok; `CSL_REQUIRE_S3=1 CSL_S3_TEST_ENDPOINT=... cargo test -p csl-api` all
pass; `adr0018_phase2a` + `adr0018_review_t2102` looped 5x, all pass (t2102: 9 passed each).

**Outstanding**: none for these items. **Dependencies on other agents**: none.
