#!/usr/bin/env bash
# Packs target/release/Girard.app (scripts/bundle-macos.sh) into
# target/dist/Girard-<v>-macos-<arch>.dmg. With $APPLE_SIGNING_IDENTITY it signs
# the DMG; with the App Store Connect API key variables it also notarizes and
# staples it:
#   APPLE_API_KEY_PATH (the .p8 file), APPLE_API_KEY_ID, APPLE_API_ISSUER_ID
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m) # arm64 or x86_64
app=target/release/Girard.app
dmg="target/dist/Girard-$version-macos-$arch.dmg"
[[ -d "$app" ]] || { echo "$app missing; run scripts/bundle-macos.sh first" >&2; exit 1; }
mkdir -p target/dist

# The window shows the app next to an Applications link to drag it onto.
src=$(mktemp -d)
trap 'rm -rf "$src"' EXIT
cp -R "$app" "$src/"
ln -s /Applications "$src/Applications"
rm -f "$dmg"
hdiutil create -volname Girard -srcfolder "$src" -fs HFS+ -format UDZO -ov "$dmg" >/dev/null

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$dmg"
fi
if [[ -n "${APPLE_API_KEY_PATH:-}" && -n "${APPLE_API_KEY_ID:-}" && -n "${APPLE_API_ISSUER_ID:-}" ]]; then
  xcrun notarytool submit "$dmg" --wait \
    --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID"
  xcrun stapler staple "$dmg"
fi
echo "$dmg"
