#!/bin/bash
# Runs as root. Usage: pancake-helper.sh on|write|off UID GID diskXsY [diskXsY ...]
# "on" opens drives with PancakeApfs's own driver, read-only. "write" also lets them be changed.
# "off" gives them back to macOS.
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
[[ $MODE == on || $MODE == write || $MODE == off ]] || exit 64
[[ $OWNER =~ ^[0-9]+$ && $GROUP =~ ^[0-9]+$ ]] || exit 64

info() { "$DISKUTIL" info -plist "/dev/$1" | "$PLUTIL" -extract "$2" raw -o - - 2>/dev/null; }
apple_line() { "$MOUNT" | grep "^/dev/$1 on "; }
own_line() { "$MOUNT" | grep "^localhost:/$1 on "; }
restore() { "$DISKUTIL" mount "/dev/$1" >>"$LOG" 2>&1; }

stop_server() {
  local pid i
  for pid in $("$PGREP" -f "pancake-ntfs serve /dev/r$1 "); do
    kill "$pid" 2>/dev/null
    # It may still have to finish writing, and must never be cut off.
    for ((i = 0; i < 300; i++)); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
  done
}

give_up() { stop_server "$1"; restore "$1"; echo "$1 FAIL $2"; }

# Why the driver did not start, from what it said.
reason() {
  case "$(cat "$1")" in
    *'not permitted'*) echo denied ;;
    *'needs to be checked'*|*'did not close the volume cleanly'*) echo unclean ;;
    *'is hibernated'*) echo hibernated ;;
    *'write-protected'*) echo protected ;;
    *'in use'*) echo busy ;;
    *'error: '*) echo server ;;
    *) echo start ;; # it never got as far as looking at the disk
  esac
}

close_own() {
  local line point
  line=$(own_line "$1")
  [[ -n $line ]] || return 0
  point=${line#"localhost:/$1 on "}
  point=${point% (*}
  "$UMOUNT" "$point" >>"$LOG" 2>&1 || return 1
  rmdir "$point" 2>/dev/null
  return 0
}

turn_on() {
  local dev=$1 name point out pid port i line now=write words=() options=ro
  [[ -x $DRIVER ]] || { echo "$dev FAIL driver"; return; }
  line=$(own_line "$dev")
  if [[ -n $line ]]; then
    case "${line##* (}" in *read-only*) now=on ;; esac
    [[ $now == "$MODE" ]] && { echo "$dev OK"; return; }
    close_own "$dev" || { echo "$dev FAIL busy"; return; }
    stop_server "$dev"
  fi
  [[ $MODE == write ]] && { words=(write); options="rw,wsize=131072"; }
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
  # Not with nohup: it refuses to run behind the password prompt of macOS.
  (trap '' HUP; exec "$DRIVER" serve "/dev/r$dev" "$OWNER:$GROUP" ${words[@]+"${words[@]}"}) </dev/null >"$out" 2>&1 &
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
    i=$(reason "$out")
    rm -f "$out"; give_up "$dev" "$i"; return
  fi
  rm -f "$out"

  point="$VOLUMES/$name"
  rmdir "$point" 2>/dev/null # an empty folder left over from last time
  [[ -e $point ]] && point="$VOLUMES/$name-$dev"
  rmdir "$point" 2>/dev/null
  mkdir "$point" 2>>"$LOG" || { give_up "$dev" mountpoint; return; }
  # Slow and sleeping disks need time. Without dumbtimer, macOS shortens the 30 seconds after a few quick answers.
  if ! "$MOUNT" -t nfs -o "$options,vers=3,tcp,port=$port,mountport=$port,soft,locallocks,noresvport,timeo=300,dumbtimer,rsize=131072,nosuid,nodev" \
      "localhost:/$dev" "$point" >>"$LOG" 2>&1; then
    rmdir "$point" 2>/dev/null
    give_up "$dev" mount; return
  fi
  echo "$dev OK"
}

turn_off() {
  local dev=$1
  if own_line "$dev" >/dev/null; then
    close_own "$dev" || { echo "$dev FAIL busy"; return; }
  elif apple_line "$dev" >/dev/null; then
    echo "$dev OK"; return
  fi
  stop_server "$dev"
  if restore "$dev"; then echo "$dev OK"; else echo "$dev FAIL remount"; fi
}

for dev in "$@"; do
  [[ $dev =~ ^disk[0-9]+s[0-9]+$ ]] || { echo "invalid FAIL device"; continue; }
  if [[ $MODE == off ]]; then turn_off "$dev"; else turn_on "$dev"; fi
done
exit 0
