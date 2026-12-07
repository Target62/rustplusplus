#!/usr/bin/env bash
# Verify that every CSL_* environment variable read by the backend (services/api and the crates it
# links) appears in env.example, and that env.example documents nothing the code does not read.
#
#   check-env-reference.sh
#
# Checks:
#   1. Every quoted "CSL_*" literal in the scanned source is in env.example (active or commented).
#   2. Every CSL_* name in env.example is read somewhere in the scanned source (stale docs).
#   3. Warning only (never fails): names that appear only in prose (source comments, infra/ docs) and
#      are neither read nor in env.example.
# Exit 1 and list the offending names for checks 1 and 2. Run from anywhere.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
EXAMPLE="$ROOT/infra/deploy/env.example"

# Scanned source: the API plus every workspace crate it links (transitive, non-dev `csl-*`
# dependencies, e.g. csl-storage reads CSL_R2_*). Only quoted literals ("CSL_X") count as reads,
# so constants like `pub const BUCKET: &str = "CSL_R2_BUCKET"` are found too.
scan_dirs=("$ROOT/services/api/src")
seen=" csl-api "
queue=(services/api)
while [ "${#queue[@]}" -gt 0 ]; do
  dir="${queue[0]}"
  queue=("${queue[@]:1}")
  # [dependencies] section only (stops at the next header, so dev-dependencies are skipped).
  deps="$(awk '/^\[/{d=($0=="[dependencies]")} d' "$ROOT/$dir/Cargo.toml" | grep -oE '^csl-[a-z0-9-]+' | sort -u || true)"
  for dep in $deps; do
    case "$seen" in *" $dep "*) continue ;; esac
    seen="$seen$dep "
    if [ -d "$ROOT/crates/$dep/src" ]; then
      scan_dirs+=("$ROOT/crates/$dep/src")
      queue+=("crates/$dep")
    fi
  done
done

# Excluded: CSL_GIT_SHA is a build-time variable (option_env! in main.rs, baked into `--version`
# when the image is built), not a runtime operator setting.
used="$(grep -rhoE '"CSL_[A-Z0-9_]+"' "${scan_dirs[@]}" | tr -d '"' | grep -vx 'CSL_GIT_SHA' | sort -u)"
missing=0
for name in $used; do
  if ! grep -qE "^#?${name}=" "$EXAMPLE"; then
    echo "missing from infra/deploy/env.example: $name" >&2
    missing=1
  fi
done

documented="$(grep -oE '^#?CSL_[A-Z0-9_]+=' "$EXAMPLE" | tr -d '#=' | sort -u)"
for name in $documented; do
  if ! grep -rqE "\"$name\"" "${scan_dirs[@]}"; then
    echo "documented but not read by the backend: $name" >&2
    missing=1
  fi
done

prose="$( { grep -rhoE 'CSL_[A-Z0-9_]+' "${scan_dirs[@]}" "$ROOT/infra" --include="*.rs" --include="*.md" || true; } | grep -vE '_$|^CSL_GIT_SHA$' | sort -u)"
for name in $prose; do
  if ! grep -qx "$name" <<<"$used" && ! grep -qE "^#?${name}=" "$EXAMPLE"; then
    echo "warning: $name appears in source comments/docs but is neither read nor in env.example" >&2
  fi
done

if [ "$missing" -eq 0 ]; then
  roots="$(printf '%s\n' "${scan_dirs[@]}" | sed "s#$ROOT/##" | paste -sd, -)"
  echo "env reference is in sync ($(wc -w <<<"$used") variables; scanned $roots)"
fi
exit "$missing"
