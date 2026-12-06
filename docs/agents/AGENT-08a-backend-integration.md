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
