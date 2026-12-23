#!/bin/bash
# Run on macOS. Creates build/PancakeApfs.app
set -euo pipefail
cd "$(dirname "$0")"
swift build -c release
rm -rf build/PancakeApfs.app
APP=build/PancakeApfs.app
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$(swift build -c release --show-bin-path)/PancakeApfs" "$APP/Contents/MacOS/"
cp Resources/pancake-helper.sh "$APP/Contents/Resources/"
cp Resources/Info.plist "$APP/Contents/"
codesign --force --sign - "$APP"
echo "Built $APP"
