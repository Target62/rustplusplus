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

> **R2 wiring is a P2 seam.** `build_store()` in `src/main.rs` is where
> `csl_storage::R2Store` (Agent 06) gets constructed from `CSL_R2_*`; until it exists the
> binary only starts with the dev-only in-memory store (feature `dev-memory-store`, never
> enable it in release builds). The library (`csl_api::serve`) accepts any store that
> implements `csl_api::store::Store` (use `csl_api::impl_dyn_store!(MyStore)` for an
> `ObjectStore`).

Migrations run automatically at start (`services/api/migrations`, `sqlx::migrate!`,
forward-only; the migration set is embedded in the binary). `/health` is liveness,
`/health/ready` checks the database.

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
| `CSL_DB_MAX_CONNECTIONS` | no | 10 | Pool size |
| `CSL_ADMIN_ORIGINS` | no | none | Comma separated CORS origins for the admin SPA (no origin allowed when unset) |
| `CSL_STEAM_API_KEY` | no | – | Enables display name/avatar lookup (Steam Web API). Login works without it |
| `CSL_STEAM_OPENID_ENDPOINT` | no | `https://steamcommunity.com/openid/login` | Override (tests / mock only) |
| `CSL_STEAM_API_BASE_URL` | no | `https://api.steampowered.com` | Override (tests / mock only) |
| `CSL_BOOTSTRAP_ADMIN_STEAM_IDS` | no | none | Comma separated SteamID64s granted `admin` on login |
| `CSL_R2_ACCOUNT_ID`, `CSL_R2_ACCESS_KEY_ID`, `CSL_R2_SECRET_ACCESS_KEY`, `CSL_R2_BUCKET`, `CSL_R2_ENDPOINT` | all four first ones together | – | Passed through to `R2Store` (P2); endpoint optional (S3 emulator) |
| `CSL_TRUST_PROXY` | no | false | Use the last `X-Forwarded-For` entry as client IP (only behind your own proxy) |
| `CSL_ACCESS_TTL_S` / `CSL_REFRESH_TTL_S` | no | 900 / 5184000 | Token lifetimes (15 min / 60 days) |
| `CSL_MAX_CLIP_BYTES` | no | 4 GiB | Max clip size |
| `CSL_USER_QUOTA_BYTES` | no | 50 GiB | Per-user storage quota (uploaded + in-flight) |
| `CSL_PART_SIZE_BYTES` | no | 16 MiB | Preferred multipart part size (min 5 MiB; raised automatically to stay <= 10 000 parts) |
| `CSL_PRESIGN_TTL_S` | no | 900 | Presigned PUT lifetime (1..=900) |
| `CSL_RL_AUTH_IP_PER_MIN` | no | 60 | Per-IP limit on public auth endpoints |
| `CSL_RL_PRESIGN_USER_PER_MIN` | no | 120 | Per-user limit on part presigning |
| `RUST_LOG` | no | `info,sqlx=warn` | tracing filter (logs are JSON) |

Configuration is validated at start (bad URL scheme, short keys, partial R2 config, out-of-range
TTLs fail fast). Secrets are never logged; request logs contain method + path only (no query
string, no headers).

## Tests

Need PostgreSQL at `postgres://postgres:postgres@127.0.0.1:5432`; every test creates and drops
its own `csl_a08_<uuid>` database. Steam is replaced by a local mock server and storage by an
in-memory double, both test-only.

```bash
CARGO_BUILD_JOBS=2 cargo test -p csl-api
cargo clippy -p csl-api -p csl-localdb --all-targets -- -D warnings
```

## Operations notes

* Single instance assumption: rate limiting and the realtime hub are in-process. Scaling out
  needs a shared limiter (Redis) and a pub/sub fan-out for the hub (P3).
* `telemetry_events` is hash-partitioned by server (4 partitions); add partitions via a new
  migration if volume requires it.
* Rotating `CSL_SECRET_KEY` requires re-registering (rotating) server secrets; the encrypted
  blob carries a key-version byte so a dual-key rollover can be added without a schema change.
* Refresh-token reuse revokes the whole token family (no grace window): a client that loses
  the response to a successful refresh must sign in again.
