#!/usr/bin/env bash
# Fills the version and checksums into the cask and PKGBUILD templates in
# packaging/, writing <out-dir>/homebrew/girard.rb and <out-dir>/aur/<pkg>/PKGBUILD.
# <dist-dir> holds the release files and their SHA256SUMS. Without a DMG there
# (an unsigned release has none), the cask is left out.
set -euo pipefail
if [[ $# -ne 3 ]]; then
  echo "usage: $0 <version> <dist-dir> <out-dir>" >&2
  exit 1
fi
version=$1
dist=$2
out=$3
cd "$(dirname "$0")/.."

sum() {
  local hash
  hash=$(awk -v f="$1" '$2 == f || $2 == "*" f { print $1 }' "$dist/SHA256SUMS")
  [[ -n "$hash" ]] || { echo "no checksum for $1 in $dist/SHA256SUMS" >&2; exit 1; }
  echo "$hash"
}
dmg="Girard-$version-macos-arm64.dmg"
macos=""
if [[ -f "$dist/$dmg" ]]; then macos=$(sum "$dmg"); fi
linux=$(sum "girard-$version-linux-x86_64.tar.gz")

render() {
  mkdir -p "$(dirname "$2")"
  sed -e "s/@VERSION@/$version/g" \
    -e "s/@SHA256_MACOS_ARM64@/$macos/g" \
    -e "s/@SHA256_LINUX_X86_64@/$linux/g" "$1" >"$2"
}
if [[ -n "$macos" ]]; then render packaging/homebrew/girard.rb "$out/homebrew/girard.rb"; fi
render packaging/aur/girard-bin/PKGBUILD "$out/aur/girard-bin/PKGBUILD"
render packaging/aur/girard-git/PKGBUILD "$out/aur/girard-git/PKGBUILD"
echo "$out"
