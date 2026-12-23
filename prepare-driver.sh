#!/bin/bash
# Downloads ntfs-3g and generates its configure script, as build/ntfs-3g-src.tar.gz.
# Works on Linux or macOS. Needs autoconf, automake, libtool, pkg-config and libgcrypt's development files.
set -euo pipefail
cd "$(dirname "$0")"
VERSION=2026.9.28
SHA=8a75293f07bf40df5701d296de32a4cb0e46d6ae135abb4f41b438df9868a390
mkdir -p build/src
curl -fsSL --retry 3 -o build/ntfs-3g.tar.gz "https://github.com/tuxera/ntfs-3g/archive/refs/tags/$VERSION.tar.gz"
echo "$SHA  build/ntfs-3g.tar.gz" | shasum -a 256 -c -
tar -xzf build/ntfs-3g.tar.gz -C build/src --strip-components 1
(cd build/src && ./autogen.sh)
test -x build/src/configure
tar -czf build/ntfs-3g-src.tar.gz -C build/src .
