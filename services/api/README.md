# csl-api — CSL Capture backend

axum 0.8 + sqlx (PostgreSQL 16). Authenticates players with Steam OpenID 2.0, stores clip
metadata, orchestrates R2 multipart uploads (the desktop only ever sees presigned URLs),
ingests HMAC-signed tournament telemetry, pushes highlights over WebSocket and serves the
staff dashboard API. Endpoint list: `API.md`; wire types: `crates/csl-contracts`.

## Run locally

```bash
pg_ctlcluster 16 main start            # or any PostgreSQL 16
createdb -h 127.0.0.1 -U postgres csl_dev

export CSL_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/csl_dev
export CSL_PUBLIC_BASE_URL=http://localhost:8080            # https required except localhost
export CSL_SECRET_KEY=$(openssl rand -hex 32)               # 32 bytes; keep it stable!
export CSL_BIND_ADDR=127.0.0.1:8080
export CSL_BOOTSTRAP_ADMIN_STEAM_IDS=76561198000000001      # first admin (your SteamID64)

# Object storage. Production: CSL_R2_* (see below). Local dev without R2:
export CSL_DEV_MEMORY_STORE=1
cargo run -p csl-api --features dev-memory-store
```

**Object storage** is `csl_storage::R2Store` (Cloudflare R2 over the S3 API) built from
`CSL_R2_*` by `build_store()` in `src/main.rs`. Production mode (the default) refuses to start
unless the configuration is complete and names every missing variable. The in-memory store
exists only in `--features dev-memory-store` builds and only with `CSL_DEV_MEMORY_STORE=1`
(never enable it in release builds). The library (`csl_api::serve`) accepts any store that
implements `csl_api::store::Store` (`csl_api::impl_dyn_store!(MyStore)` for an `ObjectStore`).

```bash
csl-api              # = csl-api serve
csl-api migrate      # apply embedded migrations and exit (needs only CSL_DATABASE_URL)
csl-api recheck-file-audio [LIMIT]   # F-67: mark up to LIMIT (500) verified clips without a file audio check for a re-check by the running verifier; repeat until "0 eligible clip(s) not yet marked"
csl-api --version
```

Migrations run automatically at start by default (`CSL_AUTO_MIGRATE=true`; forward-only,
embedded in the binary). With `CSL_AUTO_MIGRATE=false` the server refuses to start while
migrations are pending: run `csl-api migrate` as a separate job first (needed once there is more
than one instance). `/health` is liveness, `/health/ready` checks the database.

Sign in from a terminal: `POST /v1/auth/device`, open `verification_url` in a browser, confirm
the code, sign in with Steam, then poll `POST /v1/auth/device/token`. The admin dashboard uses
the same device flow.

## Environment variables

