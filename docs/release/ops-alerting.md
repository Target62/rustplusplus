# Ops runbook: alerting on the monitor endpoints (F-58, F-64)

The backend has no metrics stack (no Prometheus). Two read-only monitor endpoints expose everything needed;
this runbook turns the thresholds from `services/api/README.md` ("Monitoring and alert
thresholds") into polls and actions. Poller: `infra/deploy/poll-admin-alerts.sh` (curl + jq, no
dependencies, no secrets in the file).

## What to poll

Every 1 to 5 minutes, with a read-only monitoring credential (see Credential):

| Endpoint | Field | Meaning |
|---|---|---|
| `GET /v1/monitor/storage` | `sha256_oldest_pending_at`, `sha256_pending` | oldest clip still waiting for server-side SHA-256 verification, and how many are waiting |
| `GET /v1/monitor/storage` | `maintenance_job_panics` | panics of background maintenance jobs since process start (resets on restart) |
| `GET /v1/monitor/telemetry` | `totals.ignored_stale`, `totals.ignored_clock`, `totals.received` (and per `servers[]`) | telemetry events dropped as too old or with a wrong clock, versus accepted. Served 60–75 s delayed (SEC-307, ADR-0012a addendum); empty right after an API restart |

Counters are per process (F-08d). With several API instances poll each instance, or sum; treat a
decrease as a restart, not a recovery. Run exactly one machine today (`fly.toml.example`).

## Thresholds and actions

| Signal | Warn | Page | First actions |
|---|---|---|---|
| Verifier backlog: age of `sha256_oldest_pending_at` | > 10 min | > 30 min (growing `sha256_pending` for 30 min confirms) | Check `/health/ready` and the API log for the verifier (runs every 60 s; large clips take minutes). Check R2 reachability and credentials (`CSL_R2_*`). Restart the machine if the loop is dead. Clips stay `pending`; nothing is lost |
| `maintenance_job_panics` | any increase | 3 or more within 1 h | Search the log for `maintenance job panicked` (level `error`); the job retries at its next interval. A repeating panic: capture the message, roll back the last deploy |
| `ignored_stale` | any increase | 15-minute increase > 1 % of `received` | Highlights are being lost (a dropped `match_started` loses the whole match). Check the game server plugin clock/queue and `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` (default 600000). Find the server in `servers[]` |
| `ignored_clock` | sustained increase | none | A game server clock is wrong (NTP). Contact the server owner |
| Poll failure | 429 (polling faster than 30 requests per credential per minute; the poller backs off for `Retry-After`) | 401 (credential revoked, expired or mistyped), 403 (script calls the wrong route), timeout, 5xx | 401: create a replacement (Credential below). 403: an old script is using the credential on an `/v1/admin/*` or other route. Timeout or 5xx: API down |
| Credential expiry (`X-CSL-Credential-Expires-At`) | < 14 days left | expired (becomes 401) | Rotate (Credential below) |

`contains_private_audio` on admin queue items is not an alert (ADR-0013); it marks clips staff
review before publishing.

## Credential

The poller uses a **monitoring credential** (ADR-0016): an admin-issued bearer secret that is not a
user, has no role and can read only `GET /v1/monitor/storage` and `GET /v1/monitor/telemetry`
(aggregate counters, no personal data). Every other route and the realtime socket answer `403`.
Format: `csl_mon_<32 hex>.<43 base64url>` (84 characters). The server stores only a hash.

**Create** (admin, login under 10 minutes old, else `reauth_required`): in the admin UI, or

```bash
curl -sS -X POST "$CSL_API_URL/v1/admin/monitoring-credentials" \
  -H @<(printf 'Authorization: Bearer %s' "$STAFF_ACCESS_TOKEN") \
  -H 'Content-Type: application/json' \
  -d '{"name":"alerts poller (cron on ops-1)","expires_in_days":90}'
```

`expires_in_days` is 1 to 90 (default 90); `name` 1 to 64 characters. At most 5 credentials are
active at once (a 6th is `409 conflict`), so one per poller is fine. The `token` in the `201` is
shown **once**; put it straight into the scheduler's secret store as `CSL_MONITOR_TOKEN`. List:
`GET /v1/admin/monitoring-credentials` (id, name, status, last use; never the token).

**Store** it only in a secret store (`fly secrets set CSL_MONITOR_TOKEN=<token> --app csl-alerts`, a
GitHub Actions secret, a mode 0600 env file outside the repo). Never in the repo, a chat, an
`[env]` block or a command line. The script reads it from the environment and passes it to curl
through a header on stdin; it never prints it. No refresh is needed and several pollers can run.

**Rotate** at least every 90 days (the poller warns 14 days before expiry) and when an admin leaves:
1. Create a new credential and store it as the new `CSL_MONITOR_TOKEN`.
2. Verify one poll ends `OK:` (run the script by hand).
3. Revoke the old one: `DELETE /v1/admin/monitoring-credentials/{id}` (immediate, idempotent, no
   step-up). Overlap between the two is allowed.

