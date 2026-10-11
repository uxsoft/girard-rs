#!/usr/bin/env bash
# Prints the CEF distribution the build used: $CEF_PATH when set, else the
# one cef-dll-sys downloaded for target/<profile>.
set -euo pipefail
profile="${1:-release}"
cd "$(dirname "$0")/.."
if [[ -n "${CEF_PATH:-}" ]]; then
  echo "$CEF_PATH"
  exit 0
fi
dir=$(ls -td target/"$profile"/build/cef-dll-sys-*/out/cef_* 2>/dev/null | head -1)
if [[ -z "$dir" ]]; then
  echo "no CEF distribution under target/$profile; build first" >&2
  exit 1
fi
echo "$dir"
