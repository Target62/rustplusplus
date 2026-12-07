# Deploying csl-api

Owner: Agent 13 (DevOps). Hosting is **not decided** (PROGRESS.md blocker 3). Everything here is
deploy-target agnostic: the unit of deployment is the container built from
`services/api/Dockerfile`, configured purely through environment variables, backed by one
PostgreSQL 16 database and one Cloudflare R2 bucket (`infra/terraform/r2`).

> None of the manifests in this directory have been run against a real host or Docker daemon
> (the authoring container has neither). `docker-compose.prod.yml` passes `docker compose config`;
> the Dockerfile passes `hadolint`. Treat the first deployment as a staging exercise.

## What the service needs

| Need | Detail |
|---|---|
| Runtime | one container, ~100-250 MB RAM at idle, 0.25-1 vCPU. **Exactly one instance**: rate limits and the realtime hub are in-process (`services/api/README.md`, Operations notes) |
| Database | PostgreSQL 16, small (metadata only: clips, users, telemetry events). Hash-partitioned `telemetry_events` |
| Object storage | Cloudflare R2 (`CSL_R2_*`); clip bytes never transit the API (presigned multipart) |
| TLS | terminated in front of the container (Caddy / platform edge). `CSL_PUBLIC_BASE_URL` must be https; set `CSL_TRUST_PROXY=true` only behind that proxy |
| Inbound | HTTPS + WebSocket (`/v1/...` realtime). Telemetry batches from game servers (HMAC) and the desktop app |
| Outbound | `steamcommunity.com` (OpenID), `api.steampowered.com` (optional), R2 (`*.r2.cloudflarestorage.com`) |
| Admin SPA | `apps/admin/dist` is embedded at `/srv/admin` in the image. **Gap:** the backend does not serve it yet; `CSL_ADMIN_DIR` is set in the image as the proposed contract (see "Proposed changes for the backend owner") |

## Decision matrix

Prices are order-of-magnitude list prices at the time of writing; re-check before deciding.
Sized for the single-instance workload above.

| | Hetzner VM + compose | Fly.io | Railway | AWS ECS Fargate + RDS |
|---|---|---|---|---|
| Monthly cost | ~5-10 EUR (CX22/CX32) all-in | ~5 USD app + Postgres (unmanaged volume ~3-5 USD, managed ~35+ USD) | ~10-25 USD usage-based | ~45-70 USD (task ~10, RDS t4g.micro ~15, ALB ~18, NAT/logs extra) |
| Ops burden | **High**: OS patching, Docker, backups, monitoring are ours | Low-medium: `fly deploy`; Postgres backups are ours unless managed | Low: git push / image deploy, managed Postgres plugin | Medium-high: IAM/VPC/Terraform, but fully managed DB and patching |
| TLS / domain | Caddy (included here) | built in | built in | ALB + ACM |
| Postgres | container on the same disk (included) or external | Fly Postgres (unmanaged!) / Managed Postgres / external (Neon, Supabase) | managed plugin, daily backups on paid plans | RDS: PITR, multi-AZ optional |
| WebSocket support | yes | yes | yes | yes (ALB idle timeout 60 s default: our heartbeat is 20 s, fine) |
| Single-instance fit | native | set `min_machines_running=1`, no autostop | 1 replica | desired count 1 |
| Region fit (EU + NA players) | EU (FSN/NBG/HEL) or US (ASH/HIL) | many regions, anycast edge | few regions | everywhere |
| Lock-in | none | low (Dockerfile + fly.toml) | low-medium | high (VPC, IAM, RDS) |
| Failure modes | single host = SPOF, you restore | machine restarts are fast; volume loss = data loss | platform incidents | most robust, most expensive |

### Recommendation

**Default: Hetzner VM + `docker-compose.prod.yml`** (cheapest, no lock-in, everything needed is in
this directory, and the service is a single instance by design). Use a dedicated Postgres backup
target (R2 bucket, separate credentials) from day one. If nobody on the team wants to be on call
for a Linux host, choose **Fly.io** with an external managed Postgres (Neon/Supabase/Fly Managed
Postgres) and keep `fly.toml.example` as the starting point. Revisit AWS only if CSL requires
compliance guarantees or multi-AZ.

Decision needed from the lead/CSL: provider, domain, who holds the on-call pager, EU vs NA first.
Record it as an ADR in DECISIONS.md once chosen.

## Files here

