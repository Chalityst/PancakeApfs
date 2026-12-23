#!/bin/bash
# Tests pancake-helper.sh against fake disk tools. Touches no real disk.
cd "$(dirname "$0")" || exit 1
T=$(mktemp -d) || exit 1
export T
trap 'rm -rf "${T:?}"' EXIT
mkdir "$T/bin" "$T/Volumes"
sed -e "s|^DISKUTIL=.*|DISKUTIL=$T/bin/diskutil|" -e "s|^MOUNT=.*|MOUNT=$T/bin/mount|" \
    -e "s|^UMOUNT=.*|UMOUNT=$T/bin/umount|" \
    -e "s|^PLUTIL=.*|PLUTIL=$T/bin/plutil|" -e "s|^PGREP=.*|PGREP=$T/bin/pgrep|" \
    -e "s|^VOLUMES=.*|VOLUMES=$T/Volumes|" -e "s|^LOG=.*|LOG=$T/log|" \
    -e "s|^DRIVER_DIRS=.*|DRIVER_DIRS=$T/bin|" ../Resources/pancake-helper.sh > "$T/helper"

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
cat > "$T/bin/ntfs-3g.probe" <<'X'
#!/bin/bash
echo "probe $*" >> "$T/calls"; exit "$(cat "$T/probe")"
X
cat > "$T/bin/ntfs-3g" <<'X'
#!/bin/bash
echo "ntfs-3g $*" >> "$T/calls"
c=$(cat "$T/code"); [[ $c == 0 ]] && echo "$3 on $4 (macfuse, local)" > "$T/mounts"; exit "$c"
X
printf '#!/bin/bash\ncat "$T/mounts"\n' > "$T/bin/mount"
printf '#!/bin/bash\nexit 1\n' > "$T/bin/pgrep"
chmod +x "$T"/bin/*

fails=0
reset() {
  rm -rf "${T:?}/Volumes" "${T:?}/busy"; mkdir "$T/Volumes"; : > "$T/calls"
  echo ntfs > "$T/fs"; echo "Local Disk" > "$T/label"; echo 0 > "$T/probe"; echo 0 > "$T/code"
  echo "/dev/disk1s4 on /Volumes/x (ntfs, local, read-only)" > "$T/mounts"
}
check() { if [[ "$2" == "$3" ]]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fails=1; fi; }
run() { bash "$T/helper" "$@"; }
has() { if grep -q -- "$1" "$T/calls"; then echo yes; else echo no; fi; }

reset; check "mounts writable" "$(run rw 501 20 disk1s4)" "disk1s4 OK"
check "refuses dirty journal" "$(has norecover)" yes
check "never removes hibernation file" "$(has remove_hiberfile)" no
check "mount point uses label" "$(has '/Volumes/Local Disk$')" yes
: > "$T/calls"; check "already writable" "$(run rw 501 20 disk1s4)" "disk1s4 OK"
check "already writable is not remounted" "$(has unmount)" no
touch "$T/busy"; check "busy writable drive" "$(run ro 501 20 disk1s4)" "disk1s4 FAIL busy"
check "busy drive is not given to Apple's driver" "$(has 'diskutil mount')" no
rm "$T/busy"; check "back to read-only" "$(run ro 501 20 disk1s4)" "disk1s4 OK"
check "unmounts the full path" "$(has '^umount .*/Volumes/Local Disk$')" yes
check "Apple driver restored" "$(has 'diskutil mount /dev/disk1s4')" yes
check "mount folder removed" "$(ls "$T/Volumes")" ""
reset; echo 14 > "$T/probe"; check "hibernated is refused" "$(run rw 501 20 disk1s4)" "disk1s4 FAIL 14"
check "hibernated never mounts writable" "$(has '^ntfs-3g ')" no
check "hibernated is restored read-only" "$(has 'diskutil mount /dev/disk1s4')" yes
reset; echo 21 > "$T/code"; check "FUSE error reported" "$(run rw 501 20 disk1s4)" "disk1s4 FAIL 21"
check "failed mount leaves no folder" "$(ls "$T/Volumes")" ""
reset; touch "$T/busy"; check "busy drive" "$(run rw 501 20 disk1s4)" "disk1s4 FAIL busy"
check "busy drive is not probed" "$(has probe)" no
reset; echo apfs > "$T/fs"; check "APFS is refused" "$(run rw 501 20 disk1s4)" "disk1s4 FAIL notntfs"
check "APFS is not unmounted" "$(has unmount)" no
reset; check "bad device name" "$(run rw 501 20 'disk1s4;x')" "invalid FAIL device"
reset; echo 'a,remove_hiberfile/..' > "$T/label"; run rw 501 20 disk1s4 >/dev/null
check "label cannot add mount options" "$(has ',remove_hiberfile')" no
exit $fails
