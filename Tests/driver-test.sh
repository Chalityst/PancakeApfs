#!/bin/bash
# Checks the packaged .dmg and its driver against a scratch NTFS image file.
set -euo pipefail
cd "$(dirname "$0")/.."
hdiutil verify -quiet build/PancakeApfs.dmg
M=$(mktemp -d)
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$M" build/PancakeApfs.dmg
trap 'hdiutil detach -quiet "$M"' EXIT
APP="$M/PancakeApfs.app"
test -L "$M/Applications"
codesign --verify --deep --strict "$APP"
dd if=/dev/zero of=build/test.img bs=1m count=32 2>/dev/null
build/driver/mkntfs -F -Q -L Test build/test.img >/dev/null
"$APP/Contents/MacOS/ntfs-3g.probe" --readwrite build/test.img
echo "ok   packaged driver accepts a writable NTFS image"
code=0; "$APP/Contents/MacOS/ntfs-3g.probe" --readwrite Package.swift 2>/dev/null || code=$?
[[ $code -ne 0 ]]; echo "ok   packaged driver refuses a non-NTFS file ($code)"
"$APP/Contents/MacOS/ntfs-3g" --version 2>&1 | grep -i 'ntfs-3g'
"$APP/Contents/MacOS/PancakeApfs" & pid=$!
sleep 8
screencapture -x build/screenshot.png || echo "no screenshot"
kill -0 "$pid"; echo "ok   app starts and stays open"
kill "$pid"; wait "$pid" 2>/dev/null || true
