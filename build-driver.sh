#!/bin/bash
# Compiles ntfs-3g into build/driver. Needs macFUSE, autoconf, automake, libtool, pkgconf and libgcrypt.
# Only needed to build PancakeApfs, not to use it.
set -euo pipefail
cd "$(dirname "$0")"
VERSION=2026.9.28
SHA=8a75293f07bf40df5701d296de32a4cb0e46d6ae135abb4f41b438df9868a390
export MACOSX_DEPLOYMENT_TARGET=13.0
export PKG_CONFIG_PATH="/usr/local/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
mkdir -p build/driver build/src
curl -fsSL -o build/ntfs-3g.tar.gz "https://github.com/tuxera/ntfs-3g/archive/refs/tags/$VERSION.tar.gz"
echo "$SHA  build/ntfs-3g.tar.gz" | shasum -a 256 -c -
tar -xzf build/ntfs-3g.tar.gz -C build/src --strip-components 1
OUT=$PWD/build/driver
cd build/src
./autogen.sh
./configure --with-fuse=external --disable-shared --enable-static --disable-plugins --disable-ldconfig
make -j"$(sysctl -n hw.ncpu)"
cp src/ntfs-3g src/ntfs-3g.probe ntfsprogs/mkntfs "$OUT/"
cp COPYING "$OUT/ntfs-3g-LICENSE.txt"
cd "$OUT"
for f in ntfs-3g ntfs-3g.probe mkntfs; do
  otool -L "$f"
  # Fail if the app would depend on Homebrew or anything else that users don't have.
  if otool -L "$f" | tail -n +2 | grep -vE '^[[:space:]]+(/usr/lib/|/System/|/usr/local/lib/libfuse)'; then
    echo "error: $f has an unexpected dependency"; exit 1
  fi
done
