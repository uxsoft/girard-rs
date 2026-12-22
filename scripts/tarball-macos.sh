#!/usr/bin/env bash
# Packs target/release/Girard.app (scripts/bundle-macos.sh) into
# target/dist/girard-<v>-macos-<arch>.tar.gz for mise's github: backend
# (`mise use -g github:uxsoft/girard-rs`): girard-<v>-macos-<arch>/Girard.app
# and bin/girard, a launcher mise puts on PATH. The app keeps its bundle
# path, so Chromium finds its framework and helpers.
#
# Run after scripts/dmg-macos.sh: the app was signed when it was bundled, and
# when the DMG was notarized (the APPLE_API_* variables are set) this staples
# the app's ticket too. Files mise downloads carry no quarantine flag, so
# Gatekeeper does not check them on first launch either way.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(scripts/version.sh)
arch=$(uname -m) # arm64 or x86_64
app=target/release/Girard.app
name="girard-$version-macos-$arch"
tarball="target/dist/$name.tar.gz"
[[ -d "$app" ]] || { echo "$app missing; run scripts/bundle-macos.sh first" >&2; exit 1; }
mkdir -p target/dist

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$name/bin"
cp -R "$app" "$stage/$name/"
if [[ -n "${APPLE_API_KEY_PATH:-}" && -n "${APPLE_API_KEY_ID:-}" && -n "${APPLE_API_ISSUER_ID:-}" ]]; then
  xcrun stapler staple "$stage/$name/Girard.app" ||
    echo "::warning::Couldn't staple Girard.app; Gatekeeper checks it online instead"
fi
# A script, not a symlink: mise refuses links that leave the bin directory.
printf '%s\n' '#!/bin/sh' \
  'exec "$(dirname "$(readlink -f "$0")")/../Girard.app/Contents/MacOS/girard" "$@"' \
  >"$stage/$name/bin/girard"
chmod 755 "$stage/$name/bin/girard"

rm -f "$tarball"
# COPYFILE_DISABLE: no ._* files, which would break the app's signature.
COPYFILE_DISABLE=1 tar -C "$stage" -czf "$tarball" "$name"
echo "$tarball"
