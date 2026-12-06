#!/usr/bin/env bash
# Upload extra files (SBOMs, checksums) to the DRAFT GitHub release for a tag.
# Draft releases are not addressable by tag name, so the release id is looked up first.
#
#   release-attach.sh <tag> <file>...
#
# Requires: gh (authenticated via GH_TOKEN), GITHUB_REPOSITORY. Existing assets with the same
# name are replaced.
set -euo pipefail

RELEASE_TAG="${1:?usage: release-attach.sh <tag> <file>...}"
shift
[ $# -gt 0 ] || {
  echo "no files to attach" >&2
  exit 1
}
REPO="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY not set}"

id="$(gh api "repos/$REPO/releases" --paginate \
  --jq ".[] | select(.tag_name == \"$RELEASE_TAG\") | .id" | head -n1)"
[ -n "$id" ] || {
  echo "no release (draft or published) found for tag $RELEASE_TAG" >&2
  exit 1
}
echo "release id: $id"

for file in "$@"; do
  name="$(basename "$file")"
  existing="$(gh api "repos/$REPO/releases/$id/assets" --paginate \
    --jq ".[] | select(.name == \"$name\") | .id")"
  for asset in $existing; do
    gh api --method DELETE "repos/$REPO/releases/assets/$asset"
  done
  echo "uploading $name"
  gh api --method POST \
    -H "Content-Type: application/octet-stream" \
    --input "$file" \
    "https://uploads.github.com/repos/$REPO/releases/$id/assets?name=$name" >/dev/null
done
