#!/bin/bash
# Reads a volume made by ntfs-3g and compares every byte. Uses a scratch image file only.
set -euo pipefail
BIN=$1
T=$(mktemp -d); M=$T/mount; mkdir "$M"
truncate -s 400M "$T/disk.img"
mkntfs -F -Q -L Pancake "$T/disk.img" >/dev/null
sudo ntfs-3g -o "compression,uid=$(id -u),gid=$(id -g)" "$T/disk.img" "$M"
trap 'mountpoint -q "$M" && sudo umount "$M" || true' EXIT

: > "$M/empty"; echo small > "$M/small.txt"
head -c 20000000 /dev/urandom > "$M/large.bin"
mkdir -p "$M/a/b/c/ünïcode 日本 🥞" "$M/many" "$M/packed"
echo deep > "$M/a/b/c/ünïcode 日本 🥞/ファイル.txt"
for i in $(seq 3000); do echo "file $i" > "$M/many/file with a long name $i.txt"; done
ln "$M/small.txt" "$M/a/hardlink.txt"
truncate -s 30M "$M/sparse"; echo end >> "$M/sparse"
printf middle | dd of="$M/sparse" bs=1 seek=9000000 conv=notrunc status=none
# Interleaved writes split both files into many pieces.
for i in $(seq 400); do head -c 9000 /dev/urandom >> "$M/pieces1"; head -c 5000 /dev/urandom >> "$M/pieces2"; done
setfattr -h -n system.ntfs_attrib_be -v 0x00000800 "$M/packed"
seq 400000 > "$M/packed/numbers.txt"
head -c 3000000 /dev/urandom > "$M/packed/random.bin"
{ seq 50000; head -c 500000 /dev/urandom; head -c 2000000 /dev/zero; seq 1000; } > "$M/packed/mixed"

sudo umount "$M"; sudo ntfs-3g -o ro "$T/disk.img" "$M"
sum=$(sha256sum "$T/disk.img")
"$BIN" info "$T/disk.img" | tee "$T/info"
grep -qx 'label: Pancake' "$T/info"; grep -qx 'dirty: false' "$T/info"
"$BIN" extract "$T/disk.img" "$T/out"
diff -r "$M" "$T/out"
[[ $(find "$T/out" -type f | wc -l) -ge 3010 ]]
[[ $("$BIN" cat "$T/disk.img" A/B/C/ünïcode\ 日本\ 🥞/ファイル.txt) == deep ]]
[[ $sum == "$(sha256sum "$T/disk.img")" ]]
echo "ok   all files identical, image unchanged"

# Make sure that compression is really being tested.
for f in numbers.txt random.bin mixed; do
  flags=$(getfattr -h --only-values -n system.ntfs_attrib_be "$M/packed/$f" | od -An -tx1 | tr -d ' \n')
  (( 0x$flags & 0x800 )) || { echo "FAIL packed/$f is not compressed ($flags)"; exit 1; }
done
echo "ok   compressed files are compressed"

# Change files, then let ntfs-3g read them back.
sudo umount "$M"; cp "$T/disk.img" "$T/changed.img"
change() {
  head -c "$3" /dev/urandom >"$T/part"
  "$BIN" write "$T/changed.img" "$1" "$2" <"$T/part"
  dd if="$T/part" of="$T/out/$1" bs=1M seek="$2" oflag=seek_bytes conv=notrunc status=none
}
change small.txt 2 3; change large.bin 5000001 300000; change pieces1 4000 1000000
change empty 0 3; change empty 3 70000; change small.txt 6 400; change small.txt 9000 5000
change large.bin 20000000 3000000; change "many/file with a long name 1234.txt" 2 20000
cp "$T/out/small.txt" "$T/out/a/hardlink.txt"
if echo x | "$BIN" write "$T/changed.img" packed/random.bin 0 2>/dev/null; then echo "FAIL wrote to a compressed file"; exit 1; fi

# Create, delete and resize: files and folders, enough to make the file table and an index larger.
O=$T/out; commands=$T/commands; : >"$commands"
mkdir "$O/new" "$O/new/inner 日本"; echo "folder new" >>"$commands"; echo "folder new/inner 日本" >>"$commands"
for i in $(seq 1500); do echo "create new/$i a new file with a long name" >>"$commands"; : >"$O/new/$i a new file with a long name"; done
for i in $(seq 1 3 1500); do echo "delete new/$i a new file with a long name" >>"$commands"; rm "$O/new/$i a new file with a long name"; done
for i in $(seq 2 2 3000); do echo "delete many/file with a long name $i.txt" >>"$commands"; rm "$O/many/file with a long name $i.txt"; done
for f in pieces2 sparse packed/numbers.txt a/hardlink.txt; do echo "delete $f" >>"$commands"; rm "$O/$f"; done
for r in "100 pieces1" "0 large.bin" "50000 small.txt" "7 new/2 a new file with a long name"; do
  echo "resize $r" >>"$commands"; truncate -s "${r%% *}" "$O/${r#* }"
done
move() { echo "rename $1|$2" >>"$commands"; mv -T "$O/$1" "$O/$2"; }
move "new/5 a new file with a long name" "new/6 a new file with a long name" # replaces it
move "new/8 a new file with a long name" "new/8 A NEW FILE"; move small.txt "new/inner 日本/small.txt"; move new/inner\ 日本 "a/moved 日本"
"$BIN" edit "$T/changed.img" <"$commands"
change "new/3 a new file with a long name" 0 100000
echo "create a/moved 日本/x" | "$BIN" edit "$T/changed.img"; : >"$O/a/moved 日本/x"
change "a/moved 日本/x" 0 100000
python3 "$(dirname "$0")/check-image.py" "$T/changed.img"
echo "ok   $(wc -l <"$commands") creates, deletes, moves and resizes"
ntfsfix -n "$T/changed.img"
sudo ntfs-3g -o ro "$T/changed.img" "$M"
diff -r "$M" "$T/out"
sudo umount "$M"; sudo ntfs-3g "$T/changed.img" "$M" # and can go on from there
sudo touch "$M/new/made by ntfs-3g"; sudo rm "$M/new/500 a new file with a long name"
echo "ok   ntfs-3g agrees with every change"

# Damage random metadata. Errors are fine; crashes and hangs are not.
for seed in $(seq 40); do
  python3 - "$T/disk.img" "$T/bad.img" "$seed" <<'P'
import random, shutil, struct, sys
src, dst, seed = sys.argv[1:]; random.seed(int(seed)); shutil.copyfile(src, dst)
with open(dst, 'r+b') as f:
    boot = f.read(512); cluster = struct.unpack_from('<H', boot, 11)[0] * boot[13]
    mft = struct.unpack_from('<Q', boot, 48)[0] * cluster
    for _ in range(60):
        f.seek(mft + random.randrange(100) * 1024 + random.randrange(48, 500)); f.write(bytes([random.randrange(256)]))
P
  code=0; timeout 60 "$BIN" extract "$T/bad.img" "$T/bad-$seed" >/dev/null 2>"$T/err" || code=$?
  if [[ $code -gt 1 ]] || grep -q panicked "$T/err"; then echo "FAIL seed $seed exit $code"; tail -3 "$T/err"; exit 1; fi
  rm -r "${T:?}/bad-$seed" 2>/dev/null || true
done
echo "ok   40 damaged volumes handled without crashing"