| Variable | Required | Default | Meaning |
|---|---|---|---|
| `CSL_DATABASE_URL` | yes | – | PostgreSQL URL |
| `CSL_PUBLIC_BASE_URL` | yes | – | External base URL, no path; builds the OpenID `return_to`/`realm` and the device `verification_url`. `https` required unless host is localhost |
| `CSL_SECRET_KEY` | yes | – | 32 bytes (64 hex chars or base64): encrypts game-server HMAC secrets at rest (XChaCha20-Poly1305). Losing it invalidates every registered server secret |
| `CSL_BIND_ADDR` | no | `0.0.0.0:8080` | Listen address |
| `CSL_DB_MAX_CONNECTIONS` | no | 20 | Pool size (M-1: raised from 10 for end-of-match upload bursts) |
| `CSL_ADMIN_ORIGINS` | no | none | Comma separated CORS origins for the admin SPA (no origin allowed when unset) |
| `CSL_STEAM_API_KEY` | no | – | Enables display name/avatar lookup (Steam Web API). Login works without it |
| `CSL_STEAM_OPENID_ENDPOINT` | no | `https://steamcommunity.com/openid/login` | Override (tests / mock only) |
| `CSL_STEAM_API_BASE_URL` | no | `https://api.steampowered.com` | Override (tests / mock only) |
| `CSL_BOOTSTRAP_ADMIN_STEAM_IDS` | no | none | Comma separated SteamID64s granted `admin` on login |
| `CSL_R2_ACCESS_KEY_ID`, `CSL_R2_SECRET_ACCESS_KEY`, `CSL_R2_BUCKET` | yes (production) | – | R2 API credentials and bucket |
| `CSL_R2_ENDPOINT` or `CSL_R2_ACCOUNT_ID` | one of them | endpoint derived from the account id: `https://<id>.r2.cloudflarestorage.com` | S3 endpoint (`http://` only for localhost emulators) |
| `CSL_R2_REGION` / `CSL_R2_PATH_STYLE` | no | `auto` / `true` | As emitted by `terraform output backend_env` |
| `CSL_ADMIN_DIR` | no | unset (no SPA) | Built admin SPA (`apps/admin/dist`), served under `/admin` with CSP + `frame-ancestors 'none'`; ignored (with a warning) unless it contains `index.html` |
| `CSL_AUTO_MIGRATE` | no | `true` | Apply migrations at start; `false` = fail while any are pending |
| `CSL_CLUSTER_MODE` | no | `single` | ADR-0018: `single` (exactly one instance, today's behaviour) or `postgres` (ADR-0018 phase 2: bus, leader election, engine and maintenance leaders; **more than one instance is unsupported until phase 3**). Connection budget per instance: pool (`CSL_DB_MAX_CONNECTIONS`) + 1 in `single` (guard), pool + 2 in `postgres` (listener + leader session, no guard); size PostgreSQL `max_connections` accordingly. See "Operations notes". Any other value, `postgres` with the dev memory store, `postgres` without a usable session URL, and `postgres` with `CSL_WS_REVALIDATE_S` above 60 are startup errors |
| `CSL_DATABASE_SESSION_URL` | no | `CSL_DATABASE_URL` | ADR-0018: PostgreSQL URL for the dedicated session connections (the guard lock now; later the listener and the leader session). Must be a direct connection or a session-mode pooler, never a transaction-mode pooler (`LISTEN` and session advisory locks do not work through one). Must parse in either mode; the value is never echoed in an error |
| `CSL_HIGHLIGHT_TICK_MS` | no | 500 | Highlight engine `tick(now)` period (100..=5000; AGENT-04: 250..=1000) |
| `CSL_HIGHLIGHT_SNAPSHOT_S` | no | 5 | Interval for persisting dirty highlight-engine snapshots |
| `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` | no | 600000 | F-34: the highlight engine ignores events older than this at receive time (60000..=259200000, i.e. 1 min..72 h; also applied to restored snapshots). Drops are logged at warn and counted in `ignored_stale` (`GET /v1/admin/stats/telemetry`) |
| `CSL_TRUST_PROXY` | no | false | Use the last `X-Forwarded-For` entry as client IP (only behind your own proxy) |
| `CSL_ACCESS_TTL_S` / `CSL_REFRESH_TTL_S` | no | 900 / 5184000 | Token lifetimes (15 min / 60 days) |
| `CSL_REFRESH_GRACE_S` | no | 0 | ADR-0017 refresh retry window G: `0` (off, the default; a replayed refresh token revokes its family) or `30..=120` and below `CSL_ACCESS_TTL_S` (recommended 60). Inside G, a refresh token that was just rotated gets the **same** pair again (lost response) when the client IP bucket (IPv4 /32, IPv6 /64) is the first caller's, the successor and its access token are unused, and the window was not used on the previous rotation. **Turn it on only after the deployment's client-IP resolution was verified** (an audit row shows the operator's real public IP; see the runbook). The derivation key is memory-only: a restart or another instance makes a retry reuse (`key_unavailable`), as without the window |
| `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP` | no | false | Arm the window for private/loopback/CGNAT client addresses too. Tests and LAN deployments only (`warn!` at startup); production leaves it off |
| `CSL_MAX_CLIP_BYTES` | no | 4 GiB | Max clip size |
| `CSL_USER_QUOTA_BYTES` | no | 50 GiB | Per-user storage quota (uploaded + in-flight) |
| `CSL_PART_SIZE_BYTES` | no | 16 MiB | Preferred multipart part size (5 MiB..=5 GiB, rounded up to whole MiB; raised automatically to stay <= 10 000 parts) |
| `CSL_PRESIGN_TTL_S` | no | 900 | Presigned PUT lifetime (1..=900) |
| `CSL_RL_AUTH_IP_PER_MIN` | no | 60 | Per-IP limit on public auth endpoints |
| `CSL_RL_DEVICE_POLL_IP_PER_MIN` | no | 600 | Per-IP limit on device-flow polling (`POST /v1/auth/device/poll`; T2.80: now actually read, it was documented but hard-coded) |
| `CSL_RL_PRESIGN_USER_PER_MIN` | no | 120 | Per-user limit on part presigning |
| `CSL_RL_MONITOR_PER_MIN` | no | 30 | Requests per minute per monitoring credential on `/v1/monitor/*` (ADR-0016; per process, like every limit). Over it: `429` with `Retry-After` |
| `CSL_TLS_TERMINATED_UPSTREAM` | no | `false` | TLS ends at a proxy/edge in front of the API: send `Strict-Transport-Security: max-age=31536000; includeSubDomains` on every response. Leave off for plain-HTTP deployments |
| `CSL_UPLOAD_INFLIGHT_MAX_BYTES` | no | 256 GiB | Global cap on the declared bytes of all active multipart uploads (`0` = off; else ≥ `CSL_MAX_CLIP_BYTES`). Over it: `429 rate_limited`, `reason: upload_capacity`, `Retry-After: 60` |
| `CSL_UPLOAD_INFLIGHT_STALE_S` | no | 43200 (12 h) | Active uploads older than this no longer count towards the cap (≥ 900) |
| `CSL_UPLOAD_REAP_AFTER_S` | no | 259200 (3 d) | F-77: uploads still `created`/`uploading` this long after creation are aborted by the maintenance reaper (provider abort best effort, row `aborted`, clip back to `not_uploaded` so its quota is released, audit `upload.reaped`). T2.80: a provider abort answering NotFound is followed by a `HEAD` of the object key; if an object of the declared size exists (a `complete` assembled it) the row is left for `complete`, not aborted, but only until the upload is older than the reap age + 7 days; then it is reaped anyway, the object is kept and the audit row says `assembled_object_kept`. The provider call runs outside any row lock (claim with a 10 min lease, abort, finalize with a re-check); a failing provider call backs the row off (15 min doubling, cap 24 h; `uploads.reap_attempts`/`reap_next_at`) so it cannot starve newer ones; a run stops after 10 provider failures or 10 min. Default = the bucket's abort-incomplete-multipart lifecycle (`multipart_abort_after_days`, 3). 3600..=31536000 and ≥ `CSL_UPLOAD_INFLIGHT_STALE_S` |
| `CSL_MAINT_UPLOAD_REAPER_INTERVAL_S` / `CSL_MAINT_UPLOAD_REAPER_BATCH` | no | 3600 / 100 | Upload reaper run interval (`0` disables) and uploads handled per run (`src/uploads.rs` `reap_stale_uploads`) |
| `CSL_MAINT_PRUNE_INTERVAL_S` | no | 600 | Expired-credential pruning (`0` disables) |
| `CSL_MAINT_DELETIONS_INTERVAL_S` / `CSL_MAINT_DELETIONS_BATCH` | no | 300 / 100 | Retry queued object deletions (SEC-009) |
| `CSL_MAINT_RETENTION_INTERVAL_S` / `CSL_MAINT_RETENTION_BATCH` | no | 3600 / 1000 | Apply `CSL_RETENTION_*` periods (SEC-009, `src/account.rs`) |
| `CSL_MAINT_SHA256_INTERVAL_S` / `CSL_MAINT_SHA256_BATCH` | no | 60 / 20 | F-27 sha256 verifier: run interval (`0` disables) and clips per run (`src/verifier.rs`) |
| `CSL_MAINT_SHA256_MAX_BYTES` | no | 21474836480 (20 GiB) | Object bytes hashed per run (≥ 1 MiB; the first clip is always taken) |
| `CSL_MAINT_SHA256_CONCURRENCY` / `CSL_MAINT_SHA256_MAX_ATTEMPTS` | no | 2 / 5 | Objects streamed at once (1..=16); claims before a failing clip becomes `error` (1..=100) |
| `CSL_WS_REVALIDATE_S` | no | 60 | Backstop re-check of a socket's session (1..=3600; at most 60 with `CSL_CLUSTER_MODE=postgres`); revocations are pushed at once (F-31; in `postgres` mode through the `LISTEN/NOTIFY` bus to every instance, so the re-check is the backstop for a lost notification and for family expiry) |
| `CSL_TRUSTED_PROXIES`, `CSL_CLIENT_IP_HEADER` | no | none | Trusted proxy CIDRs / edge client-IP header (`src/ratelimit.rs`) |
| `CSL_QUOTA_*`, `CSL_DAILY_UPLOAD_*`, `CSL_RL_UPLOAD_*` | no | see `src/quota.rs` | Upload quota tiers and per-user upload limits |
| `CSL_RETENTION_*`, `CSL_CLIP_OBJECT_LIFETIME_DAYS` | no | see `src/account.rs` | Retention periods in days (`0` disables a rule) |
| `RUST_LOG` | no | `info,sqlx=warn` | tracing filter (logs are JSON) |

Configuration is validated at start (bad URL scheme, short keys, partial R2 config, out-of-range
TTLs fail fast). Since T2.8 this includes the lazily read policies (`CSL_TRUSTED_PROXIES`,
`CSL_CLIENT_IP_HEADER`, `CSL_QUOTA_*`, `CSL_RETENTION_*`, `CSL_MAINT_*`): `serve` exits with
`invalid configuration: …` naming the variable. Secrets are never logged; request logs contain
method + path only (no query string, no headers).

## Tests

Need PostgreSQL at `postgres://postgres:postgres@127.0.0.1:5432`; every test creates and drops
its own `csl_a08_<uuid>` database. Steam is replaced by a local mock server and storage by an
in-memory double, both test-only. `tests/r2_storage.rs` exercises the real `R2Store` through
the HTTP API against an S3 emulator and skips unless `CSL_S3_TEST_ENDPOINT` is set:

```bash
python3 -m venv /tmp/a08a-venv && /tmp/a08a-venv/bin/pip install 'moto[server]'
/tmp/a08a-venv/bin/moto_server -H 127.0.0.1 -p 5121 &
CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5121 cargo test -p csl-api --test r2_storage
```

```bash
CARGO_BUILD_JOBS=2 cargo test -p csl-api
cargo clippy -p csl-api -p csl-localdb --all-targets -- -D warnings
```

## Operations notes

* Deployment modes (ADR-0018, `CSL_CLUSTER_MODE`; see API.md §1 "Deployment modes"): `single`
  (default) keeps the realtime hub, the highlight engine and the maintenance jobs in the one
  process; `postgres` shares realtime events over a `LISTEN/NOTIFY` bus and elects one engine
  leader and one maintenance leader. **Run exactly one instance in either mode until ADR-0018
  phase 3.** Rate limits and socket caps stay per instance in both modes (Decision 3: ADR-0018
  rejected a shared limiter; with N instances a client gets up to N x each budget, accepted for
  N <= 3). Module docs: `src/hub.rs`, `src/cluster/`.
* ADR-0018 phase 0 (T2.86): the schema for several instances exists (`realtime_outbox`,
  `api_instances` UNLOGGED, `engine_stats_snapshots`, `maintenance_runs`, and the partial index
  `highlights_push_created_idx`), but `single` mode (the default; exactly one instance) never
  writes it; prune only deletes stale `realtime_outbox` and `api_instances` rows (older than
  10 minutes) in both modes. `csl-api serve` also keeps **one idle database connection** (the
  guard, `src/cluster.rs`, on `CSL_DATABASE_SESSION_URL`, default `CSL_DATABASE_URL`) that holds
  the session advisory locks `CSLSINGL`, `CSLLDENG` and `CSLLDMNT`. If another `csl-api`
  instance in `single` mode already holds `CSLSINGL`, this one logs `error` "another csl-api
  instance in single mode uses this database; realtime, rate limits and highlights are wrong;
  see ADR-0018" every 60 s (expected for a few seconds during a deploy, serious otherwise) and
  keeps serving. A guard connection failure logs `warn` and retries with backoff. Size
  `max_connections` for one more connection. `CSL_CLUSTER_MODE=postgres` starts since phase 2 (no guard
  connection there; pool + 2 connections instead), but more than one instance stays unsupported
  until phase 3. The key-ring tick and the `refresh counters`
  log line each run on their own ticker (the counters at `CSL_MAINT_PRUNE_INTERVAL_S`).
* Telemetry replay protection is the Postgres `SeqGuard` (`src/seqguard.rs`, ADR-0011 window
  1024) and runs inside the ingest transaction; highlight-engine snapshots live in
  `highlight_engine_snapshots` and are restored (plus telemetry replay) at start.
* ADR-0012: players never receive enemy alive counts or the live kill feed during a round
  (`src/realtime.rs` module docs); staff observers not on the roster keep the live view.
* `telemetry_events` is hash-partitioned by server (4 partitions); add partitions via a new
  migration if volume requires it.
* Rotating `CSL_SECRET_KEY` requires re-registering (rotating) server secrets; the encrypted
  blob carries a key-version byte so a dual-key rollover can be added without a schema change.
* Refresh-token reuse revokes the whole token family (no grace window): a client that loses
  the response to a successful refresh must sign in again.
* Upload integrity (F-25, `src/integrity.rs`): complete checks part sizes/ETags, the `HEAD` size
  and a ranged read of the first KiB (MP4 `ftyp` + next box). The client's `sha256` is
  client-declared until the asynchronous verifier (F-27, `src/verifier.rs`, `CSL_MAINT_SHA256_*`)
  has streamed the stored object into SHA-256; a mismatch quarantines the clip (object deleted,
  hidden from staff views and downloads, audit `clip.quarantine`, owner gets `clip_quarantined`).
  Clips that exhaust `CSL_MAINT_SHA256_MAX_ATTEMPTS` end in `error`; to retry them run
  `UPDATE clips SET sha256_verified='pending', sha256_attempts=0, sha256_next_attempt_at=0
  WHERE sha256_verified='error'`.

### Monitoring and alert thresholds (F-58)

There is no metrics stack (Prometheus etc.) in this service; the monitor endpoints are the
surface. A poller uses a **read-only monitoring credential** (ADR-0016, T2.46): an admin creates
one (`POST /v1/admin/monitoring-credentials`), and it can read only `GET /v1/monitor/storage` and
`GET /v1/monitor/telemetry` (aggregate data, no personal data; 30 requests per minute).
`docs/release/ops-alerting.md` has the poller (`infra/deploy/poll-admin-alerts.sh`), credential
creation, rotation and leak response, and the alert actions. Poll every 60 s and alert on:

| signal | source | recommended alert |
|---|---|---|
| verifier not running / backlog | `GET /v1/admin/storage` `sha256_oldest_pending_at` (age = now - value) | warn when age > 10 min, page when > 30 min (the verifier runs every 60 s; large clips take minutes). `sha256_pending` growing for 30 min while the age grows too confirms it |
| maintenance job panics | `GET /v1/admin/storage` `maintenance_job_panics` (since process start; resets on restart; in `postgres` mode summed over the live instances, in `single` the process's own count) | warn on any increase (the job retries at its next interval; the cause is in the `error` log, message "maintenance job panicked"); page on 3 or more within 1 h |
| dropped stale telemetry | `GET /v1/admin/stats/telemetry` `totals.ignored_stale` (and per `servers[]`) | warn on any increase (those highlights are lost; a dropped `match_started` loses the match); page when the 15-minute increase exceeds 1 % of `received` |
| clock skew | same, `totals.ignored_clock` | warn on any sustained increase (a game server clock is wrong) |

`GET /v1/admin/stats/telemetry` is **delayed** (SEC-307, ADR-0012/0012a): per-server counters
and `pending` would show an admin, mid-round, that something just happened on a given server, so
the endpoint serves the newest snapshot that is at least 60 s old (a snapshot is taken at most
every 15 s, on a request; values are therefore 60 to 75 s behind in `single` mode and 60 to 85 s in `postgres` mode (the
stats are read through a 5 s cache), or as old as the previous poll for a rare poller). Before the first snapshot is 60 s old, the answer is empty (zero totals, no
servers). Alert rules are unaffected apart from that lag. `EngineSink::live_stats` is for tests.

Shutdown (SEC-308): once the shutdown signal fires, open realtime sockets get
`Goodbye { server_shutdown }` and new `GET /v1/realtime` upgrades are answered `503` with
`Retry-After`.

The `ignored_*` counters are the process's own in `single` mode and cluster-wide in `postgres`
mode (ADR-0018; the restore replay of a new engine leader is excluded from them); treat a
decrease as a restart or a leader change. `contains_private_audio` on admin queue items is not an
alert: it marks clips staff should review before publishing (ADR-0013); the same registrations
are logged at warn ("audio tracks that may contain voice or microphone audio").
