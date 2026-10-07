#!/usr/bin/env bash
# Builds target/<profile>/Zedpilot.app around the zedpilot binary.
set -euo pipefail
profile="${1:-release}"
cd "$(dirname "$0")/.."
if [[ "$profile" == "release" ]]; then cargo build --release -p zedpilot; else cargo build -p zedpilot; fi
app="target/$profile/Zedpilot.app"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$profile/zedpilot" "$app/Contents/MacOS/zedpilot"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Zedpilot</string>
  <key>CFBundleDisplayName</key><string>Zedpilot</string>
  <key>CFBundleIdentifier</key><string>dev.zedpilot.Zedpilot</string>
  <key>CFBundleExecutable</key><string>zedpilot</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
codesign --force --sign - "$app" >/dev/null 2>&1 || true
echo "$app"
