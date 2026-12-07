#!/usr/bin/env bash
# R-DEV proof: `cargo check --release --features dev-loopback` on the desktop crate MUST fail
# with the compile_error! guard in apps/desktop/src-tauri/src/lib.rs. If it succeeds, or fails
# for an unrelated reason, this script fails.
#
#   assert-release-guard.sh
#
# Needs the same prerequisites as the desktop-check job (Tauri system libraries, built frontend
# and sidecar placeholder), because tauri-build runs first.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT/apps/desktop/src-tauri" || exit 2

log="$(mktemp)"
trap 'rm -f "$log"' EXIT

if cargo check --release --locked --features dev-loopback >"$log" 2>&1; then
  cat "$log"
  echo "::error::assert-release-guard: a release build with dev-loopback COMPILED; the guard in src/lib.rs is gone"
  exit 1
fi
if ! grep -q -F 'feature is dev only' "$log" || ! grep -q -F 'dev-loopback' "$log"; then
  tail -40 "$log"
  echo "::error::assert-release-guard: the build failed, but not with the dev-loopback guard message"
  exit 1
fi
echo "assert-release-guard: OK (release build with dev-loopback is rejected by the guard)"
