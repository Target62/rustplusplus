#!/usr/bin/env bash
# F-58: poll the admin endpoints and print one line per breached threshold.
# Thresholds and actions: docs/release/ops-alerting.md. No monitoring stack: run from cron, a
# Fly scheduled machine or any CI scheduler, and alert on a non-zero exit or on the output.
#
#   CSL_API_URL=https://api.example.invalid CSL_ADMIN_TOKEN=<admin access token> \
#     infra/deploy/poll-admin-alerts.sh
#
# Environment (placeholders only; never commit real values):
#   CSL_API_URL        base URL of the API (no trailing slash)
#   CSL_ADMIN_TOKEN    bearer access token of a staff session with the admin role. Read it from
#                      the scheduler's secret store. Access tokens are short lived (default 15 min,
#                      CSL_ACCESS_TTL_S): see "Credential" in docs/release/ops-alerting.md.
#   STATE_FILE         previous counters (default ${TMPDIR:-/tmp}/csl-alert-state.json)
#   WARN_AGE_S / PAGE_AGE_S   verifier backlog age thresholds, default 600 / 1800
#
# Run every 1-5 minutes. Counters are process-local and reset on restart; a decrease is treated
# as a restart (delta 0). The stale-telemetry page rule uses a rolling 15 minute baseline.
#
# Exit status: 0 ok, 1 warn, 2 page, 3 could not poll (treat as page: the API or the credential
# is broken).
set -euo pipefail

: "${CSL_API_URL:?set CSL_API_URL}"
: "${CSL_ADMIN_TOKEN:?set CSL_ADMIN_TOKEN}"
STATE_FILE="${STATE_FILE:-${TMPDIR:-/tmp}/csl-alert-state.json}"
WARN_AGE_S="${WARN_AGE_S:-600}"
PAGE_AGE_S="${PAGE_AGE_S:-1800}"
WINDOW_S=900

command -v curl >/dev/null || { echo "curl required" >&2; exit 3; }
command -v jq >/dev/null || { echo "jq required" >&2; exit 3; }

get() {
  # The token goes through a header file on stdin, not argv, so it is not visible in `ps`.
  curl -fsS --max-time 20 -H @- "${CSL_API_URL}$1" <<<"Authorization: Bearer ${CSL_ADMIN_TOKEN}"
}

if ! storage="$(get /v1/admin/storage)" || ! tele="$(get /v1/admin/stats/telemetry)"; then
  echo "PAGE: cannot poll the admin endpoints (API down or token expired)"
  exit 3
fi

status=0
raise() { # raise <1 warn|2 page> <message>
  if [ "$1" -ge 2 ]; then echo "PAGE: $2"; else echo "WARN: $2"; fi
  if [ "$1" -gt "$status" ]; then status="$1"; fi
  return 0
}
nonneg() { if [ "$1" -lt 0 ]; then echo 0; else echo "$1"; fi; }

now="$(date +%s)"
panics="$(jq -r '.maintenance_job_panics // 0' <<<"$storage")"
pending="$(jq -r '.sha256_pending // 0' <<<"$storage")"
oldest="$(jq -r '.sha256_oldest_pending_at // empty' <<<"$storage")"
stale="$(jq -r '.totals.ignored_stale // 0' <<<"$tele")"
clock="$(jq -r '.totals.ignored_clock // 0' <<<"$tele")"
received="$(jq -r '.totals.received // 0' <<<"$tele")"

# Verifier backlog: age of the oldest clip still waiting for its SHA-256.
if [ -n "$oldest" ]; then
  oldest_s="$(date -d "$oldest" +%s 2>/dev/null || echo "$now")"
  age=$((now - oldest_s))
  if [ "$age" -gt "$PAGE_AGE_S" ]; then
    raise 2 "verifier backlog: oldest pending clip is ${age}s old (pending=${pending}); is the verifier running?"
  elif [ "$age" -gt "$WARN_AGE_S" ]; then
    raise 1 "verifier backlog: oldest pending clip is ${age}s old (pending=${pending})"
  fi
fi

p_panics=0 p_stale=0 p_clock=0 b_at="$now" b_stale="$stale" b_received="$received"
if [ -f "$STATE_FILE" ]; then
  p_panics="$(jq -r '.panics // 0' "$STATE_FILE")"
  p_stale="$(jq -r '.stale // 0' "$STATE_FILE")"
  p_clock="$(jq -r '.clock // 0' "$STATE_FILE")"
  b_at="$(jq -r --argjson n "$now" '.baseline_at // $n' "$STATE_FILE")"
  b_stale="$(jq -r --argjson n "$stale" '.baseline_stale // $n' "$STATE_FILE")"
  b_received="$(jq -r --argjson n "$received" '.baseline_received // $n' "$STATE_FILE")"
fi
d_panics="$(nonneg $((panics - p_panics)))"
d_stale="$(nonneg $((stale - p_stale)))"
d_clock="$(nonneg $((clock - p_clock)))"
w_stale="$(nonneg $((stale - b_stale)))"
w_received="$(nonneg $((received - b_received)))"

if [ "$d_panics" -ge 3 ]; then
  raise 2 "maintenance job panicked ${d_panics}x since the last poll (see the error log)"
elif [ "$d_panics" -ge 1 ]; then
  raise 1 "maintenance job panicked ${d_panics}x since the last poll (see the error log)"
fi
if [ "$d_clock" -ge 1 ]; then raise 1 "ignored_clock grew by ${d_clock}: a game server clock is wrong"; fi
if [ "$w_stale" -ge 1 ] && [ "$w_received" -gt 0 ] && [ $((w_stale * 100)) -gt "$w_received" ]; then
  raise 2 "ignored_stale grew by ${w_stale} of ${w_received} received in the window (>1 %): highlights are being lost"
elif [ "$d_stale" -ge 1 ]; then
  raise 1 "ignored_stale grew by ${d_stale} since the last poll: highlights are being lost"
fi

# Roll the 15 minute baseline (and restart it if the counters went backwards: process restart).
if [ $((now - b_at)) -ge "$WINDOW_S" ] || [ "$stale" -lt "$b_stale" ] || [ "$received" -lt "$b_received" ]; then
  b_at="$now" b_stale="$stale" b_received="$received"
fi
jq -n --argjson panics "$panics" --argjson stale "$stale" --argjson clock "$clock" \
  --argjson baseline_at "$b_at" --argjson baseline_stale "$b_stale" \
  --argjson baseline_received "$b_received" \
  '{panics: $panics, stale: $stale, clock: $clock, baseline_at: $baseline_at,
    baseline_stale: $baseline_stale, baseline_received: $baseline_received}' >"$STATE_FILE"

if [ "$status" -eq 0 ]; then echo "OK: pending=${pending} panics=${panics} stale=${stale} clock=${clock}"; fi
exit "$status"
