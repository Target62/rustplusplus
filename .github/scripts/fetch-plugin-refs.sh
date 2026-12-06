#!/usr/bin/env bash
# Download the reference assemblies needed to compile the Oxide/Carbon plugin:
#   1. Rust Dedicated Server managed DLLs via SteamCMD (app 258550, anonymous login)
#   2. Oxide.Rust release (overlays Oxide.*.dll and the patched Assembly-CSharp.dll)
#
#   fetch-plugin-refs.sh <output-dir>
#
# Result: <output-dir>/managed/*.dll (the full server download is deleted afterwards so only
# ~100-200 MB are cached). Environment overrides:
#   OXIDE_REPO        GitHub repository of Oxide.Rust (default OxideMod/Oxide.Rust)
#   OXIDE_ASSET       release asset name (default Oxide.Rust-linux.zip, fallback Oxide.Rust.zip)
#   RUST_APP_ID       Steam app id (default 258550)
#   STEAMCMD_RETRIES  attempts for the (flaky) SteamCMD download (default 3)
set -euo pipefail

OUT="${1:?usage: fetch-plugin-refs.sh <output-dir>}"
OXIDE_REPO="${OXIDE_REPO:-OxideMod/Oxide.Rust}"
OXIDE_ASSET="${OXIDE_ASSET:-Oxide.Rust-linux.zip}"
RUST_APP_ID="${RUST_APP_ID:-258550}"
RETRIES="${STEAMCMD_RETRIES:-3}"

mkdir -p "$OUT/managed"
OUT="$(cd "$OUT" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

echo "::group::SteamCMD"
if [ "$(id -u)" -eq 0 ]; then SUDO=""; else SUDO="sudo"; fi
$SUDO apt-get update -qq
$SUDO apt-get install -y -qq --no-install-recommends lib32gcc-s1 lib32stdc++6 unzip ca-certificates curl >/dev/null
# The Rust server is several GB; free space on hosted runners first (best effort).
$SUDO rm -rf /usr/local/lib/android /opt/ghc /usr/share/swift /opt/hostedtoolcache/CodeQL 2>/dev/null || true

mkdir -p "$WORK/steamcmd"
curl -fsSL https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz | tar -xz -C "$WORK/steamcmd"

ok=0
for attempt in $(seq 1 "$RETRIES"); do
  if "$WORK/steamcmd/steamcmd.sh" +force_install_dir "$WORK/server" +login anonymous \
    +app_update "$RUST_APP_ID" validate +quit; then
    if [ -d "$WORK/server/RustDedicated_Data/Managed" ]; then
      ok=1
      break
    fi
  fi
  echo "SteamCMD attempt $attempt/$RETRIES failed; retrying" >&2
  sleep $((attempt * 10))
done
echo "::endgroup::"
[ "$ok" -eq 1 ] || {
  echo "SteamCMD did not produce RustDedicated_Data/Managed" >&2
  exit 1
}

cp "$WORK"/server/RustDedicated_Data/Managed/*.dll "$OUT/managed/"
rm -rf "$WORK/server"

echo "::group::Oxide.Rust ($OXIDE_REPO)"
got=0
for asset in "$OXIDE_ASSET" Oxide.Rust.zip; do
  if curl -fsSL -o "$WORK/oxide.zip" "https://github.com/$OXIDE_REPO/releases/latest/download/$asset"; then
    got=1
    break
  fi
done
[ "$got" -eq 1 ] || {
  echo "could not download an Oxide.Rust release from $OXIDE_REPO" >&2
  exit 1
}
mkdir -p "$WORK/oxide"
unzip -q -o "$WORK/oxide.zip" -d "$WORK/oxide"
# The zip contains RustDedicated_Data/Managed/*.dll; flatten whatever .dll files it ships.
find "$WORK/oxide" -path '*Managed*' -name '*.dll' -exec cp -f {} "$OUT/managed/" \;
echo "::endgroup::"

for required in Oxide.Core.dll Oxide.Rust.dll Assembly-CSharp.dll Newtonsoft.Json.dll; do
  [ -f "$OUT/managed/$required" ] || {
    echo "missing reference assembly: $required" >&2
    exit 1
  }
done
echo "reference assemblies: $(find "$OUT/managed" -name '*.dll' | wc -l) files in $OUT/managed"
