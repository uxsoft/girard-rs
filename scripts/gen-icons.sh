#!/usr/bin/env bash
# Renders crates/zedpilot/assets/app/icon.svg into the per-platform app icons
# in crates/zedpilot/resources/. Needs rsvg-convert and ImageMagick.
set -euo pipefail
cd "$(dirname "$0")/.."
svg=crates/zedpilot/assets/app/icon.svg
out=crates/zedpilot/resources
mkdir -p "$out"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# Full-bleed squares: Linux icon theme, X11 window icon, Windows .ico.
for size in 16 32 48 64 128 256 512 1024; do
  rsvg-convert -w "$size" -h "$size" "$svg" -o "$out/icon-$size.png"
done
magick "$out"/icon-{16,32,48,64,128,256}.png "$out/icon.ico"

# macOS tile: the art at 824px in a rounded rect, centred on a transparent
# 1024px canvas, like the system's own icons.
rsvg-convert -w 824 -h 824 "$svg" -o "$tmp/art.png"
magick -size 824x824 xc:none -fill white -draw "roundrectangle 0,0 823,823 185,185" "$tmp/mask.png"
magick "$tmp/art.png" "$tmp/mask.png" -alpha off -compose CopyOpacity -composite "$tmp/tile.png"
magick -size 1024x1024 xc:none "$tmp/tile.png" -gravity center -compose over -composite \
  "$out/icon-macos-1024.png"

echo "wrote $out"
