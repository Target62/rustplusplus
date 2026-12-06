#!/usr/bin/env bash
# Single version source: [workspace.package].version in the root Cargo.toml.
# Propagates it to the files that carry their own copy of the version.
#
#   sync-version.sh                 rewrite the copies (tauri.conf.json, package.json files)
#   sync-version.sh --check         exit 1 if any copy differs from the workspace version
#   sync-version.sh --expect vX.Y.Z  with --check: additionally require this release tag name to match
#   sync-version.sh --print         print the workspace version and exit
#
# Copies handled (when the file exists):
#   apps/desktop/src-tauri/tauri.conf.json   .version
#   apps/desktop/package.json                .version
#   apps/admin/package.json                  .version
#   apps/desktop/src-tauri/Cargo.toml        [package] version (separate Cargo package)
# Pre-release versions follow SemVer: 1.4.0-beta.2 (tag v1.4.0-beta.2).
# Windows MSI bundles reject some pre-release identifiers; the NSIS target used by CSL Capture
# accepts any SemVer string.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
MODE="write"
TAG=""
while [ $# -gt 0 ]; do
  case "$1" in
    --check) MODE="check" ;;
    --print) MODE="print" ;;
    --expect)
      TAG="${2:?--expect needs a value}"
      shift
      ;;
    -h | --help)
      sed -n '2,17p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      exit 2
      ;;
  esac
  shift
done

# First `version = "..."` after the [workspace.package] header.
VERSION="$(awk '
  /^\[workspace\.package\]/ { inpkg = 1; next }
  /^\[/ { inpkg = 0 }
  inpkg && /^version[[:space:]]*=/ { gsub(/.*=[[:space:]]*"/, ""); gsub(/".*/, ""); print; exit }
' "$ROOT/Cargo.toml")"
[ -n "$VERSION" ] || {
  echo "could not read [workspace.package].version from Cargo.toml" >&2
  exit 1
}
if ! [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "workspace version '$VERSION' is not SemVer (X.Y.Z[-pre])" >&2
  exit 1
fi

if [ "$MODE" = "print" ]; then
  echo "$VERSION"
  exit 0
fi

status=0
if [ -n "$TAG" ] && [ "$TAG" != "v$VERSION" ]; then
  echo "tag '$TAG' does not match workspace version 'v$VERSION'" >&2
  status=1
fi

json_files=(
  "apps/desktop/src-tauri/tauri.conf.json"
  "apps/desktop/package.json"
  "apps/admin/package.json"
)
for rel in "${json_files[@]}"; do
  f="$ROOT/$rel"
  [ -f "$f" ] || continue
  current="$(python3 -I - "$f" <<'PY'
import json, sys
print(json.load(open(sys.argv[1], encoding="utf-8")).get("version", ""))
PY
)"
  if [ "$current" = "$VERSION" ]; then
    continue
  fi
  if [ "$MODE" = "check" ]; then
    echo "$rel: version '$current' != '$VERSION'" >&2
    status=1
  else
    python3 -I - "$f" "$VERSION" <<'PY'
import json, sys
path, version = sys.argv[1], sys.argv[2]
with open(path, encoding="utf-8") as fh:
    data = json.load(fh)
data["version"] = version
with open(path, "w", encoding="utf-8", newline="\n") as fh:
    json.dump(data, fh, indent=2, ensure_ascii=False)
    fh.write("\n")
PY
    echo "updated $rel -> $VERSION"
  fi
done

tauri_cargo="$ROOT/apps/desktop/src-tauri/Cargo.toml"
if [ -f "$tauri_cargo" ]; then
  current="$(awk '/^\[package\]/{p=1;next} /^\[/{p=0} p && /^version[[:space:]]*=/ {gsub(/.*=[[:space:]]*"/,"");gsub(/".*/,"");print;exit}' "$tauri_cargo")"
  # `version.workspace = true` is not possible across the separate workspace, so it carries a copy.
  if [ -n "$current" ] && [ "$current" != "$VERSION" ]; then
    if [ "$MODE" = "check" ]; then
      echo "apps/desktop/src-tauri/Cargo.toml: version '$current' != '$VERSION'" >&2
      status=1
    else
      sed -i -E '/^\[package\]/,/^\[/ s/^version[[:space:]]*=[[:space:]]*"[^"]*"/version = "'"$VERSION"'"/' "$tauri_cargo"
      echo "updated apps/desktop/src-tauri/Cargo.toml -> $VERSION"
    fi
  fi
fi

if [ "$MODE" = "check" ] && [ "$status" -eq 0 ]; then
  echo "versions consistent: $VERSION"
fi
exit "$status"
