#!/usr/bin/env bash
# Builds the Linux release files in target/dist: a tarball of the /usr tree,
# a .deb (needs cargo-deb) and an AppImage (downloads linuxdeploy if needed).
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
dist=target/dist
tools=target/tools
id=dev.uxsoft.Girard
mkdir -p "$dist" "$tools"

cargo build --release --locked -p girard

# Tarball: girard-<v>-linux-<arch>/usr/...
name="girard-$version-linux-$arch"
stage="target/stage/$name"
rm -rf "$stage"
scripts/install-files.sh "$stage/usr" target/release/girard
strip --strip-unneeded "$stage/usr/lib/girard/girard"
tar -C target/stage -czf "$dist/$name.tar.gz" "$name"
echo "$dist/$name.tar.gz"

# The .deb packs the same tree (see [package.metadata.deb]).
rm -rf target/stage/deb
cp -a "$stage" target/stage/deb

# .deb, from [package.metadata.deb] in crates/girard/Cargo.toml.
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
cp -a "$stage" "$appdir"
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