**Leak response**: (1) revoke at once (`DELETE`, no re-login needed); (2) create a replacement and
store it; (3) review the audit trail for that credential id:

```sql
SELECT at, action, ip, details FROM audit_log
WHERE target_type = 'monitoring_credential' AND target_id = '<credential id>'
  AND action IN ('monitoring_credential.use', 'monitoring_credential.rejected')
ORDER BY at DESC;
```

`monitoring_credential.use` is written on the first request of each UTC day (the `ip` column shows
the source; an unknown address is the signal). `monitoring_credential.rejected` is written at most
once per hour per credential, with `details.reason` of `bad_secret`, `revoked` or `expired`.
`monitoring_credential.create` and `monitoring_credential.revoke` record who did it. The credential
exposes only aggregate health counters, so a leak discloses those numbers and nothing else.

**Secret scanning**: add the pattern `csl_mon_[0-9a-f]{32}\.[A-Za-z0-9_-]{43}` to the repository and
CI secret scanners (GitHub custom pattern, gitleaks rule, pre-commit hook).

## Examples (placeholders only)

Cron on any host, one poll per 5 minutes, mail or webhook on non-zero exit:

```cron
*/5 * * * * . /etc/csl-alerts.env && /opt/csl/poll-admin-alerts.sh >>/var/log/csl-alerts.log 2>&1 || curl -fsS -d "csl-api alert, see log" "$ALERT_WEBHOOK_URL"
```

`/etc/csl-alerts.env` (mode 0600, outside the repo):

```
export CSL_API_URL=https://api.example.invalid
export CSL_MONITOR_TOKEN=<csl_mon_ credential from the secret store>
export ALERT_WEBHOOK_URL=<team channel webhook>
```

Fly.io: a separate tiny machine on the same org, scheduled, not the API machine (the poller must
survive an API outage). The credential is a secret set with `fly secrets set`, not an `[env]` value:

```bash
fly secrets set CSL_MONITOR_TOKEN=<token> --app csl-alerts
fly machine run <image-with-curl-and-jq> --app csl-alerts --schedule hourly \
  --env CSL_API_URL=https://csl-api.fly.dev -- /poll-admin-alerts.sh
```

Fly schedules are coarse (`hourly` is the finest); for 1 to 5 minute polling use cron on another
host or an external uptime/cron service calling the script. Combine with an external uptime check
on `/health/ready` (`infra/deploy/README.md`, first-deployment list), which covers the case where
the poller itself cannot run.

Exit codes of the script: 0 ok, 1 warn, 2 page, 3 could not poll (page); HTTP 401 and 403 are 2, 429 is 1.
`poll-admin-alerts.sh --self-test` checks that mapping against a local fake API (needs python3).

## One-off: file audio check for clips verified before SEC-305 (F-67)

Needed once, after deploying the build with migration `20261213100001_t239_file_audio_recheck`,
for clips verified before `20261212100001_t235_file_audio_check` (staff see "Not checked yet" in
the admin Audio check). Safe at any time: marked clips stay `verified`, uploaded and in the editor
queue; players see no change; the check is staff-only and never rejects a clip.

1. `csl-api migrate` (or `CSL_AUTO_MIGRATE`), and make sure at least one API instance runs the
   sha256 verifier (`CSL_MAINT_SHA256_INTERVAL_S` not 0).
2. Run `csl-api recheck-file-audio 500` with the production `CSL_DATABASE_URL` from any host that
   can reach the database (start smaller, e.g. 50, the first time). It prints
   `marked N clip(s); A marked clip(s) awaiting the verifier; R eligible clip(s) not yet marked`.
   Eligible: clips verified before the file audio check existed, and clips whose stored check was
   unreadable (for example `beyond_scan_limit` from an older build). The operator is recorded in
   the audit log.
3. The running verifier re-reads each marked object once from R2, within the same per-run byte
   budget (`CSL_MAINT_SHA256_MAX_BYTES`), so a large backlog takes several minutes per batch.
   Watch the log lines `file audio recheck run` (`checked`, `retried`, `failed`).
4. Run the command again (it marks the next batch) until it prints `done: no clip is left to mark
   or waiting for the verifier`. Re-running is harmless (idempotent). A recheck that still cannot
   read a file's layout is final, and a clip a recheck gave up on is skipped (counted on a separate
   `skipped` line), so this always ends.
5. Check failures: `SELECT at, target_id, details FROM audit_log WHERE action =
   'clip.file_audio_recheck_failed' ORDER BY at DESC;`. A missing object or a storage failure
   leaves the clip verified and uploaded: investigate. If the stored bytes no longer match the
   recorded sha256, the clip is **quarantined** like any sha256 mismatch (`clip.quarantine` audit
   row with `detected_by = file_audio_recheck`): treat it as an integrity incident. To retry the
   skipped clips once after fixing the cause, run `csl-api recheck-file-audio 500
   --include-failed` (a single pass; do not loop it). Requests are audited as
   `clips.file_audio_recheck_requested` (operator, clip range). Clips whose declaration understated
   the file leave `clip.file_audio_understated` rows (target = clip).

