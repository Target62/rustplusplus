#!/usr/bin/env bash
# R-DEV proof: `cargo check --release --features dev-loopback` MUST fail with a compile_error!
# guard, both for csl-uploader (crates/csl-uploader/src/lib.rs, SEC-304c) and for the desktop
# crate (apps/desktop/src-tauri/src/lib.rs; its feature enables csl-uploader/dev-loopback, so the
# uploader guard may fire first). If either build succeeds, or fails for an unrelated reason,
# this script fails.
#
# Limit (review R-07): because the desktop feature enables csl-uploader/dev-loopback, the uploader
# guard fires before the desktop crate compiles, so this build cannot prove that the desktop's own
# guard exists. That is pinned statically instead: tests/integration/tests/security_round3.rs
# `sec3_ok_211` requires the `#[cfg(all(feature = "dev-loopback", not(debug_assertions)))]`
# `compile_error!` in apps/desktop/src-tauri/src/lib.rs.
#
#   assert-release-guard.sh
#
# Needs the same prerequisites as the desktop-check job (Tauri system libraries, built frontend
# and sidecar placeholder), because tauri-build runs first.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
log="$(mktemp)"
trap 'rm -f "$log"' EXIT

cd "$ROOT" || exit 2
if cargo check --release --locked -p csl-uploader --features dev-loopback >"$log" 2>&1; then
  cat "$log"
  echo "::error::assert-release-guard: a release build of csl-uploader with dev-loopback COMPILED; the guard in crates/csl-uploader/src/lib.rs is gone"
  exit 1
fi
if ! grep -q -F 'feature of csl-uploader is dev only' "$log"; then
  tail -40 "$log"
  echo "::error::assert-release-guard: the csl-uploader build failed, but not with the dev-loopback guard message"
  exit 1
fi

cd "$ROOT/apps/desktop/src-tauri" || exit 2

if cargo check --release --locked --features dev-loopback >"$log" 2>&1; then
  cat "$log"
  echo "::error::assert-release-guard: a release build with dev-loopback COMPILED; the guard in src/lib.rs is gone"
  exit 1
fi
if ! grep -q -E 'feature (of csl-uploader )?is dev only' "$log" || ! grep -q -F 'dev-loopback' "$log"; then
  tail -40 "$log"
  echo "::error::assert-release-guard: the build failed, but not with the dev-loopback guard message"
  exit 1
fi
echo "assert-release-guard: OK (release builds of csl-uploader and the desktop with dev-loopback are rejected by a guard)"
