#!/bin/bash
# Run on macOS after build-driver.sh. Creates build/PancakeApfs.dmg
set -euo pipefail
cd "$(dirname "$0")"
swift build -c release
rm -rf build/dmg
mkdir -p build/dmg
APP=build/dmg/PancakeApfs.app
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$(swift build -c release --show-bin-path)/PancakeApfs" "$APP/Contents/MacOS/"
cp build/driver/ntfs-3g build/driver/ntfs-3g.probe "$APP/Contents/MacOS/"
cp build/driver/ntfs-3g-LICENSE.txt Resources/pancake-helper.sh "$APP/Contents/Resources/"
cp Resources/Info.plist "$APP/Contents/"
for f in ntfs-3g ntfs-3g.probe; do codesign --force --sign - "$APP/Contents/MacOS/$f"; done
codesign --force --sign - "$APP"
codesign --verify --deep --strict "$APP"
ln -s /Applications build/dmg/Applications
hdiutil create -volname PancakeApfs -srcfolder build/dmg -format UDZO -ov build/PancakeApfs.dmg
echo "Built build/PancakeApfs.dmg"
