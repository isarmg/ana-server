#!/usr/bin/env bash
set -euo pipefail

export GIT_NO_REPLACE_OBJECTS=1
release="$1"
[[ "$RELEASE_TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
tag_ref="refs/tags/$RELEASE_TAG"
[[ "$(git cat-file -t "$tag_ref")" == tag ]]
[[ "$(git rev-parse --verify "$tag_ref")" == "$TESTED_TAG_OBJECT" ]]
[[ "$(git rev-parse --verify "${tag_ref}^{commit}")" == "$TESTED_REVISION" ]]
[[ "$(git rev-parse HEAD)" == "$TESTED_REVISION" ]]

version="${RELEASE_TAG#v}"
notes="docs/releases/$version.md"
test -f "$notes"
archive="ana-server-$version-linux-x86_64.tar.gz"
checksums="$release/SHA256SUMS"
[[ -f "$release/$archive" && ! -L "$release/$archive" && -f "$checksums" && ! -L "$checksums" ]]
[[ "$TESTED_ARCHIVE_SHA256" =~ ^[0-9a-f]{64}$ ]]
cmp -s "$checksums" <(printf '%s  %s\n' "$TESTED_ARCHIVE_SHA256" "$archive")
(cd "$release" && sha256sum --check --strict SHA256SUMS)

if gh release view "$RELEASE_TAG" >/dev/null 2>&1; then
  echo "Refusing to reuse or overwrite existing release $RELEASE_TAG" >&2
  exit 1
fi
gh release create "$RELEASE_TAG" "$release/$archive" "$checksums" \
  --verify-tag --notes-file "$notes" --title "$RELEASE_TAG"
