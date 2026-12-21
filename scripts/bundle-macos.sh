#!/usr/bin/env bash
# Builds target/<profile>/Girard.app around the girard binary, with Chromium
# (the Chromium Embedded Framework and its helper apps, which run the same
# binary). Signs it with $APPLE_SIGNING_IDENTITY (Developer ID, hardened
# runtime) when set, and ad hoc otherwise.
set -euo pipefail
profile="${1:-release}"
cd "$(dirname "$0")/.."
if [[ "$profile" == "release" ]]; then cargo build --release --locked -p girard; else cargo build -p girard; fi
app="target/$profile/Girard.app"
version=$(scripts/version.sh)
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$profile/girard" "$app/Contents/MacOS/girard"

# Chromium: the framework, and one helper app per process kind. CEF finds
# "<executable> Helper.app" and its " (GPU)", " (Renderer)" and " (Plugin)"
# variants next to the framework.
cef=$(scripts/cef-dir.sh "$profile")
frameworks="$app/Contents/Frameworks"
mkdir -p "$frameworks"
cp -R "$cef/Chromium Embedded Framework.framework" "$frameworks/"
for kind in "" " (GPU)" " (Renderer)" " (Plugin)"; do
  helper="$frameworks/girard Helper$kind.app"
  suffix=$(echo "$kind" | tr -d ' ()' | tr '[:upper:]' '[:lower:]')
  mkdir -p "$helper/Contents/MacOS"
  cp "target/$profile/girard" "$helper/Contents/MacOS/girard Helper$kind"
  cat > "$helper/Contents/Info.plist" <<HELPER
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>girard Helper$kind</string>
  <key>CFBundleExecutable</key><string>girard Helper$kind</string>
  <key>CFBundleIdentifier</key><string>dev.uxsoft.Girard.helper${suffix:+.$suffix}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
HELPER
done

# AppIcon.icns from the pre-rendered tile (scripts/gen-icons.sh).
tile=crates/girard/resources/icon-macos-1024.png
iconset="$(mktemp -d)/AppIcon.iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$tile" --out "$iconset/icon_${size}x${size}.png" >/dev/null
  sips -z $((size * 2)) $((size * 2)) "$tile" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"
rm -rf "$(dirname "$iconset")"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Girard</string>
  <key>CFBundleDisplayName</key><string>Girard</string>
  <key>CFBundleIdentifier</key><string>dev.uxsoft.Girard</string>
  <key>CFBundleExecutable</key><string>girard</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
# Inside out: the framework, the helpers, then the app.
entitlements=crates/girard/resources/entitlements.plist
sign() {
  if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
    codesign --force --options runtime --timestamp --entitlements "$entitlements" \
      --sign "$APPLE_SIGNING_IDENTITY" "$1"
  else
    codesign --force --entitlements "$entitlements" --sign - "$1"
  fi
}
for lib in "$frameworks/Chromium Embedded Framework.framework/Libraries/"*.dylib; do
  if [[ -e "$lib" ]]; then sign "$lib"; fi
done
sign "$frameworks/Chromium Embedded Framework.framework"
for helper in "$frameworks/"*Helper*.app; do
  sign "$helper"
done
sign "$app"
# Apple Silicon kills a process whose signature is broken.
codesign --verify --deep --strict "$app"
echo "$app"
