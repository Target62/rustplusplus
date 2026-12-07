# Ops runbook: alerting on the admin endpoints (F-58)

The backend has no metrics stack (no Prometheus). Two admin endpoints expose everything needed;
this runbook turns the thresholds from `services/api/README.md` ("Monitoring and alert
thresholds") into polls and actions. Poller: `infra/deploy/poll-admin-alerts.sh` (curl + jq, no
dependencies, no secrets in the file).

## What to poll

Every 1 to 5 minutes, with an admin bearer token:

| Endpoint | Field | Meaning |
|---|---|---|
| `GET /v1/admin/storage` | `sha256_oldest_pending_at`, `sha256_pending` | oldest clip still waiting for server-side SHA-256 verification, and how many are waiting |
| `GET /v1/admin/storage` | `maintenance_job_panics` | panics of background maintenance jobs since process start (resets on restart) |
| `GET /v1/admin/stats/telemetry` | `totals.ignored_stale`, `totals.ignored_clock`, `totals.received` (and per `servers[]`) | telemetry events dropped as too old or with a wrong clock, versus accepted. Served 60–75 s delayed (SEC-307, ADR-0012a addendum); empty right after an API restart |

Counters are per process (F-08d). With several API instances poll each instance, or sum; treat a
decrease as a restart, not a recovery. Run exactly one machine today (`fly.toml.example`).

## Thresholds and actions

| Signal | Warn | Page | First actions |
|---|---|---|---|
| Verifier backlog: age of `sha256_oldest_pending_at` | > 10 min | > 30 min (growing `sha256_pending` for 30 min confirms) | Check `/health/ready` and the API log for the verifier (runs every 60 s; large clips take minutes). Check R2 reachability and credentials (`CSL_R2_*`). Restart the machine if the loop is dead. Clips stay `pending`; nothing is lost |
| `maintenance_job_panics` | any increase | 3 or more within 1 h | Search the log for `maintenance job panicked` (level `error`); the job retries at its next interval. A repeating panic: capture the message, roll back the last deploy |
| `ignored_stale` | any increase | 15-minute increase > 1 % of `received` | Highlights are being lost (a dropped `match_started` loses the whole match). Check the game server plugin clock/queue and `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` (default 600000). Find the server in `servers[]` |
| `ignored_clock` | sustained increase | none | A game server clock is wrong (NTP). Contact the server owner |
| Poll failure (HTTP error, timeout) | n/a | any | API down, token expired or admin role revoked: see Credential below |

`contains_private_audio` on admin queue items is not an alert (ADR-0013); it marks clips staff
review before publishing.

## Credential

The API issues opaque bearer **access tokens** with a 15 min lifetime (`CSL_ACCESS_TTL_S`) and
rotating refresh tokens. A real service account with a long-lived token does **not** exist
today; the README's "service account with the admin role" is aspirational. Until one does (request
to Agent 08, see the T2.26 report), a poller has two options:

* a staff account whose refresh token is kept in the scheduler's secret store and exchanged for a
  fresh access token before each poll (refresh tokens rotate: the poller must persist the new one,
  so run a single poller), or
* raise `CSL_ACCESS_TTL_S` for a dedicated deployment (not recommended).

Never commit tokens. Store `CSL_ADMIN_TOKEN` in the scheduler's secret store only
(`fly secrets` on the poller machine, a GitHub Actions secret, a crontab-owner-only env file).

## Examples (placeholders only)

Cron on any host, one poll per 5 minutes, mail or webhook on non-zero exit:

```cron
*/5 * * * * . /etc/csl-alerts.env && /opt/csl/poll-admin-alerts.sh >>/var/log/csl-alerts.log 2>&1 || curl -fsS -d "csl-api alert, see log" "$ALERT_WEBHOOK_URL"
```

`/etc/csl-alerts.env` (mode 0600, outside the repo):

```
export CSL_API_URL=https://api.example.invalid
export CSL_ADMIN_TOKEN=<access token from the secret store>
export ALERT_WEBHOOK_URL=<team channel webhook>
```

Fly.io: a separate tiny machine on the same org, scheduled, not the API machine (the poller must
survive an API outage). The token is a secret set with `fly secrets set`, not an `[env]` value:

```bash
fly secrets set CSL_ADMIN_TOKEN=<token> --app csl-alerts
fly machine run <image-with-curl-and-jq> --app csl-alerts --schedule hourly \
  --env CSL_API_URL=https://csl-api.fly.dev -- /poll-admin-alerts.sh
```

Fly schedules are coarse (`hourly` is the finest); for 1 to 5 minute polling use cron on another
host or an external uptime/cron service calling the script. Combine with an external uptime check
on `/health/ready` (`infra/deploy/README.md`, first-deployment list), which covers the case where
the poller itself cannot run.

Exit codes of the script: 0 ok, 1 warn, 2 page, 3 could not poll (page).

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

## Out of scope

No Prometheus, Grafana or alert manager. If one is introduced later, the same fields should be
exported as gauges (a backend change, Agent 08).