| File | Purpose |
|---|---|
| `docker-compose.prod.yml` | api + postgres + caddy (auto TLS) + nightly backup sidecar |
| `Caddyfile` | reverse proxy config used by the compose file |
| `env.example` | complete environment reference derived from `services/api/src/config.rs` |
| `check-env-reference.sh` | CI guard: every `CSL_*` variable the code reads is in `env.example` and vice versa |
| `backup-postgres.sh` | `pg_dump -Fc` with retention, optional upload hook, `--verify` restore drill |
| `fly.toml.example` | Fly.io starting point |

## Building and publishing the image

The build context is the **repository root**:

```bash
# optional: embed the admin SPA
(cd apps/admin && pnpm install --frozen-lockfile && pnpm build)
DOCKER_BUILDKIT=1 docker build -f services/api/Dockerfile -t ghcr.io/target62/csl-api:0.1.0 .
```

* Dependencies are cached with cargo-chef (a layer rebuilds only when a `Cargo.toml`/`Cargo.lock`
  changes) plus BuildKit cache mounts for the cargo registry.
* Runtime: `debian:bookworm-slim` (needs `ca-certificates`, and `curl` for the container
  `HEALTHCHECK`), non-root uid 10001, `tini` as PID 1 so SIGTERM reaches the graceful shutdown.
  Distroless was rejected only because it has no shell/curl for the healthcheck; switch to
  `gcr.io/distroless/cc-debian12:nonroot` if the platform provides its own HTTP health probe
  (Fly, ECS and Kubernetes all do) and drop `curl`/`tini`.
* `rust-toolchain.toml` is removed inside the build (it pins a Windows target the image does not
  need). The Rust version is the `RUST_VERSION` build arg (default 1.97; the workspace uses
  edition 2024, minimum 1.85).
* Never build with `--features dev-memory-store`.
* Publishing: a release workflow job for GHCR is deliberately **not** in round 1 (no registry
  decision yet). Proposed step: `docker/build-push-action` with tags `vX.Y.Z` and `latest` on
  stable tags only, plus `cosign` keyless signing.

## Configuration

Reference: `env.example` (every variable, default and meaning) and the table in
`services/api/README.md`. Secrets (`CSL_SECRET_KEY`, `CSL_R2_*`, `CSL_STEAM_API_KEY`, DB password)
belong in the platform secret store, never in the image or repo.

`CSL_SECRET_KEY` deserves special care: it encrypts the HMAC secrets of every registered game
server. Losing it means re-registering every server (`POST /v1/admin/servers/{id}/rotate`).
Back it up in a password manager / secret manager that is separate from the database backups.

## Connection sizing (ADR-0018)

PostgreSQL `max_connections` must cover, per API instance, the sqlx pool
(`CSL_DB_MAX_CONNECTIONS` in `env.example`) plus the cluster sessions:

* **single mode:** pool + 1 (the idle guard session; it holds the advisory locks `CSLSINGL`,
  `CSLLDENG`, `CSLLDMNT` and checks them every 60 s).
* **postgres mode:** pool + 2 (the LISTEN connection and the leader session); no guard (R94-07).

Size as `instances * (pool + extra)` plus headroom for backups, `psql` and migrations. Until
ADR-0018 phase 3 the deploy files run exactly ONE instance (multi-instance is unsupported).

**Phase 3 note (not active; do not change the live Caddy/Fly config yet):** with N > 1 the load
balancer must probe `/health/ready` at least every 10 s with a timeout of at least 5 s
(T2.99/T2.103).

`CSL_DATABASE_SESSION_URL` (defaults to `CSL_DATABASE_URL`) must be a **direct connection or a
session-mode pooler**. Never point it at a transaction-mode pooler (PgBouncer `pool_mode =
transaction`, Supabase port 6543): advisory locks are session state and would be lost or leaked
between clients. The ordinary pool URL may stay behind a transaction pooler.

## Migrations

The binary applies the embedded migrations (`sqlx::migrate!`, forward-only) at startup, before it
binds the listener (`services/api/src/main.rs`). With a single instance this is the simplest
correct strategy and is what this directory assumes.

Rules for migration authors (to keep that safe):

1. Forward-only, additive first: add columns/tables nullable or with defaults, deploy, then
   backfill, then (in a later release) add constraints / drop old columns (expand/contract).
2. A migration must be compatible with the *previous* binary version, because Fly/ECS/compose can
   briefly run old and new side by side during a rollout and because rollback restarts the old
   binary on the migrated schema.
