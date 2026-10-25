#!/usr/bin/env bash
# Installs the Linux app files under <prefix> (e.g. /usr or ~/.local): the
# binary with Chromium's runtime (CEF) in <prefix>/lib/girard, a launcher in
# <prefix>/bin, plus the desktop entry and icons through which desktops show
# the app's icon (they match the window's app id, dev.uxsoft.Girard).
#
# GIRARD_LOCALES lists the Chromium locales to keep (default en-US); pages
# render in any language either way, these only translate Chromium's own
# strings.
set -euo pipefail
if [[ $# -ne 2 ]]; then
  echo "usage: $0 <prefix> <binary>" >&2
  exit 1
fi
prefix=$1
binary=$2
root="$(cd "$(dirname "$0")/.." && pwd)"
id=dev.uxsoft.Girard
res="$root/crates/girard/resources"
icons="$prefix/share/icons/hicolor"
profile=$(basename "$(dirname "$binary")")
cef=$("$root/scripts/cef-dir.sh" "$profile")
lib="$prefix/lib/girard"

# Chromium finds its data next to the executable and libcef.so.
install -Dm755 "$binary" "$lib/girard"
for file in libcef.so libEGL.so libGLESv2.so libvk_swiftshader.so libvulkan.so.1; do
  if [[ -f "$cef/$file" ]]; then
    install -Dm755 "$cef/$file" "$lib/$file"
    strip --strip-unneeded "$lib/$file" 2>/dev/null || true
  fi
done
for file in icudtl.dat v8_context_snapshot.bin snapshot_blob.bin resources.pak \
  chrome_100_percent.pak chrome_200_percent.pak vk_swiftshader_icd.json; do
  if [[ -f "$cef/$file" ]]; then
    install -Dm644 "$cef/$file" "$lib/$file"
  fi
done
for locale in ${GIRARD_LOCALES:-en-US}; do
  install -Dm644 "$cef/locales/$locale.pak" "$lib/locales/$locale.pak"
done
# The launcher runs the binary from its directory, wherever it is installed.
mkdir -p "$prefix/bin"
printf '%s\n' '#!/bin/sh' 'exec "$(dirname "$(readlink -f "$0")")/../lib/girard/girard" "$@"' >"$prefix/bin/girard"
chmod 755 "$prefix/bin/girard"

install -Dm644 "$res/$id.desktop" "$prefix/share/applications/$id.desktop"
install -Dm644 "$res/$id.metainfo.xml" "$prefix/share/metainfo/$id.metainfo.xml"
install -Dm644 "$root/crates/girard/assets/app/icon.svg" "$icons/scalable/apps/$id.svg"
for size in 48 128 256 512; do
  install -Dm644 "$res/icon-$size.png" "$icons/${size}x${size}/apps/$id.png"
done
install -Dm644 "$root/LICENSE" "$prefix/share/licenses/girard/LICENSE"
