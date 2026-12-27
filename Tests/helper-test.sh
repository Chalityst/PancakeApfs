#!/bin/bash
# Tests pancake-helper.sh against fake disk tools. Touches no real disk.
cd "$(dirname "$0")" || exit 1
T=$(mktemp -d "${TMPDIR:-/tmp}/pancake.XXXXXX") || exit 1
export T
trap 'pkill -f "$T/bin/pancake-ntfs"; rm -rf "${T:?}"' EXIT
mkdir "$T/bin" "$T/Volumes"
sed -e "s|^DISKUTIL=.*|DISKUTIL=$T/bin/diskutil|" -e "s|^MOUNT=.*|MOUNT=$T/bin/mount|" \
    -e "s|^UMOUNT=.*|UMOUNT=$T/bin/umount|" -e "s|^PLUTIL=.*|PLUTIL=$T/bin/plutil|" \
    -e "s|^PGREP=.*|PGREP=$T/bin/pgrep|" -e "s|^VOLUMES=.*|VOLUMES=$T/Volumes|" \
    -e "s|^LOG=.*|LOG=$T/log|" -e "s|^DRIVER=.*|DRIVER=$T/bin/pancake-ntfs|" \
    ../Resources/pancake-helper.sh > "$T/helper"

cat > "$T/bin/diskutil" <<'X'
#!/bin/bash
echo "diskutil $*" >> "$T/calls"
case $1 in
  unmount) [[ -e $T/busy ]] && exit 1; : > "$T/mounts" ;;
  mount) echo "$2 on /Volumes/x (ntfs, local, read-only)" > "$T/mounts" ;;