Optional alerting: page on new `clip.quarantine` rows with `detected_by = file_audio_recheck` and
on `clip.file_audio_recheck_failed`; count `clip.file_audio_understated` as info.

## Refresh retry window counters (ADR-0017)

The `refresh counters` log line (not a monitor endpoint) and the gate for `CSL_REFRESH_GRACE_S`
are described in `infra/deploy/README.md`, section "Refresh retry window (ADR-0017)". Alert on
sustained `access_used`, `successor_used` or `derivation_mismatch` reuse; a rise in `ip_mismatch`
means turn the window off.

## Cluster guard (ADR-0018 phase 0)

Each API instance keeps a dedicated session connection that holds advisory locks. Log-based
alerts, matched on the literal text (logs come from `services/api/src/cluster.rs`):

| Log (level) | Meaning | Action |
|---|---|---|
| `another csl-api instance in single mode uses this database; realtime, rate limits and highlights are wrong; see ADR-0018` (error, repeated every 60 s while it lasts) | Two single-mode API instances share one database. Realtime fan-out, rate limits and highlight engines are split between them. **Page.** | Stop the extra instance (old container, overlapping deploy, stray dev instance). Switching to `CSL_CLUSTER_MODE=postgres` does not fix two single-mode instances, and more than one instance is unsupported until ADR-0018 phase 3 ships. The error stops within a minute of the second instance going away. |
| `cluster guard connection failed; serving is unaffected, retrying` (warn) | The guard connection dropped or timed out and is retrying with backoff. Informational: serving is unaffected. | None unless it persists for hours (check `CSL_DATABASE_SESSION_URL` is a direct or session-mode connection and `max_connections` leaves room, README "Connection sizing"). |

## Cluster alerts (ADR-0018 phase 3, not active)

Drafts only. Phase 2 is merged but more than one instance is unsupported until phase 3 (ADR-0018
"Phase 3, supported" requires these alerts live). Source: the `cluster` object on
`/v1/admin/storage` and `/v1/monitor/storage` (`ClusterHealth`, `crates/csl-contracts/src/api.rs`).
Thresholds are the ones the ADR and the field docs state; where none is given, "TBD with Agent
10's budget".

| Field | Alert condition | Notes |
|---|---|---|
| `engine_leader_present` | `false` for 2 min | Leader presence. Page. |
| `maintenance_leader_present` | `false` for 2 min | Leader presence. Page. |
| `stale_jobs` | `> 0` | Job success: an enabled job's age exceeds 3 x its interval. `oldest_job_age_s` is context. |
| `disabled_jobs` | `> 0` | Reported, never healthy (Decision 5). |
| `engine_stats_age_s` | `> 120` s | Engine leader stopped writing stats. Absent = no row yet. |
| `notify_queue_ppm` | `> 10000` (1 %), or growing for 5 min | Queue usage. Runbook full-queue step applies. |
| `config_mismatch` | `true` | Which check differs is in the error log below. Page. |
| `live_instances` | threshold TBD with Agent 10's budget | Compare with the deployed N. |

Log lines from `services/api/src/cluster/` worth alerting on (literal text, matched as substring):

| Log (level) | Meaning |
|---|---|
| `another live csl-api instance runs a different security-relevant configuration` (error, `check = "config_fp"`) | Instances differ in proxy trust, token lifetimes, socket limits, retention, refresh grace or cluster mode. Page. |
| `another live csl-api instance uses a different CSL_SECRET_KEY` (error, `check = "key_check"`) | Game-server secrets and CSRF tokens fail across instances. Page. |
| `cluster bus degraded: no heartbeat echo and no healthy peer` (error) | Delivery falls back to catch-up. Page if sustained (duration TBD with Agent 10's budget). |
| `notification queue full (54000) at commit; re-running the transaction without notifications` (error) | Full-queue step of the runbook. Page. |
| `cluster notification queue full; dropping, catch-up scheduled` (warn) | Local overflow; alert on repeats. |
| `cluster instance not ready for over` (warn) | Instance told its sockets Goodbye(server_shutdown) while another is healthy. |
| `cluster leader session down; retrying` (warn) | Leader session lost; alert if it persists (duration TBD). |
| `cluster listener lost; reconnecting` / `cluster listener connection failed` (warn) | Listener down; alert if it persists (duration TBD). |
| `engine leader tenure panicked; the engines were dropped` (error) | Engine leader restarts its tenure. Page. |
| `cluster task panicked; restarting` (error) | Background cluster task crashed. Page. |
| `cluster probe sent but not received; retrying` (error) | Startup probe cannot see its own notification. |
| `engine leader: highlight write failed; tenure ends` (warn) | Engine leader gives up its tenure. |

## Out of scope

No Prometheus, Grafana or alert manager. If one is introduced later, the same fields should be
exported as gauges (a backend change, Agent 08).
