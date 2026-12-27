#!/bin/bash
# Changes a copy of an NTFS image through macOS's own NFS client, does the same in a normal folder, and compares.
# Usage: macos-write.sh BIN IMAGE[@OFFSET] [KEEP]   (KEEP: where to leave the changed image, and KEEP.sums)
# With DISK=512 or DISK=4096 the copy is attached as a disk with sectors of that size, and the raw disk is changed.
# Needs no root, kernel extension or macFUSE. The original image is only read.
set -euo pipefail
BIN=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); FILE=${2%@*}; OFFSET=${2#"$FILE"}
T=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/pancake.XXXXXX")" && pwd -P); M=$T/mount; W=$T/want; mkdir "$M" "$W"
PID=; NODE=; SHARE=
fail() { echo "FAIL $*"; exit 1; }
finish() {
  mount | grep -qF " on $M " && { umount "$M" || umount -f "$M"; }
  [[ -z $PID ]] || { kill "$PID"; wait "$PID"; } 2>/dev/null || true
  [[ -z $NODE ]] || hdiutil detach -quiet "$NODE" || hdiutil detach -quiet -force "$NODE" || true
  rm -rf "$T"
}
trap finish EXIT
cp "$FILE" "$T/image"; I=$T/image$OFFSET
attach() { # only ever the disk that was just made from the copy
  [[ -n ${DISK:-} ]] || return 0
  hdiutil attach -nomount -imagekey diskimage-class=CRawDiskImage -blocksize "$DISK" "$T/image" >"$T/nodes"
  NODE=$(awk 'NR==1{print $1}' "$T/nodes"); PART=$(awk 'END{print $1}' "$T/nodes")
  [[ $NODE == /dev/disk[0-9]* && $PART == "$NODE"* ]] || fail "no disk"
  I=/dev/r${PART#/dev/}
  SHARE=${PART#/dev/} # the driver ends when a disk's own name is no longer mounted
}
detach() { [[ -z $NODE ]] || { hdiutil detach -quiet "$NODE"; NODE=; }; }
attach
if [[ -n $NODE ]]; then
  echo "     $I, sectors of $DISK"
  if diskutil mount "$PART" >/dev/null 2>&1; then
    if "$BIN" serve "$I" 1:1 write 2>"$T/log"; then fail "opened a mounted disk"; fi
    grep -q 'in use' "$T/log" || { cat "$T/log"; fail "wrong message"; }
    diskutil unmount "$PART" >/dev/null; echo "ok   a disk that macOS has mounted is refused"
  fi
  : >"$T/log"
fi

start() {
  : >"$T/port"
  "$BIN" serve "$I" "$(id -u):$(id -g)" write >"$T/port" 2>>"$T/log" & PID=$!
  for _ in $(seq 100); do [[ -s $T/port ]] && break; sleep 0.1; done
  PORT=$(awk '/^port /{print $2}' "$T/port"); [[ -n $PORT ]] || { cat "$T/log"; fail "no server"; }
  /sbin/mount -t nfs -o "vers=3,tcp,port=$PORT,mountport=$PORT,soft,locallocks,noresvport,nobrowse,timeo=300,dumbtimer,rsize=524288,wsize=524288,nosuid,nodev" \
    "localhost:/$SHARE" "$M"
}
stop() { umount "$M"; kill "$PID" 2>/dev/null || true; wait "$PID" 2>/dev/null || true; PID=; }
dirty() { "$BIN" info "$I" | grep -q 'dirty: true'; }
same() { diff -r "$W" "$M/test" >"$T/diff" || { head -20 "$T/diff"; fail "$1"; }; echo "ok   $1"; }

start
if [[ -n $NODE ]]; then
  if diskutil mount "$PART" >/dev/null 2>&1; then fail "macOS mounted a disk that is being changed"; fi
  if "$BIN" info "$I" >/dev/null 2>&1; then fail "the disk was opened twice"; fi
  echo "ok   nothing else can open the disk meanwhile"
fi
python3 -I - "$PORT" <<'P'
import socket, struct, sys
def call(proc, body, program=100003):
    b = struct.pack('>10I', 7, 0, 2, program, 3, proc, 0, 0, 0, 0) + body
    s = socket.create_connection(('127.0.0.1', int(sys.argv[1])), 5); s.settimeout(5)
    s.sendall(struct.pack('>I', 0x80000000 | len(b)) + b); s.shutdown(socket.SHUT_WR)
    out = b''
    while part := s.recv(65536): out += part
    return struct.unpack('>I', out[28:32])[0]
assert call(1, struct.pack('>I', 1) + b'/\0\0\0', 100005) == 13, 'a second mount was allowed'
for handle in [struct.pack('>Q', 5), struct.pack('>Q', 5) + bytes(16)]:
    for proc in [1, 3, 6, 7, 8, 12, 14, 17]:
        body = struct.pack('>I', len(handle)) + handle + struct.pack('>I', 1) + b'x\0\0\0'
        if proc == 14: body *= 2
        assert call(proc, body + bytes(80)) in (10001,), proc
print('ok   other programs cannot get in')
P

mkdir "$M/test"
work() { # the same in both places
  cd "$1"
  mkdir -p deep/er/est "Ünï 日本"
  for i in $(seq 400); do echo "file $i" >"deep/file $i"; done
  head -c 30000000 "$BIN" >big; cat "$BIN" "$BIN" "$BIN" >>big
  cp "$BIN" copy; cp -p "$BIN" copy2; echo more >>copy
  printf changed | dd of=copy2 bs=1 seek=100000 conv=notrunc 2>/dev/null
  dd if=/dev/zero of=gap bs=1 count=1 seek=300000 2>/dev/null; truncate -s 1234 copy
  mv "deep/file 1" "Ünï 日本/ファイル"; mv "deep/file 2" "deep/file 3"; mv "deep/file 4" "deep/FILE 4"; mv deep/er "Ünï 日本/moved"
  echo new >save.tmp; mv save.tmp "deep/file 5" # how apps save
  rm "deep/file 6" "deep/file 7"; rmdir "Ünï 日本/moved/est"
  mkdir gone; for i in $(seq 700); do : >"gone/$i with a longer name"; done; rm -r gone
  exec 5>open; echo a >&5; rm open; echo b >&5; exec 5>&- # deleted while open
  touch -t 202001020304.05 "deep/file 8"
  tar cf - deep | (mkdir untar; cd untar; tar xf -)
  python3 -I -c '
import mmap,os,random
random.seed(4)
with open("random","w+b") as f:
    for _ in range(600): f.seek(random.randrange(3000000)); f.write(random.randbytes(random.randrange(30000)))
with open("random","r+b") as f:
    m=mmap.mmap(f.fileno(),0); m[5000:5010]=b"0123456789"; m.flush(); os.fsync(f.fileno())
'
}
truncate() { python3 -I -c 'import os,sys; os.truncate(sys.argv[2],int(sys.argv[1]))' "$2" "$3"; }
(work "$W"); SECONDS=0; (work "$M/test"); echo "     $SECONDS seconds"
same "the same work gives the same files"
[[ $(stat -f %Sm -t %Y%m%d%H%M%S "$M/test/deep/file 8") == 20200102030405 ]] || fail "date"; echo "ok   dates are kept"
for name in 'a?b' 'a\b' 'CON' 'end.'; do if (: >"$M/test/$name") 2>/dev/null; then fail "allowed: $name"; fi; done
if rmdir "$M/test/deep" 2>/dev/null; then fail "removed a full folder"; fi
if (set -o noclobber; : >"$M/test/BIG") 2>/dev/null; then fail "two names that differ only in case"; fi
echo "ok   names and folders that Windows does not allow are refused"

echo x >"$W/last"; echo x >"$M/test/last"
sleep 4; umount "$M"; kill -9 "$PID"; wait "$PID" 2>/dev/null || true; PID=
if dirty; then fail "still marked after being quiet"; fi; echo "ok   a quiet volume is marked as clean"
start; same "still the same after mounting again"
echo y >"$W/last"; echo y >"$M/test/last"; stop
if dirty; then fail "still marked after stopping"; fi; echo "ok   stopping marks the volume as clean"
if [[ -n ${3:-} ]]; then
  detach; cp "$T/image" "$3"; attach; (cd "$W"; find . -type f -print0 | xargs -0 shasum -a 256 | sed 's|  \./|  |') >"$3.sums"
fi
start; echo z >"$W/last"; echo z >"$M/test/last"; sync; kill -9 "$PID"; wait "$PID" 2>/dev/null || true; PID=
dirty || fail "an interrupted change is not marked"; echo "ok   an interrupted change leaves the volume marked for checking"
umount -f "$M"
if grep -q . "$T/log"; then cat "$T/log"; fail "messages"; fi