3. Never edit an applied migration (sqlx checksums it; startup fails with a version mismatch).
4. Long-running migrations (index builds on `telemetry_events`) must use `CREATE INDEX
   CONCURRENTLY` in a dedicated migration (needs `-- no-transaction`) or run as a manual job.

Switch to a **separate migration job** (run the same image with a `migrate` subcommand before
rolling the new version) when any of these becomes true: more than one API instance, a migration
that takes more than ~30 s, or a platform that restarts crash-looping containers aggressively. That
needs a small backend change (proposed below); today there is no CLI mode.

Rollback of a release = redeploy the previous image tag. Database rollback is by restoring a
backup, which is why rule 2 matters and why a backup is taken right before every release that
contains a migration (`backup-postgres.sh` one-shot).

### Upgrade checklist: migration 20261219100001 (ADR-0018 phase 0)

Creates `realtime_outbox`, `api_instances` (UNLOGGED), `engine_stats_snapshots`,
`maintenance_runs` and one index. Expand-only (new tables, nothing existing is altered), so no
downtime and the previous binary keeps working on the migrated schema. Before upgrading: take the
usual pre-release backup, raise `max_connections` by +1 per instance (see "Connection sizing"),
and make sure only one API instance runs. After upgrading: confirm no "another csl-api instance in
single mode" error appears (`docs/release/ops-alerting.md`, "Cluster guard").

## Backups and restore

* What: `pg_dump --format=custom` of the `csl` database, nightly (`backup` service), 14 days kept
  locally, optional off-host copy via `BACKUP_UPLOAD_CMD` (for example
  `rclone copyto "$1" r2:csl-backups/$(basename "$1")` with a **separate** R2 bucket and token).
* RPO: up to 24 h with the logical dumps. If CSL needs less, move to WAL archiving
  (pgBackRest/WAL-G) or a managed Postgres with PITR; the data is small, so this is mostly a
  policy question for CSL to answer.
* R2 holds the clips; its bucket versioning/lifecycle is managed by `infra/terraform/r2`
  (`approved/` is never expired). R2 is not backed up elsewhere: decide whether approved
  highlights need a second copy.
* Restore drill (do it before launch and quarterly):

  ```bash
  docker compose -f docker-compose.prod.yml exec backup bash /usr/local/bin/backup-postgres.sh --verify
  # real restore into an empty database:
  docker compose exec -T postgres pg_restore --clean --if-exists --no-owner -U csl -d csl < csl-YYYYMMDDTHHMMSSZ.dump
  ```
* Monitor: alert if the newest file in `/backups` is older than 36 h.

## Operations checklist (first deployment)

1. DNS for `API_DOMAIN`; open 80/443 (+ 443/udp) only.
2. `.env` from `env.example`; `chmod 600 .env`; `CSL_SECRET_KEY` from `openssl rand -hex 32`.
3. Terraform R2 bucket + token (`infra/terraform/r2`), fill `CSL_R2_*`.
4. `CSL_BOOTSTRAP_ADMIN_STEAM_IDS` = the first staff SteamID64; remove after roles exist.
5. `docker compose up -d`; check `https://API_DOMAIN/health/ready`.
6. Take a backup, run `--verify`.
7. Register the first game server (`POST /v1/admin/servers`) and note the one-time secret.
8. Uptime monitor on `/health/ready` (UptimeRobot/BetterStack free tier), alert to the team channel.
9. Keep `CSL_REFRESH_GRACE_S=0` until the gate in "Refresh retry window (ADR-0017)" passed.

## Refresh retry window (ADR-0017)

`CSL_REFRESH_GRACE_S` ships as `0` (off): a replayed refresh token revokes its family, as before.
The window treats two refresh requests from the same client IP as the same client, so it is
meaningful only when the API resolves the real client IP. **Gate, once per deployment and again
after any proxy or edge change** (new CDN, new proxy, new hosting, changed ranges):

1. **Client IP resolution.** Behind Caddy or Fly set `CSL_TRUST_PROXY=1`. Behind Cloudflare or any
   additional edge set `CSL_TRUSTED_PROXIES` to the edge ranges and `CSL_CLIENT_IP_HEADER`
   (`cf-connecting-ip`), and lock the origin to the edge. With `CSL_TRUST_PROXY=1` behind an extra
   public CDN hop every client resolves to the CDN's address: keep the window off.
