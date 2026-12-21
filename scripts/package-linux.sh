#!/usr/bin/env bash
# Builds the Linux release files in target/dist: a tarball, a .deb (needs
# cargo-deb) and an AppImage (downloads linuxdeploy if needed).
#
# The tarball holds girard-<v>-linux-<arch>/{bin,lib,share}, a prefix to copy
# under /usr or ~/.local. With bin/ at its top, mise's github: backend
# (`mise use -g github:uxsoft/girard-rs`) puts bin/girard on PATH as it is.
#
# `package-linux.sh tarball` builds only the tarball.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(scripts/version.sh)
arch=$(uname -m)
dist=target/dist
tools=target/tools
id=dev.uxsoft.Girard
mkdir -p "$dist" "$tools"

cargo build --release --locked -p girard

# stage <prefix>: the app's files under <prefix>, the binary stripped.
stage() {
  rm -rf "$1"
  scripts/install-files.sh "$1" target/release/girard
  strip --strip-unneeded "$1/lib/girard/girard"
}

# Tarball: girard-<v>-linux-<arch>/{bin,lib,share}
name="girard-$version-linux-$arch"
stage "target/stage/$name"
tar -C target/stage -czf "$dist/$name.tar.gz" "$name"
echo "$dist/$name.tar.gz"
if [[ "${1:-}" == tarball ]]; then exit 0; fi

# The .deb and the AppImage pack a /usr tree (the .deb's from
# [package.metadata.deb] in crates/girard/Cargo.toml).
usr=target/stage/deb/usr
stage "$usr"
case "$arch" in x86_64) deb_arch=amd64 ;; aarch64) deb_arch=arm64 ;; *) deb_arch=$arch ;; esac
cargo deb -p girard --no-build --output "$dist/girard_${version}_$deb_arch.deb"

# AppImage around the same tree. The system's graphics stack stays outside.
linuxdeploy=$(command -v linuxdeploy || echo "$tools/linuxdeploy-$arch.AppImage")
if [[ ! -x "$linuxdeploy" ]]; then
  curl -fsSL -o "$linuxdeploy" \
    "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-$arch.AppImage"
  chmod +x "$linuxdeploy"
fi
appdir="target/stage/Girard.AppDir"
rm -rf "$appdir"
mkdir -p "$appdir"
cp -a "$usr" "$appdir/usr"
# appimagetool looks for the AppStream file under its older name.
cp "$appdir/usr/share/metainfo/$id.metainfo.xml" "$appdir/usr/share/metainfo/$id.appdata.xml"
icon="target/stage/$id.png"
cp crates/girard/resources/icon-256.png "$icon"
# APPIMAGE_EXTRACT_AND_RUN: works without FUSE (containers, CI).
# NO_APPSTREAM: appimagetool's check fetches the metadata's URLs, so it is
# validated offline here instead.
if command -v appstreamcli >/dev/null; then
  appstreamcli validate --no-net "$appdir/usr/share/metainfo/$id.metainfo.xml"
fi
APPIMAGE_EXTRACT_AND_RUN=1 NO_APPSTREAM=1 LDAI_OUTPUT="$dist/Girard-$version-$arch.AppImage" \
  "$linuxdeploy" --appdir "$appdir" \
  --executable "$appdir/usr/lib/girard/girard" \
  --desktop-file "$appdir/usr/share/applications/$id.desktop" \
  --icon-file "$icon" \
  --output appimage
echo "$dist/Girard-$version-$arch.AppImage"
