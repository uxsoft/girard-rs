#!/usr/bin/env bash
# Prints the CEF distribution the build of target/<profile> used, as
# cef-dll-sys reported it: under $CEF_PATH when that is set (local Linux
# builds share one download, see scripts/dev-env.sh), else the one it
# downloaded into the build.
set -euo pipefail
profile="${1:-release}"
cd "$(dirname "$0")/.."
# The build script's output: build/cef-dll-sys/<hash>/run/stdout in the
# build-dir layout Cargo 1.100 made the default, build/cef-dll-sys-<hash>/output
# before it. The newest run wins.
shopt -s nullglob
outputs=(target/"$profile"/build/cef-dll-sys/*/run/stdout target/"$profile"/build/cef-dll-sys-*/output)
shopt -u nullglob
dir=""
if (( ${#outputs[@]} )); then
  output=$(ls -td "${outputs[@]}" | head -1)
  dir=$(sed -n 's/^cargo:\{1,2\}metadata=CEF_DIR=//p' "$output" | tail -1)
fi
if [[ -z "$dir" || ! -d "$dir" ]]; then
  echo "no CEF distribution for target/$profile; build first" >&2
  exit 1
fi
echo "$dir"