2. **Origin reachable only through the proxy (review I-06).** The API port must not be reachable
   by anything else, otherwise a caller can forge `X-Forwarded-For` and pick its own "client IP".
   * Caddy compose (`docker-compose.prod.yml`): the `api` service has no `ports:` (only `caddy`
     publishes 80/443). Check on the host:
     `docker compose -f docker-compose.prod.yml config | grep -n -A4 'api:' | grep ports` must print
     nothing, `docker compose -f docker-compose.prod.yml ps` must show no `0.0.0.0:8080->` for
     `api`, and from another machine `curl -m 5 http://<host-ip>:8080/health` must fail (connection
     refused or timeout). Do not add `ports:` to `api` and do not run it with `network_mode: host`.
   * Fly (`fly.toml.example`): only `[http_service]` (the Fly proxy) exposes the app; there is no
     `[[services]]` with a public TCP port. Check `fly config show | grep -n -i -E 'services|ports'`
     (only `http_service`/`internal_port = 8080`), and `curl -m 5 http://<app>.fly.dev:8080/health`
     must fail (only 80/443 answer). Do not add a dedicated IPv4 with a raw TCP `[[services]]` for
     8080, and do not use `fly proxy`/`fly wireguard` peers as clients of the production API.
   * Behind Cloudflare (or any extra edge): additionally allow only the edge ranges at the host or
     provider firewall (and keep them equal to `CSL_TRUSTED_PROXIES`).
3. **Read the address the API sees.** Sign in from a known network, then read the `ip` of the
   newest `auth.*` audit row: it must be your real public address, not the proxy's or a private
   one. Either call `GET /v1/me/export` and read the newest `audit` entry (own actions carry their
   IP), or on the database host
   `psql -c "SELECT at, action, ip FROM audit_log WHERE action LIKE 'auth.%' ORDER BY at DESC LIMIT 5"`.
4. **Pruning must stay enabled (review I-05).** The prune job erases the retry nonces of used
   tokens after G. Keep `CSL_MAINT_PRUNE_INTERVAL_S` at its default (`600`) or another value above
   `0`; never set it to `0` while G is on (nonce material would stay in the database).
5. **Turn it on.** Set `CSL_REFRESH_GRACE_S=60`, restart, and watch the logs.

**Watching it.** The API logs one `refresh counters` line at INFO on each prune tick (default every
10 minutes, only when a counter is non-zero), with `rotations_armed`, `unarmed_grace_off`,
`unarmed_address_not_vouched`, `unarmed_token_format`, `replays`, `invalid` and `reuse=<reason>=<n>,...`:

```bash
docker compose -f docker-compose.prod.yml logs --since 1h api | grep 'refresh counters'
fly logs --no-tail | grep 'refresh counters'
```

Read it as follows. Many `replays` with `ip_mismatch` near 0 suggests misresolved addresses (every
client looks like the same address): turn the window off again. A high `unarmed_address_not_vouched`
means client addresses resolve to private or proxy addresses: the gate in step 2 or 3 is not met.
`key_unavailable` spikes right after a deploy or restart are expected (the derivation key is memory
only; a retry across a restart is a reuse, as with the window off). Sustained `access_used`,
`successor_used` or `derivation_mismatch` reuse is worth an alert to the team: it is the signal
that a refresh token was presented twice by different parties.

**Turning it off again.** Set `CSL_REFRESH_GRACE_S=0` (or remove the line) and restart. No
migration or cleanup is needed; tokens in flight just behave as before (a replay revokes the
family). Do this first when the counters look wrong, and after any proxy/edge change until the
gate has been repeated. Never set `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP` in production (it arms private
and loopback addresses; tests and LAN only, and the API logs a warning at startup).

## Proposed changes for other owners

* **Backend (Agent 08):** (1) serve `CSL_ADMIN_DIR` (default unset) as static files under
  `/admin` with SPA fallback, `Cache-Control: no-cache` for `index.html`, immutable for hashed
  assets; (2) `csl-api migrate` subcommand (runs `db::migrate` and exits) to allow a separate
  migration job; (3) wire `csl_storage::R2Store` in `build_store()` (currently the release binary
  cannot start without it); (4) optional `GET /version` returning `CARGO_PKG_VERSION` and git sha
  for deploy verification and the updater/compat checks.
* **Lead:** pick the hosting provider, then delete the unused examples from this directory.
