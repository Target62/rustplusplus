#!/usr/bin/env bash
# F-58 / F-64: poll the read-only monitor endpoints and print one line per breached threshold.
# Thresholds and actions: docs/release/ops-alerting.md. No monitoring stack: run from cron, a
# Fly scheduled machine or any CI scheduler, and alert on a non-zero exit or on the output.
#
#   CSL_API_URL=https://api.example.invalid CSL_MONITOR_TOKEN=<csl_mon_... credential> \
#     infra/deploy/poll-admin-alerts.sh
#   infra/deploy/poll-admin-alerts.sh --self-test     # status-code mapping against a local fake
#
# Environment (placeholders only; never commit real values):
#   CSL_API_URL        base URL of the API (no trailing slash)
#   CSL_MONITOR_TOKEN  read-only monitoring credential (ADR-0016, `csl_mon_<id>.<secret>`). It can
#                      read GET /v1/monitor/storage and /v1/monitor/telemetry and nothing else; it
#                      lives up to 90 days and needs no refresh. Read it from the scheduler's
#                      secret store. Create, rotate and revoke: "Credential" in
#                      docs/release/ops-alerting.md. The token is never printed or put on argv.
#   STATE_FILE         previous counters (default ${TMPDIR:-/tmp}/csl-alert-state.json)
#   WARN_AGE_S / PAGE_AGE_S   verifier backlog age thresholds, default 600 / 1800
#   EXPIRY_WARN_DAYS   warn when the credential expires sooner than this, default 14
#
# Run every 1-5 minutes (the API allows 30 requests per credential per minute; one poll is 2).
# Counters are process-local and reset on restart; a decrease is treated as a restart (delta 0).
# The stale-telemetry page rule uses a rolling 15 minute baseline.
#
# Exit status: 0 ok, 1 warn, 2 page, 3 could not poll (treat as page: the API is down or
# unreachable). HTTP 401 (credential revoked, expired or wrong) and 403 (wrong route) are 2; 429
# (polling too fast) is 1, and later polls are skipped until its Retry-After has passed.
set -euo pipefail

self_test() {
  command -v python3 >/dev/null || { echo "python3 required for --self-test" >&2; exit 3; }
  local dir port fails=0 srv_pid
  dir="$(mktemp -d)"
  python3 - "$dir" <<'PY' &
import http.server, json, os, sys, time
d = sys.argv[1]
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        mode = open(os.path.join(d, "mode")).read().split()
        code = int(mode[0])
        days = float(mode[1]) if len(mode) > 1 else 30
        auth = self.headers.get("Authorization", "")
        if auth != "Bearer csl_mon_selftest":
            code = 401
        now = int(time.time() * 1000)
        if self.path == "/v1/monitor/storage":
            body = {"sha256_pending": 2, "sha256_oldest_pending_at": now - int(float(mode[2]) * 1000) if len(mode) > 2 else None,
                    "maintenance_job_panics": 0}
        elif self.path == "/v1/monitor/telemetry":
            body = {"totals": {"received": 100, "ignored_stale": 0, "ignored_clock": 0}}
        else:
            code, body = 404, {}
        body = {k: v for k, v in body.items() if v is not None}
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("X-CSL-Credential-Expires-At", str(now + int(days * 86400000)))
        if code == 429:
            self.send_header("Retry-After", "7")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
srv = http.server.HTTPServer(("127.0.0.1", 0), H)
open(os.path.join(d, "port"), "w").write(str(srv.server_address[1]))
srv.serve_forever()
PY
  srv_pid=$!
  trap 'kill "$srv_pid" 2>/dev/null || true; rm -rf "$dir"' RETURN
  for _ in $(seq 1 50); do [ -s "$dir/port" ] && break; sleep 0.1; done
  port="$(cat "$dir/port")"

  # run <name> <mode file content> <token> <expected exit> <expected output substring>
  run() {
    local name="$1" mode="$2" tok="$3" want_rc="$4" want_txt="$5" out rc
    echo "$mode" >"$dir/mode"
    rc=0
    out="$(CSL_API_URL="http://127.0.0.1:${port}" CSL_MONITOR_TOKEN="$tok" \
      STATE_FILE="$dir/state.json" "$0" 2>&1)" || rc=$?
    if [ "$rc" = "$want_rc" ] && grep -qF -- "$want_txt" <<<"$out" && ! grep -q "csl_mon_" <<<"$out"; then
      echo "ok   $name (exit $rc: $out)"
    else
      echo "FAIL $name (want exit $want_rc and '$want_txt', got exit $rc: $out)"
      fails=$((fails + 1))
    fi
  }
  rm -f "$dir/state.json"
  run "200 healthy" "200 30" csl_mon_selftest 0 "OK:"
  run "200 expiring in 3 days" "200 3" csl_mon_selftest 1 "expires in 3 days"
  run "200 backlog 40 min" "200 30 2400" csl_mon_selftest 2 "verifier backlog"
  run "401 bad credential" "200 30" csl_mon_wrong 2 "credential rejected"
  run "403 wrong route" "403" csl_mon_selftest 2 "wrong route"
  run "429 polling too fast" "429" csl_mon_selftest 1 "polling too fast"
  run "429 backoff skips the poll" "200 30" csl_mon_selftest 0 "SKIP"
  rm -f "$dir/state.json" "${dir}/state.json.retry"
  run "503 could not poll" "503" csl_mon_selftest 3 "cannot poll"
  if [ "$fails" -ne 0 ]; then echo "self-test FAILED: ${fails}"; return 1; fi
  echo "self-test passed"
}

