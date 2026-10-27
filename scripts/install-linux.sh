#!/usr/bin/env bash
# Installs a release build for the current user, with the desktop entry and
# icons that give it its app icon (Wayland finds both through the app id).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release -p girard
data="${XDG_DATA_HOME:-$HOME/.local/share}"
icons="$data/icons/hicolor"

scripts/install-files.sh "$HOME/.local" target/release/girard

command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$icons" || true
echo "Installed to ~/.local/bin/girard (make sure it's on PATH)"
