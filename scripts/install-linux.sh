#!/usr/bin/env bash
# Installs a release build for the current user, with the desktop entry and
# icons that give it its app icon (Wayland finds both through the app id).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release -p wisp
id=dev.uxsoft.Wisp
res=crates/wisp/resources
data="${XDG_DATA_HOME:-$HOME/.local/share}"
icons="$data/icons/hicolor"

install -Dm755 target/release/wisp "$HOME/.local/bin/wisp"
install -Dm644 "$res/$id.desktop" "$data/applications/$id.desktop"
install -Dm644 crates/wisp/assets/app/icon.svg "$icons/scalable/apps/$id.svg"
for size in 48 128 256 512; do
  install -Dm644 "$res/icon-$size.png" "$icons/${size}x${size}/apps/$id.png"
done

# Remove an install from before the rename to Wisp.
old=dev.zedpilot.Zedpilot
rm -f "$HOME/.local/bin/zedpilot" "$data/applications/$old.desktop" \
  "$icons/scalable/apps/$old.svg" "$icons"/*/apps/"$old.png"

command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$icons" || true
echo "Installed to ~/.local/bin/wisp (make sure it's on PATH)"