if [ "${1:-}" = "--self-test" ]; then
  self_test
  exit $?
fi

: "${CSL_API_URL:?set CSL_API_URL}"
: "${CSL_MONITOR_TOKEN:?set CSL_MONITOR_TOKEN}"
STATE_FILE="${STATE_FILE:-${TMPDIR:-/tmp}/csl-alert-state.json}"
RETRY_FILE="${STATE_FILE}.retry"
WARN_AGE_S="${WARN_AGE_S:-600}"
PAGE_AGE_S="${PAGE_AGE_S:-1800}"
EXPIRY_WARN_DAYS="${EXPIRY_WARN_DAYS:-14}"
WINDOW_S=900

command -v curl >/dev/null || { echo "curl required" >&2; exit 3; }
command -v jq >/dev/null || { echo "jq required" >&2; exit 3; }

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Back off after a 429 until its Retry-After has passed (no alert while waiting).
if [ -f "$RETRY_FILE" ]; then
  until_s="$(cat "$RETRY_FILE" 2>/dev/null || echo 0)"
  case "$until_s" in '' | *[!0-9]*) until_s=0 ;; esac
  if [ "$(date +%s)" -lt "$until_s" ]; then
    echo "SKIP: backing off after HTTP 429 for $((until_s - $(date +%s)))s more (Retry-After)"
    exit 0
  fi
  rm -f "$RETRY_FILE"
fi

# get <path> <name>: body in $tmp/<name>.body, headers in $tmp/<name>.hdr. Returns after
# printing a page/warn line and exiting for any status other than 200. The token goes through a
# header file on stdin, not argv, so it is not visible in `ps`, and is never printed.
get() {
  local code retry
  code="$(curl -sS --max-time 20 -D "$tmp/$2.hdr" -o "$tmp/$2.body" -w '%{http_code}' \
    -H @- "${CSL_API_URL}$1" <<<"Authorization: Bearer ${CSL_MONITOR_TOKEN}" 2>/dev/null)" || code=000
  case "$code" in
    200) return 0 ;;
    401) echo "PAGE: monitoring credential rejected (HTTP 401: revoked, expired or wrong); create a new one, see ops-alerting.md"; exit 2 ;;
    403) echo "PAGE: wrong route for this credential (HTTP 403 on $1; old script?)"; exit 2 ;;
    429)
      retry="$(tr -d '\r' <"$tmp/$2.hdr" | sed -n 's/^[Rr]etry-[Aa]fter:[[:space:]]*//p' | head -n1)"
      case "$retry" in '' | *[!0-9]*) retry=60 ;; esac
      echo $(($(date +%s) + retry)) >"$RETRY_FILE"
      echo "WARN: polling too fast (HTTP 429); backing off ${retry}s (Retry-After)"
      exit 1
      ;;
    *) echo "PAGE: cannot poll the monitor endpoints (HTTP ${code} on $1: API down or unreachable)"; exit 3 ;;
  esac
}

get /v1/monitor/storage storage
get /v1/monitor/telemetry tele
storage="$(cat "$tmp/storage.body")"
tele="$(cat "$tmp/tele.body")"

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

# Credential lifetime: X-CSL-Credential-Expires-At is Unix ms.
exp_ms="$(tr -d '\r' <"$tmp/storage.hdr" | sed -n 's/^[Xx]-[Cc][Ss][Ll]-[Cc]redential-[Ee]xpires-[Aa]t:[[:space:]]*//p' | head -n1)"
case "$exp_ms" in
  '' | *[!0-9]*) ;;
  *)
    left_s=$((exp_ms / 1000 - now))
    if [ "$left_s" -lt $((EXPIRY_WARN_DAYS * 86400)) ]; then
      raise 1 "monitoring credential expires in $((left_s / 86400)) days: rotate it (ops-alerting.md, Credential)"
    fi
    ;;
esac

# Verifier backlog: age of the oldest clip still waiting for its SHA-256.
if [ -n "$oldest" ]; then
  # Unix ms in the API; an ISO-8601 string is also accepted.
  case "$oldest" in
    *[!0-9]*) oldest_s="$(date -d "$oldest" +%s 2>/dev/null || echo "$now")" ;;
    *) oldest_s=$((oldest / 1000)) ;;
  esac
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
