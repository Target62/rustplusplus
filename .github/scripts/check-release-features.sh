#!/usr/bin/env bash
# R-DEV guard: the dev-only `dev-loopback` feature (http loopback upload storage, SEC-211) must
# never reach a release or bundle build.
#
#   check-release-features.sh
#
# Fails when
#   * any workflow other than ci.yml mentions `dev-loopback` or `--all-features` outside a comment
#     (release.yml and update-channels.yml build or ship the installer);
#   * ci.yml passes `--all-features` / `dev-loopback` on a line that builds a bundle
#     (`tauri build`, `tauri-action`, `cargo tauri`, `--bundles`) or builds with `--release`;
#   * the desktop crate's `default` feature set enables `dev-loopback`;
#   * the tauri.conf.json build section references it.
# The guard-proof script assert-release-guard.sh is the one deliberate release-mode use and lives
# in a script file, not in a workflow line.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WF="$ROOT/.github/workflows"
MANIFEST="$ROOT/apps/desktop/src-tauri/Cargo.toml"
CONF="$ROOT/apps/desktop/src-tauri/tauri.conf.json"

fail=0
err() {
  echo "::error::check-release-features: $*"
  fail=1
}

shopt -s nullglob
for f in "$WF"/*.yml "$WF"/*.yaml; do
  base="$(basename "$f")"
  # Strip full-line comments so documentation can mention the feature.
  body="$(grep -v -E '^[[:space:]]*#' "$f" || true)"
  if [ "$base" != "ci.yml" ]; then
    if grep -n -E 'dev-loopback|--all-features' <<<"$body"; then
      err "$base mentions dev-loopback or --all-features; a release/bundle workflow must not"
    fi
  else
    while IFS= read -r line; do
      if [[ "$line" =~ (dev-loopback|--all-features) ]] &&
        [[ "$line" =~ (tauri[[:space:]]+build|tauri-action|cargo[[:space:]]+tauri|--bundles|--release) ]]; then
        err "ci.yml builds a bundle/release with dev-loopback or --all-features: $line"
      fi
    done <<<"$body"
  fi
done

if [ -f "$MANIFEST" ]; then
  # `default = [ ... ]` in [features] must not list dev-loopback.
  if awk '/^\[features\]/{f=1;next} /^\[/{f=0} f' "$MANIFEST" |
    grep -E '^[[:space:]]*default[[:space:]]*=' | grep -q 'dev-loopback'; then
    err "apps/desktop/src-tauri/Cargo.toml: default features enable dev-loopback"
  fi
fi

if [ -f "$CONF" ] && command -v jq >/dev/null 2>&1; then
  if jq -r '[.build.beforeBuildCommand, .build.beforeDevCommand, .build.features] | tostring' "$CONF" |
    grep -q -E 'dev-loopback|all-features'; then
    err "tauri.conf.json build section references dev-loopback or all-features"
  fi
fi

if [ "$fail" -ne 0 ]; then
  exit 1
fi
echo "check-release-features: OK"
