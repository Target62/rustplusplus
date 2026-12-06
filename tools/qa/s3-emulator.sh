#!/usr/bin/env bash
# S3 emulator (moto server) for storage/uploader tests. R2 is S3-compatible; see ADR-0009.
#
#   s3-emulator.sh start [port]    install moto into tools/.venv if needed, start it, create bucket
#   s3-emulator.sh stop [port]     stop the emulator started on <port>
#   s3-emulator.sh status [port]   exit 0 if running; prints the env exports
#   s3-emulator.sh env [port]      print `export ...` lines only (use: eval "$(s3-emulator.sh env)")
#
# Default port 5102. Environment: CSL_S3_TEST_BUCKET (csl-qa-test).
# Exports: CSL_S3_TEST_ENDPOINT, CSL_S3_TEST_ACCESS_KEY, CSL_S3_TEST_SECRET_KEY,
#          CSL_S3_TEST_BUCKET, CSL_S3_TEST_REGION (+ AWS_* equivalents).
# Keys are dummy values that only the emulator accepts; no real credentials are involved.
set -euo pipefail
# shellcheck source=tools/qa/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

ACTION="${1:-}"
PORT="${2:-5102}"
BUCKET="${CSL_S3_TEST_BUCKET:-csl-qa-test}"
RUN_DIR="$CACHE_DIR/s3-emulator"
PID_FILE="$RUN_DIR/moto-$PORT.pid"
LOG_FILE="$RUN_DIR/moto-$PORT.log"
ENDPOINT="http://127.0.0.1:$PORT"

usage() {
  sed -n '2,11p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit "${1:-2}"
}

print_env() {
  cat <<EOF
export CSL_S3_TEST_ENDPOINT='$ENDPOINT'
export CSL_S3_TEST_ACCESS_KEY='csl-qa-access'
export CSL_S3_TEST_SECRET_KEY='csl-qa-secret'
export CSL_S3_TEST_BUCKET='$BUCKET'
export CSL_S3_TEST_REGION='us-east-1'
export AWS_ACCESS_KEY_ID='csl-qa-access'
export AWS_SECRET_ACCESS_KEY='csl-qa-secret'
export AWS_DEFAULT_REGION='us-east-1'
EOF
}

is_up() {
  curl -fsS -o /dev/null --max-time 2 "$ENDPOINT/moto-api/" 2>/dev/null
}

ensure_venv() {
  if [[ ! -x "$VENV_DIR/bin/moto_server" ]]; then
    have python3 || die "python3 not found"
    log "creating venv $VENV_DIR and installing moto[server] (one-time)"
    python3 -m venv "$VENV_DIR"
    "$VENV_DIR/bin/pip" install --quiet --disable-pip-version-check 'moto[server]>=5' >&2
  fi
}

create_bucket() {
  AWS_ACCESS_KEY_ID=csl-qa-access AWS_SECRET_ACCESS_KEY=csl-qa-secret \
    "$VENV_DIR/bin/python" -I - "$ENDPOINT" "$BUCKET" <<'PY'
import sys
import boto3
from botocore.exceptions import ClientError

endpoint, bucket = sys.argv[1], sys.argv[2]
s3 = boto3.client("s3", endpoint_url=endpoint, region_name="us-east-1")
try:
    s3.create_bucket(Bucket=bucket)
except ClientError as e:
    if e.response["Error"]["Code"] not in ("BucketAlreadyOwnedByYou", "BucketAlreadyExists"):
        raise
PY
}

cmd_start() {
  mkdir -p "$RUN_DIR"
  if is_up; then
    log "moto already running on port $PORT"
  else
    ensure_venv
    log "starting moto server on port $PORT"
    nohup "$VENV_DIR/bin/moto_server" -H 127.0.0.1 -p "$PORT" >"$LOG_FILE" 2>&1 &
    echo $! >"$PID_FILE"
    for _ in $(seq 1 60); do
      is_up && break
      sleep 0.5
    done
    is_up || die "moto did not start; see $LOG_FILE"
  fi
  create_bucket
  log "bucket '$BUCKET' ready at $ENDPOINT"
  print_env
}

cmd_stop() {
  if [[ -f "$PID_FILE" ]]; then
    pid="$(cat "$PID_FILE")"
    if kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      for _ in $(seq 1 20); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.25
      done
      kill -9 "$pid" 2>/dev/null || true
    fi
    rm -f "$PID_FILE"
    log "stopped moto on port $PORT"
  elif is_up; then
    die "moto on port $PORT was not started by this script (no pid file); not stopping it"
  else
    log "nothing to stop on port $PORT"
  fi
}

cmd_status() {
  if is_up; then
    log "running on port $PORT"
    print_env
  else
    log "not running on port $PORT"
    exit 1
  fi
}

case "$ACTION" in
  start) cmd_start ;;
  stop) cmd_stop ;;
  status) cmd_status ;;
  env) print_env ;;
  -h | --help | help) usage 0 ;;
  *) usage 2 ;;
esac
