#!/usr/bin/env bash
# Prints the workspace version: `version` under [workspace.package] in the
# root Cargo.toml. Every script and workflow that needs the release version
# (the bundles, the packages, release.yml, testflight.yml) reads it here.
set -euo pipefail
cargo_toml="$(dirname "$0")/../Cargo.toml"
version=$(awk '
  /^\[/ { in_package = ($0 == "[workspace.package]") }
  in_package && /^version *= *"/ { sub(/^version *= *"/, ""); sub(/".*/, ""); print; exit }
' "$cargo_toml")
[[ -n "$version" ]] || { echo "no [workspace.package] version in $cargo_toml" >&2; exit 1; }
echo "$version"
