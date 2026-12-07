#!/usr/bin/env bash
# SEC-216 guard for the Tauri updater configuration.
#
#   check-updater-config.sh
#
# Fails when
#   * tauri-plugin-updater is a dependency of apps/desktop/src-tauri but plugins.updater.pubkey
#     in tauri.conf.json is empty (the plugin would be enabled with a placeholder key);
#   * any updater endpoint is not an https:// URL;
#   * dangerousInsecureTransportProtocol is set anywhere in the updater config.
# While the plugin is not linked the updater config is inert and an empty pubkey is allowed.
# The private signing key lives only in CI secrets (TAURI_SIGNING_PRIVATE_KEY); never in the repo.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CONF="$ROOT/apps/desktop/src-tauri/tauri.conf.json"
MANIFEST="$ROOT/apps/desktop/src-tauri/Cargo.toml"

if [ ! -f "$CONF" ]; then
  echo "check-updater-config: $CONF not found; nothing to check"
  exit 0
fi
command -v jq >/dev/null 2>&1 || {
  echo "check-updater-config: jq is required" >&2
  exit 2
}

fail=0
err() {
  echo "::error::check-updater-config: $*"
  fail=1
}

linked=0
if grep -Eq '^[[:space:]]*tauri-plugin-updater([[:space:]]|\.|=)' "$MANIFEST" 2>/dev/null; then
  linked=1
fi

pubkey="$(jq -r '.plugins.updater.pubkey // ""' "$CONF")"
if [ "$linked" -eq 1 ] && [ -z "$pubkey" ]; then
  err "tauri-plugin-updater is a dependency but plugins.updater.pubkey is empty"
fi

# Every endpoint must be https.
while IFS= read -r url; do
  [ -z "$url" ] && continue
  case "$url" in
    https://*) ;;
    *) err "updater endpoint is not https: $url" ;;
  esac
done < <(jq -r '.plugins.updater.endpoints // [] | .[]' "$CONF")

# No insecure transport anywhere in the updater section.
if jq -e '[.plugins.updater | .. | objects | keys[] | select(test("dangerousInsecureTransportProtocol"; "i"))] | length > 0' "$CONF" >/dev/null 2>&1; then
  err "dangerousInsecureTransportProtocol must not be set in plugins.updater"
fi

if [ "$fail" -ne 0 ]; then
  exit 1
fi
if [ "$linked" -eq 1 ]; then
  echo "updater config OK (plugin linked, pubkey set, endpoints https)"
else
  echo "updater config OK (plugin not linked: inert; endpoints https)"
fi
