#!/usr/bin/env bash
# Prints the CEF distribution the build of target/<profile> used, as
# cef-dll-sys reported it: under $CEF_PATH when that is set (local Linux
# builds share one download, see scripts/dev-env.sh), else the one it
# downloaded into the build.
set -euo pipefail
profile="${1:-release}"
cd "$(dirname "$0")/.."
output=$(ls -td target/"$profile"/build/cef-dll-sys-*/output 2>/dev/null | head -1)
dir=""
if [[ -n "$output" ]]; then
  dir=$(sed -n 's/^cargo:\{1,2\}metadata=CEF_DIR=//p' "$output" | tail -1)
fi
if [[ -z "$dir" || ! -d "$dir" ]]; then
  echo "no CEF distribution for target/$profile; build first" >&2
  exit 1
fi
echo "$dir"
