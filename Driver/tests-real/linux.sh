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
ntfsfix -n "$T/changed.img"
sudo ntfs-3g -o ro "$T/changed.img" "$M"
diff -r "$M" "$T/out"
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
