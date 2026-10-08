#!/usr/bin/env bash
# Installs the Linux app files under <prefix> (e.g. /usr or ~/.local): the
# binary, plus the desktop entry and icons through which desktops show the
# app's icon (they match the window's app id, dev.uxsoft.Wisp).
set -euo pipefail
if [[ $# -ne 2 ]]; then
  echo "usage: $0 <prefix> <binary>" >&2
  exit 1
fi
prefix=$1
binary=$2
root="$(cd "$(dirname "$0")/.." && pwd)"
id=dev.uxsoft.Wisp
res="$root/crates/wisp/resources"
icons="$prefix/share/icons/hicolor"

install -Dm755 "$binary" "$prefix/bin/wisp"
install -Dm644 "$res/$id.desktop" "$prefix/share/applications/$id.desktop"
install -Dm644 "$res/$id.metainfo.xml" "$prefix/share/metainfo/$id.metainfo.xml"
install -Dm644 "$root/crates/wisp/assets/app/icon.svg" "$icons/scalable/apps/$id.svg"
for size in 48 128 256 512; do
  install -Dm644 "$res/icon-$size.png" "$icons/${size}x${size}/apps/$id.png"
done
install -Dm644 "$root/LICENSE" "$prefix/share/licenses/wisp/LICENSE"
