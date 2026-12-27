#!/bin/bash
# Checks the packaged .dmg by opening a scratch disk image with it. Touches no real disk.
# Uses root for the helper only if that needs no password.
set -euo pipefail
cd "$(dirname "$0")/.."
T=$(mktemp -d "${TMPDIR:-/tmp}/pancake.XXXXXX"); T=$(cd "$T" && pwd -P); M=$T/dmg; DISK=; APP_PID=
mkdir "$M" "$T/Volumes"
ROOT=(); if sudo -n true 2>/dev/null; then ROOT=(sudo -n); fi
fail() { echo "FAIL $*"; exit 1; }
helper() { ${ROOT[@]+"${ROOT[@]}"} bash "$T/helper" "$1" "$(id -u)" "$(id -g)" "$DEV"; }
finish() {
  [[ -z $APP_PID ]] || kill "$APP_PID" 2>/dev/null || true
  [[ -z $DISK ]] || { helper off >/dev/null 2>&1 || true; hdiutil detach -quiet "$DISK" || hdiutil detach -quiet -force "$DISK" || true; }
  hdiutil detach -quiet "$M" || true
  rm -f "$T/disk.img" "$T/volume.img" "$T/sums" "$T/got" "$T/helper" "$T/list"
  ${ROOT[@]+"${ROOT[@]}"} rm -f "$T/log"
  rmdir "$T/Volumes" "$M" "$T" || true
}
trap finish EXIT
hdiutil verify -quiet build/PancakeApfs.dmg
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$M" build/PancakeApfs.dmg
APP="$M/PancakeApfs.app"; BIN="$APP/Contents/MacOS"
[[ -L "$M/Applications" ]] || fail "no Applications link"
codesign --verify --deep --strict "$APP"
if otool -L "$BIN"/* | grep -E '^[[:space:]]' | grep -vE '^[[:space:]]+(/usr/lib/|/System/)'; then fail "needs something that users don't have"; fi
echo "ok   packaged app needs nothing else installed"

# A disk with one NTFS partition, as Windows would lay it out.
python3 Driver/tests-real/make-image.py "$T/volume.img" "$T/sums" >/dev/null
python3 - "$T" <<'P'
import struct, sys
with open(sys.argv[1] + '/volume.img', 'rb') as f: volume = f.read()
mbr = bytearray(512)
mbr[446:462] = struct.pack('<B3sB3sII', 0, b'\xfe\xff\xff', 7, b'\xfe\xff\xff', 2048, len(volume) // 512)
mbr[510:] = b'\x55\xaa'
with open(sys.argv[1] + '/disk.img', 'wb') as f: f.write(mbr + bytes(2047 * 512) + volume)
P
before=$(shasum -a 256 <"$T/disk.img")
DISK=$(hdiutil attach -nomount -readonly -imagekey diskimage-class=CRawDiskImage "$T/disk.img" | awk 'NR==1{print $1}')
DEV=${DISK#/dev/}s1
sleep 1
SECONDS=0; "$BIN/PancakeApfs" --list >"$T/list"
grep -E "^$DEV\|[^|]*\|.*\|macOS$" "$T/list" || { cat "$T/list"; diskutil info "$DEV"; fail "drive not found"; }
[[ $SECONDS -lt 20 ]] || fail "listing took ${SECONDS}s"
echo "ok   app finds the NTFS drive (${SECONDS}s)"

sed -e "s|^VOLUMES=.*|VOLUMES=$T/Volumes|" -e "s|^LOG=.*|LOG=$T/log|" -e "s|^DRIVER=.*|DRIVER=$BIN/pancake-ntfs|" \
  "$APP/Contents/Resources/pancake-helper.sh" >"$T/helper"
[[ $(helper on) == "$DEV OK" ]] || { cat "$T/log"; fail "drive did not open"; }
echo "ok   drive opened ${ROOT[*]:-without root}"
[[ $(ps -o uid= -p "$(pgrep -f "pancake-ntfs serve /dev/r$DEV ")") -eq $(id -u) ]] || fail "driver kept root"
echo "ok   driver runs as the user"
"$BIN/PancakeApfs" --list | grep -qE "^$DEV\|[^|]*\|.*\|PancakeApfs$" || fail "app does not see its own drive"
(cd "$T"/Volumes/* && find . -type f -print0 | xargs -0 shasum -a 256 | sort) >"$T/got"
sort "$T/sums" | cmp - "$T/got" || fail "files differ"
echo "ok   $(wc -l <"$T/got" | tr -d ' ') files identical"
[[ $(helper off) == "$DEV OK" || $(mount | grep -c "localhost:/$DEV ") -eq 0 ]] || fail "drive did not close"
! pgrep -f "pancake-ntfs serve /dev/r$DEV " >/dev/null || fail "driver still running"
[[ $before == "$(shasum -a 256 <"$T/disk.img")" ]] || fail "disk changed"
echo "ok   drive closed, disk unchanged"

[[ $(helper write) == "$DEV FAIL protected" ]] || { cat "$T/log"; fail "a write-protected disk was not refused"; }
hdiutil detach -quiet "$DISK"
DISK=$(hdiutil attach -nomount -imagekey diskimage-class=CRawDiskImage "$T/disk.img" | awk 'NR==1{print $1}')
DEV=${DISK#/dev/}s1
sleep 1
[[ $(helper write) == "$DEV OK" ]] || { cat "$T/log"; fail "drive did not open for changes"; }
"$BIN/PancakeApfs" --list | grep -qE "^$DEV\|[^|]*\|.*\|PancakeApfs, changes allowed$" || fail "app does not see that changes are allowed"
V=$(echo "$T"/Volumes/*)
mkdir "$V/new"; cp "$BIN/pancake-ntfs" "$V/new/copy"; echo changed >"$V/small.txt"; rm "$V/empty"
[[ $(helper on) == "$DEV OK" ]] || { cat "$T/log"; fail "did not go back to read-only"; }
V=$(echo "$T"/Volumes/*)
cmp "$BIN/pancake-ntfs" "$V/new/copy" && [[ $(cat "$V/small.txt") == changed && ! -e "$V/empty" ]] || fail "changes are wrong"
if (: >"$V/no") 2>/dev/null; then fail "wrote to a read-only drive"; fi
[[ $(helper write) == "$DEV OK" ]] || { cat "$T/log"; fail "did not allow changes again"; }
echo last >"$(echo "$T"/Volumes/*)/last"
# Like Eject in Finder. The driver must notice and let go of the disk.
diskutil unmount "$(echo "$T"/Volumes/*)" >/dev/null || ${ROOT[@]+"${ROOT[@]}"} umount "$(echo "$T"/Volumes/*)"
for _ in $(seq 60); do pgrep -f "pancake-ntfs serve /dev/r$DEV " >/dev/null || break; sleep 0.1; done
! pgrep -f "pancake-ntfs serve /dev/r$DEV " >/dev/null || fail "driver keeps an ejected disk"
hdiutil detach -quiet "$DISK"; DISK=
dd if="$T/disk.img" of="$T/volume.img" bs=1048576 skip=1 2>/dev/null
python3 Driver/tests-real/check-image.py "$T/volume.img"
"$BIN/pancake-ntfs" info "$T/volume.img" | grep -q 'dirty: false' || fail "still marked for checking"
[[ $("$BIN/pancake-ntfs" cat "$T/volume.img" last) == last ]] || fail "last change is missing"
echo "ok   changes reach the disk, and it is clean after ejecting"

"$BIN/PancakeApfs" & APP_PID=$!
sleep 5
[[ ${CI:-} != true ]] || screencapture -x build/screenshot.png || echo "no screenshot"
kill -0 "$APP_PID" || fail "app closed"
echo "ok   app starts and stays open"
