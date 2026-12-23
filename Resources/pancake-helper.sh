#!/bin/bash
# Runs as root. Usage: pancake-helper.sh rw|ro UID GID diskXsY [diskXsY ...]
# Prints one line per drive: "diskXsY OK" or "diskXsY FAIL <reason>".
# It never removes hiberfil.sys and never clears a dirty NTFS journal.

DISKUTIL=/usr/sbin/diskutil
MOUNT=/sbin/mount
UMOUNT=/sbin/umount
PLUTIL=/usr/bin/plutil
PGREP=/usr/bin/pgrep
VOLUMES=/Volumes
LOG=/var/log/pancakeapfs.log
DRIVER_DIR="$(cd "$(dirname "$0")/../MacOS" 2>/dev/null && pwd)"

[[ $# -ge 4 ]] || exit 64
MODE=$1; OWNER=$2; GROUP=$3
shift 3
[[ $MODE == rw || $MODE == ro ]] || exit 64
[[ $OWNER =~ ^[0-9]+$ && $GROUP =~ ^[0-9]+$ ]] || exit 64

DRIVER=
if [[ -x $DRIVER_DIR/ntfs-3g && -x $DRIVER_DIR/ntfs-3g.probe ]]; then DRIVER=$DRIVER_DIR; fi

info() { "$DISKUTIL" info -plist "/dev/$1" | "$PLUTIL" -extract "$2" raw -o - - 2>/dev/null; }
mounted_line() { "$MOUNT" | grep "^/dev/$1 on "; }
restore() { "$DISKUTIL" mount "/dev/$1" >>"$LOG" 2>&1; }

make_writable() {
  local dev=$1 name point code
  [[ -n $DRIVER ]] || { echo "$dev FAIL driver"; return; }
  if mounted_line "$dev" | grep -qi fuse; then echo "$dev OK"; return; fi
  [[ $(info "$dev" FilesystemType) == ntfs ]] || { echo "$dev FAIL notntfs"; return; }

  name=$(info "$dev" VolumeName | tr -d '\000-\037,/:\\')
  case "$name" in ''|.*) name="NTFS-$dev" ;; esac

  if mounted_line "$dev" >/dev/null; then
    "$DISKUTIL" unmount "/dev/$dev" >>"$LOG" 2>&1 || { echo "$dev FAIL busy"; return; }
  fi

  "$DRIVER/ntfs-3g.probe" --readwrite "/dev/$dev" >>"$LOG" 2>&1
  code=$?
  if [[ $code -ne 0 ]]; then restore "$dev"; echo "$dev FAIL $code"; return; fi

  point="$VOLUMES/$name"
  [[ -e $point ]] && point="$VOLUMES/$name-$dev"
  mkdir "$point" 2>>"$LOG" || { restore "$dev"; echo "$dev FAIL mountpoint"; return; }

  # norecover: refuse to mount instead of discarding the Windows journal.
  "$DRIVER/ntfs-3g" \
    -o "volname=$name,local,norecover,windows_names,noatime,big_writes,auto_xattr,uid=$OWNER,gid=$GROUP,umask=022" \
    "/dev/$dev" "$point" >>"$LOG" 2>&1
  code=$?
  if [[ $code -ne 0 ]]; then
    rmdir "$point" 2>/dev/null
    restore "$dev"
    echo "$dev FAIL $code"
    return
  fi
  if mounted_line "$dev" | grep -q 'read-only'; then echo "$dev FAIL readonly"; return; fi
  echo "$dev OK"
}

make_readonly() {
  local dev=$1 line point i
  line=$(mounted_line "$dev")
  if grep -qi fuse <<<"$line"; then
    point=${line#"/dev/$dev on "}
    point=${point% (*}
    "$UMOUNT" "$point" >>"$LOG" 2>&1 || { echo "$dev FAIL busy"; return; }
    # ntfs-3g may still be flushing. Never let two drivers use one volume.
    for ((i = 0; i < 60; i++)); do
      "$PGREP" -f "ntfs-3g .*/dev/$dev( |\$)" >/dev/null || break
      sleep 0.5
    done
    [[ $i -lt 60 ]] || { echo "$dev FAIL flushing"; return; }
    rmdir "$point" 2>/dev/null
  elif [[ -n $line ]]; then
    echo "$dev OK"; return
  fi
  if restore "$dev"; then echo "$dev OK"; else echo "$dev FAIL remount"; fi
}

for dev in "$@"; do
  [[ $dev =~ ^disk[0-9]+s[0-9]+$ ]] || { echo "invalid FAIL device"; continue; }
  if [[ $MODE == rw ]]; then make_writable "$dev"; else make_readonly "$dev"; fi
done
exit 0
