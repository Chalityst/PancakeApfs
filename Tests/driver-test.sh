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

# A scratch disk image with one NTFS partition, as Windows would lay it out.
python3 - <<'P'
import struct
size = 32 * 2048
mbr = bytearray(512)
mbr[446:462] = struct.pack('<B3sB3sII', 0, b'\xfe\xff\xff', 7, b'\xfe\xff\xff', 2048, size)
mbr[510:] = b'\x55\xaa'
with open('build/test.img', 'rb') as volume, open('build/disk.img', 'wb') as disk:
    disk.write(mbr + bytes(2048 * 512 - 512) + volume.read())
P
DISK=$(hdiutil attach -imagekey diskimage-class=CRawDiskImage build/disk.img | awk 'NR==1{print $1}')
trap 'hdiutil detach -quiet "$DISK" || true; hdiutil detach -quiet "$M"' EXIT
sleep 3
diskutil list "$DISK"; mount | grep -i ntfs || true
SECONDS=0
"$APP/Contents/MacOS/PancakeApfs" --list | tee build/list.txt
echo "listing took ${SECONDS}s"
grep -E '^disk[0-9]+s1\|Test\|.*\|read-only$' build/list.txt
[[ $(wc -l < build/list.txt) -eq 1 && $SECONDS -lt 10 ]]
echo "ok   app finds the NTFS drive, and only that"

"$APP/Contents/MacOS/PancakeApfs" & pid=$!
sleep 12
screencapture -x build/screenshot.png || echo "no screenshot"
kill -0 "$pid"; echo "ok   app starts and stays open"
kill "$pid"; wait "$pid" 2>/dev/null || true
