#!/bin/bash
# Run on macOS with Rust installed. Creates build/PancakeApfs.dmg
set -euo pipefail
cd "$(dirname "$0")"
export MACOSX_DEPLOYMENT_TARGET=13.0
swift build -c release
cargo build --release --manifest-path Driver/Cargo.toml
rm -rf build/dmg
mkdir -p build/dmg
APP=build/dmg/PancakeApfs.app
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$(swift build -c release --show-bin-path)/PancakeApfs" "$APP/Contents/MacOS/"
cp Driver/target/release/pancake-ntfs "$APP/Contents/MacOS/"
cp Resources/pancake-helper.sh Resources/AppIcon.icns "$APP/Contents/Resources/"
cp Resources/Info.plist "$APP/Contents/"
codesign --force --sign - "$APP/Contents/MacOS/pancake-ntfs"
codesign --force --sign - "$APP"
codesign --verify --deep --strict "$APP"
ln -s /Applications build/dmg/Applications
hdiutil create -volname PancakeApfs -srcfolder build/dmg -format UDZO -ov build/PancakeApfs.dmg
echo "Built build/PancakeApfs.dmg"
