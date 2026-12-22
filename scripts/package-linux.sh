#!/usr/bin/env bash
# Builds the Linux release tarball in target/dist.
#
# The tarball holds girard-<v>-linux-<arch>/{bin,lib,share}, a prefix to copy
# under /usr or ~/.local. With bin/ at its top, mise's github: backend
# (`mise use -g github:uxsoft/girard-rs`) puts bin/girard on PATH as it is.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(scripts/version.sh)
arch=$(uname -m)
dist=target/dist
mkdir -p "$dist"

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