esac
exit 0
X
cat > "$T/bin/umount" <<'X'
#!/bin/bash
echo "umount $*" >> "$T/calls"; [[ -e $T/busy ]] && exit 1; : > "$T/mounts"
X
cat > "$T/bin/plutil" <<'X'
#!/bin/bash
cat >/dev/null
case $2 in FilesystemType) cat "$T/fs" ;; VolumeName) cat "$T/label" ;; esac
X
cat > "$T/bin/pancake-ntfs" <<'X'
#!/bin/bash
echo "pancake-ntfs $*" >> "$T/calls"
[[ -s $T/error ]] && { cat "$T/error" >&2; exit 1; }
echo "port 1234"; echo $$ > "$T/pid"; exec sleep 60
X
cat > "$T/bin/mount" <<'X'
#!/bin/bash
if [[ $# -eq 0 ]]; then cat "$T/mounts"; exit; fi
echo "mount $*" >> "$T/calls"; [[ -e $T/nomount ]] && exit 1
case $4 in ro,*) kind="nfs, read-only" ;; *) kind=nfs ;; esac
echo "$5 on $6 ($kind)" > "$T/mounts"
X
printf '#!/bin/bash\n[[ -s $T/pid ]] && kill -0 "$(cat "$T/pid")" 2>/dev/null && cat "$T/pid"\n' > "$T/bin/pgrep"
chmod +x "$T"/bin/*

fails=0
reset() {
  [[ -s $T/pid ]] && kill "$(cat "$T/pid")" 2>/dev/null
  rm -rf "${T:?}/Volumes" "${T:?}/busy" "${T:?}/nomount" "${T:?}/pid" "${T:?}/error"; mkdir "$T/Volumes"; : > "$T/calls"
  echo ntfs > "$T/fs"; echo "Local Disk" > "$T/label"
  echo "/dev/disk1s4 on /Volumes/x (ntfs, local, read-only)" > "$T/mounts"
}
check() { if [[ "$2" == "$3" ]]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fails=1; fi; }
run() { bash "$T/helper" "$@"; }
has() { if grep -q -- "$1" "$T/calls"; then echo yes; else echo no; fi; }
serving() { if [[ -s $T/pid ]] && kill -0 "$(cat "$T/pid")" 2>/dev/null; then echo yes; else echo no; fi; }

reset; check "opens a drive" "$(run on 501 20 disk1s4)" "disk1s4 OK"
check "server gets the disk and the user" "$(has '^pancake-ntfs serve /dev/rdisk1s4 501:20$')" yes
check "mounted read-only" "$(has '^mount -t nfs -o ro,')" yes
check "slow disks get time" "$(has ',timeo=300,dumbtimer,')" yes
check "mount point uses label" "$(has '/Volumes/Local Disk$')" yes
check "server keeps running" "$(serving)" yes
: > "$T/calls"; check "already open" "$(run on 501 20 disk1s4)" "disk1s4 OK"
check "already open is left alone" "$(has .)" no
touch "$T/busy"; check "busy open drive" "$(run off 501 20 disk1s4)" "disk1s4 FAIL busy"
check "busy drive keeps its server" "$(serving)" yes
check "busy drive is not given to Apple's driver" "$(has 'diskutil mount')" no
rm "$T/busy"; check "back to macOS" "$(run off 501 20 disk1s4)" "disk1s4 OK"
check "unmounts the full path" "$(has '^umount .*/Volumes/Local Disk$')" yes
check "server stopped" "$(serving)" no
check "Apple driver restored" "$(has 'diskutil mount /dev/disk1s4')" yes
check "mount folder removed" "$(ls "$T/Volumes")" ""
reset; echo "error: Operation not permitted (os error 1)" > "$T/error"
check "denied access reported" "$(run on 501 20 disk1s4)" "disk1s4 FAIL denied"
check "denied drive goes back to macOS" "$(has 'diskutil mount /dev/disk1s4')" yes
reset; echo "error: damaged" > "$T/error"; check "driver error reported" "$(run on 501 20 disk1s4)" "disk1s4 FAIL server"
reset; echo "nohup: broken" > "$T/error"; check "a driver that does not start is not blamed on the drive" "$(run on 501 20 disk1s4)" "disk1s4 FAIL start"
reset; touch "$T/nomount"; check "mount error reported" "$(run on 501 20 disk1s4)" "disk1s4 FAIL mount"
check "failed mount leaves no folder" "$(ls "$T/Volumes")" ""
check "failed mount leaves no server" "$(serving)" no
check "failed mount goes back to macOS" "$(has 'diskutil mount /dev/disk1s4')" yes
reset; run on 501 20 disk1s4 >/dev/null; : > "$T/mounts"; old=$(cat "$T/pid")
check "opens again after eject in Finder" "$(run on 501 20 disk1s4)" "disk1s4 OK"
check "old server is gone" "$(kill -0 "$old" 2>/dev/null && echo alive)" ""
reset; check "opens a drive for changes" "$(run write 501 20 disk1s4)" "disk1s4 OK"
check "server may write" "$(has '^pancake-ntfs serve /dev/rdisk1s4 501:20 write$')" yes
check "mounted for changes" "$(has '^mount -t nfs -o rw,')" yes
: > "$T/calls"; check "already open for changes" "$(run write 501 20 disk1s4)" "disk1s4 OK"
check "already open for changes is left alone" "$(has .)" no
touch "$T/busy"; check "a drive in use stays writable" "$(run on 501 20 disk1s4)" "disk1s4 FAIL busy"
check "and keeps its server" "$(serving)" yes; rm "$T/busy"
check "back to read-only" "$(run on 501 20 disk1s4)" "disk1s4 OK"
check "mounted read-only again" "$(has '^mount -t nfs -o ro,')" yes
: > "$T/calls"; check "from read-only to changes" "$(run write 501 20 disk1s4)" "disk1s4 OK"
check "unmounted first" "$(has '^umount ')" yes
check "closes a changed drive" "$(run off 501 20 disk1s4)" "disk1s4 OK"
check "its server stopped" "$(serving)" no
for pair in "unclean:the volume needs to be checked by Windows" "unclean:Windows did not close the volume cleanly" \
    "hibernated:Windows is hibernated" "protected:the disk is write-protected" "busy:the disk is in use"; do
  reset; echo "error: ${pair#*:}" > "$T/error"
  check "reported: ${pair#*:}" "$(run write 501 20 disk1s4)" "disk1s4 FAIL ${pair%%:*}"
  check "and given back to macOS" "$(has 'diskutil mount /dev/disk1s4')" yes
done
reset; mkdir "$T/Volumes/Local Disk"; touch "$T/Volumes/Local Disk/file"; run on 501 20 disk1s4 >/dev/null
check "a folder in use is not covered" "$(has '/Volumes/Local Disk-disk1s4$')" yes
reset; touch "$T/busy"; check "busy drive" "$(run on 501 20 disk1s4)" "disk1s4 FAIL busy"
check "busy drive is not opened" "$(has serve)" no
reset; echo apfs > "$T/fs"; check "APFS is refused" "$(run on 501 20 disk1s4)" "disk1s4 FAIL notntfs"
check "APFS is not unmounted" "$(has unmount)" no
reset; echo ufsd_NTFS > "$T/fs"; check "opens a drive that Paragon knows" "$(run on 501 20 disk1s4)" "disk1s4 OK"
reset; check "bad device name" "$(run on 501 20 'disk1s4;x')" "invalid FAIL device"
reset; echo '../../x' > "$T/label"; run on 501 20 disk1s4 >/dev/null
check "label cannot leave the folder" "$(has "$T/Volumes/NTFS-disk1s4\$")" yes
reset
exit $fails
