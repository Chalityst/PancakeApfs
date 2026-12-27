#!/bin/bash
# Runs as root. Usage: pancake-helper.sh on|off UID GID diskXsY [diskXsY ...]
# "on" opens drives with PancakeApfs's own driver, read-only. "off" gives them back to macOS.
# Prints one line per drive: "diskXsY OK" or "diskXsY FAIL <reason>".

DISKUTIL=/usr/sbin/diskutil
MOUNT=/sbin/mount
UMOUNT=/sbin/umount
PLUTIL=/usr/bin/plutil
PGREP=/usr/bin/pgrep
VOLUMES=/Volumes
LOG=/var/log/pancakeapfs.log
DRIVER="$(cd "$(dirname "$0")/../MacOS" 2>/dev/null && pwd)/pancake-ntfs"

[[ $# -ge 4 ]] || exit 64
MODE=$1; OWNER=$2; GROUP=$3
shift 3
[[ $MODE == on || $MODE == off ]] || exit 64
[[ $OWNER =~ ^[0-9]+$ && $GROUP =~ ^[0-9]+$ ]] || exit 64

info() { "$DISKUTIL" info -plist "/dev/$1" | "$PLUTIL" -extract "$2" raw -o - - 2>/dev/null; }
apple_line() { "$MOUNT" | grep "^/dev/$1 on "; }
own_line() { "$MOUNT" | grep "^localhost:/$1 on "; }
restore() { "$DISKUTIL" mount "/dev/$1" >>"$LOG" 2>&1; }

stop_server() {
  local pid i
  for pid in $("$PGREP" -f "pancake-ntfs serve /dev/r$1 "); do
    kill "$pid" 2>/dev/null
    for ((i = 0; i < 50; i++)); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
  done
}

give_up() { stop_server "$1"; restore "$1"; echo "$1 FAIL $2"; }

turn_on() {
  local dev=$1 name point out pid port i
  [[ -x $DRIVER ]] || { echo "$dev FAIL driver"; return; }
  if own_line "$dev" >/dev/null; then echo "$dev OK"; return; fi
  # The second name is used when Paragon's driver is installed.
  case "$(info "$dev" FilesystemType)" in ntfs|ufsd_NTFS) ;; *) echo "$dev FAIL notntfs"; return ;; esac

  name=$(info "$dev" VolumeName | tr -d '\000-\037/:\\')
  case "$name" in ''|.*) name="NTFS-$dev" ;; esac

  if apple_line "$dev" >/dev/null; then
    "$DISKUTIL" unmount "/dev/$dev" >>"$LOG" 2>&1 || { echo "$dev FAIL busy"; return; }
  fi
  stop_server "$dev" # left over if the drive was ejected in Finder

  # The server opens the disk as root, then continues as the user.
  out=$(mktemp) || { give_up "$dev" server; return; }
  nohup "$DRIVER" serve "/dev/r$dev" "$OWNER:$GROUP" </dev/null >"$out" 2>&1 &
  pid=$!
  disown "$pid" # no message when it is stopped
  for ((i = 0; i < 300; i++)); do
    port=$(awk '/^port [0-9]+$/{print $2}' "$out")
    [[ -n $port ]] && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.1
  done
  cat "$out" >>"$LOG"
  if [[ -z $port ]]; then
    if grep -q 'not permitted' "$out"; then i=denied; else i=server; fi
    rm -f "$out"; give_up "$dev" "$i"; return
  fi
  rm -f "$out"

  point="$VOLUMES/$name"
  rmdir "$point" 2>/dev/null # an empty folder left over from last time
  [[ -e $point ]] && point="$VOLUMES/$name-$dev"
  rmdir "$point" 2>/dev/null
  mkdir "$point" 2>>"$LOG" || { give_up "$dev" mountpoint; return; }
  if ! "$MOUNT" -t nfs -o "ro,vers=3,tcp,port=$port,mountport=$port,soft,locallocks,noresvport,rsize=131072,nosuid,nodev" \
      "localhost:/$dev" "$point" >>"$LOG" 2>&1; then
    rmdir "$point" 2>/dev/null
    give_up "$dev" mount; return
  fi
  echo "$dev OK"
}

turn_off() {
  local dev=$1 line point
  line=$(own_line "$dev")
  if [[ -n $line ]]; then
    point=${line#"localhost:/$dev on "}
    point=${point% (*}
    "$UMOUNT" "$point" >>"$LOG" 2>&1 || { echo "$dev FAIL busy"; return; }
    rmdir "$point" 2>/dev/null
  elif apple_line "$dev" >/dev/null; then
    echo "$dev OK"; return
  fi
  stop_server "$dev"
  if restore "$dev"; then echo "$dev OK"; else echo "$dev FAIL remount"; fi
}

for dev in "$@"; do
  [[ $dev =~ ^disk[0-9]+s[0-9]+$ ]] || { echo "invalid FAIL device"; continue; }
  if [[ $MODE == on ]]; then turn_on "$dev"; else turn_off "$dev"; fi
done
exit 0
