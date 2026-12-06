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
