#!/bin/bash
# Run on macOS after prepare-driver.sh. Compiles ntfs-3g into build/driver. Needs macFUSE.
# Only needed to build PancakeApfs, not to use it.
set -euo pipefail
cd "$(dirname "$0")"
export MACOSX_DEPLOYMENT_TARGET=13.0
export PKG_CONFIG_PATH="/usr/local/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
mkdir -p build/driver build/mac
tar -xzf build/ntfs-3g-src.tar.gz -C build/mac
OUT=$PWD/build/driver
cd build/mac
# Ignore Homebrew's libintl, which users of the app do not have.
ac_cv_header_libintl_h=no ./configure --with-fuse=external --disable-crypto --disable-shared --enable-static --disable-plugins --disable-ldconfig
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
