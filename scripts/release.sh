#!/usr/bin/env bash
# Bumps the workspace version, commits and tags v<version>. Pushing the tag
# (`git push --follow-tags`) starts .github/workflows/release.yml.
set -euo pipefail
if [[ $# -ne 1 || ! "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "usage: $0 <x.y.z>" >&2
  exit 1
fi
version=$1
cd "$(dirname "$0")/.."
[[ "$(git branch --show-current)" == master ]] || { echo "not on master" >&2; exit 1; }
[[ -z "$(git status --porcelain)" ]] || { echo "working tree not clean" >&2; exit 1; }
git rev-parse -q --verify "refs/tags/v$version" >/dev/null && { echo "v$version already exists" >&2; exit 1; }

# The first version line is [workspace.package]'s. (perl: same on macOS and Linux)
perl -0pi -e "s/^version = \".*?\"/version = \"$version\"/m" Cargo.toml
metainfo=crates/wisp/resources/dev.uxsoft.Wisp.metainfo.xml
grep -q "release version=\"$version\"" "$metainfo" ||
  perl -pi -e "s|<releases>|<releases>\n    <release version=\"$version\" date=\"$(date +%F)\"/>|" "$metainfo"
cargo update --workspace
git commit -am "Release v$version"
git tag -a "v$version" -m "Wisp $version"
echo "Tagged v$version. Publish with: git push --follow-tags"
