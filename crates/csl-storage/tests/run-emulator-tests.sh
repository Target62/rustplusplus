#!/usr/bin/env bash
# Start a moto S3 server on port 5101, run the emulator-backed integration tests, stop moto.
#
# Requires a venv with `moto[server]`:
#   python3 -m venv "$MOTO_VENV" && "$MOTO_VENV/bin/pip" install 'moto[server]'
# Override: MOTO_VENV (default /tmp/a06-venv), MOTO_PORT (default 5101), EXTRA_CARGO_ARGS.
set -euo pipefail

MOTO_VENV="${MOTO_VENV:-/tmp/a06-venv}"
MOTO_PORT="${MOTO_PORT:-5101}"
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"

if [ ! -x "$MOTO_VENV/bin/moto_server" ]; then
  echo "moto_server not found in $MOTO_VENV; creating venv and installing moto[server]..." >&2
  python3 -m venv "$MOTO_VENV"
  "$MOTO_VENV/bin/pip" install -q 'moto[server]'
fi

"$MOTO_VENV/bin/moto_server" -H 127.0.0.1 -p "$MOTO_PORT" >/tmp/moto-"$MOTO_PORT".log 2>&1 &
MOTO_PID=$!
trap 'kill "$MOTO_PID" 2>/dev/null || true; wait "$MOTO_PID" 2>/dev/null || true' EXIT

for _ in $(seq 1 50); do
  if curl -s -o /dev/null "http://127.0.0.1:$MOTO_PORT/"; then break; fi
  sleep 0.2
done

export CSL_S3_TEST_ENDPOINT="http://127.0.0.1:$MOTO_PORT"
# moto does not verify presigned signatures; botocore (installed with moto) is used as an
# independent SigV4 oracle for the SEC-006 signed-length tests (tests/sigv4_oracle.py).
export CSL_SIGV4_PYTHON="$MOTO_VENV/bin/python"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
cd "$ROOT"
# shellcheck disable=SC2086
cargo test -p csl-storage --test s3_emulator ${EXTRA_CARGO_ARGS:-} -- --nocapture --test-threads=1
# The uploader's end-to-end tests also use the emulator when the variable is set.
# shellcheck disable=SC2086
if [ -d crates/csl-uploader/tests ]; then
  cargo test -p csl-uploader --tests ${EXTRA_CARGO_ARGS:-} -- --test-threads=1
fi
