#!/usr/bin/env bash
# Bumps the workspace version, commits and tags v<version>. Without a version,
# bumps the patch number (what .github/workflows/bump.yml runs on every push to
# master). Pushing the tag (`git push --follow-tags`) starts
# .github/workflows/release.yml and .github/workflows/testflight.yml.
set -euo pipefail
if [[ $# -gt 1 || ($# -eq 1 && ! "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+$) ]]; then
  echo "usage: $0 [x.y.z]" >&2
  exit 1
fi
cd "$(dirname "$0")/.."
if [[ $# -eq 1 ]]; then
  version=$1
else
  current=$(scripts/version.sh)
  version="${current%.*}.$((${current##*.} + 1))"
fi
[[ "$(git branch --show-current)" == master ]] || { echo "not on master" >&2; exit 1; }
[[ -z "$(git status --porcelain)" ]] || { echo "working tree not clean" >&2; exit 1; }
git rev-parse -q --verify "refs/tags/v$version" >/dev/null && { echo "v$version already exists" >&2; exit 1; }

# The version line under [workspace.package], which scripts/version.sh
# reads. (perl: same on macOS and Linux)
perl -0pi -e "s/^(\[workspace\.package\]\n(?:[^\[\n].*\n|\n)*?)version = \".*?\"/\${1}version = \"$version\"/m" Cargo.toml
[[ "$(scripts/version.sh)" == "$version" ]] || { echo "couldn't set the version in Cargo.toml" >&2; exit 1; }
metainfo=crates/girard/resources/dev.uxsoft.Girard.metainfo.xml
grep -q "release version=\"$version\"" "$metainfo" ||
  perl -pi -e "s|<releases>|<releases>\n    <release version=\"$version\" date=\"$(date +%F)\"/>|" "$metainfo"
# Girard for iOS: CI passes the version too, this keeps local builds in step.
perl -pi -e "s/^MARKETING_VERSION = .*/MARKETING_VERSION = $version/" apps/ios/Config/Base.xcconfig
cargo update --workspace
git commit -am "Release v$version"
git tag -a "v$version" -m "Girard $version"
echo "Tagged v$version. Publish with: git push --follow-tags"
