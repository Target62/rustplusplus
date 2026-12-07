#!/usr/bin/env bash
# Verify that every CSL_* environment variable read by the backend appears in env.example.
#
#   check-env-reference.sh
#
# Exit 1 and list the missing names otherwise. Run from anywhere.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
EXAMPLE="$ROOT/infra/deploy/env.example"

# Excluded: CSL_GIT_SHA is a build-time variable (option_env! in main.rs, baked into `--version`
# when the image is built), not a runtime operator setting.
used="$(grep -rhoE '"CSL_[A-Z0-9_]+"' "$ROOT/services/api/src" | tr -d '"' | grep -vx 'CSL_GIT_SHA' | sort -u)"
missing=0
for name in $used; do
  # Skip names that only occur inside error strings / tests as sub-strings of longer names.
  if ! grep -qE "^#?${name}=" "$EXAMPLE"; then
    echo "missing from infra/deploy/env.example: $name" >&2
    missing=1
  fi
done

# And the reverse: documented CSL_* names that the code no longer reads (stale docs).
documented="$(grep -oE '^#?CSL_[A-Z0-9_]+=' "$EXAMPLE" | tr -d '#=' | sort -u)"
for name in $documented; do
  if ! grep -rqE "\"$name\"" "$ROOT/services/api/src"; then
    echo "documented but not read by the backend: $name" >&2
    missing=1
  fi
done

if [ "$missing" -eq 0 ]; then
  echo "env reference is in sync ($(wc -w <<<"$used") variables)"
fi
exit "$missing"
