#!/bin/bash
# Mounts an NTFS image through macOS's own NFS client and compares every file.
# Usage: macos.sh BIN IMAGE[@OFFSET] CHECKSUMS   (CHECKSUMS is `shasum -a 256` output, with paths like ./a/b)
# Needs no root, kernel extension or macFUSE. The image is only read.
set -euo pipefail
BIN=$1; IMAGE=$2; WANT=$(cd "$(dirname "$3")" && pwd)/$(basename "$3"); FILE=${IMAGE%@*}
T=$(mktemp -d "${TMPDIR:-/tmp}/pancake.XXXXXX"); M=$T/mount; mkdir "$M"
PID=
fail() { echo "FAIL $*"; exit 1; }
# macOS's bash 3.2 does not stop when [[ ]] is false, so every check has its own "|| fail".
finish() {
  mount | grep -qF " on $(cd "$T" && pwd -P)/mount " && { umount "$M" || umount -f "$M"; }
  [[ -z $PID ]] || { kill "$PID"; wait "$PID"; } 2>/dev/null || true
  rm -f "$T/got" "$T/want" "$T/port" "$T/log"; rmdir "$M" "$T"
}
trap finish EXIT
before=$(shasum -a 256 "$FILE")

"$BIN" serve "$IMAGE" "$(id -u):$(id -g)" >"$T/port" 2>"$T/log" & PID=$!
for _ in $(seq 100); do [[ -s $T/port ]] && break; sleep 0.1; done
PORT=$(awk '/^port /{print $2}' "$T/port")
/sbin/mount -t nfs -o "ro,vers=3,tcp,port=$PORT,mountport=$PORT,soft,locallocks,noresvport,nobrowse,rsize=131072,nosuid,nodev" \
  localhost:/ "$M"
echo "ok   mounted without root"

(cd "$M" && find . -type f -not -path './System Volume Information/*' -print0 | sort -z | xargs -0 shasum -a 256) >"$T/got"
sort "$WANT" >"$T/want"; sort -o "$T/got" "$T/got"
[[ -s $T/want ]] || fail "no checksums"
cmp "$T/want" "$T/got" || { diff "$T/want" "$T/got" | head -20; fail "files differ"; }
echo "ok   $(wc -l <"$T/got" | tr -d ' ') files identical"

[[ $(ls "$M/many" | wc -l) -eq $(grep -c '  \./many/' "$WANT") ]] || fail "listing"; echo "ok   large folder is complete"
[[ $(cat "$M/SMALL.TXT") == small ]] || fail "case"; echo "ok   names ignore case"
[[ $(stat -f %m "$M/small.txt") -eq ${MTIME:-$(stat -f %m "$M/small.txt")} ]] || fail "date"
if cat "$M/missing" 2>/dev/null; then exit 1; fi; echo "ok   missing file is an error"
for change in 'touch "$M/new"' 'rm -f "$M/small.txt"' 'mkdir "$M/dir"' 'mv -f "$M/small.txt" "$M/x"' 'echo x >> "$M/small.txt"'; do
  if (eval "$change") </dev/null 2>/dev/null; then echo "FAIL allowed: $change"; exit 1; fi
done
echo "ok   changes are refused"

# The mount is already read-only in macOS, so ask the server itself to make changes, and send it nonsense.
python3 -I - "$BIN" "$IMAGE" <<'P'
import random, socket, struct, subprocess, sys
server = subprocess.Popen([sys.argv[1], 'serve', sys.argv[2], '0:0'], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
port = int(server.stdout.readline().split()[1])
def record(b): return struct.pack('>I', 0x80000000 | len(b)) + b
def ask(b):
    s = socket.create_connection(('127.0.0.1', port), 5); s.settimeout(5)
    s.sendall(record(b)); s.shutdown(socket.SHUT_WR)
    out = b''
    while part := s.recv(65536): out += part
    return out
def call(proc, body, program=100003): return struct.pack('>10I', 7, 0, 2, program, 3, proc, 0, 0, 0, 0) + body
mount = call(1, struct.pack('>I', 1) + b'/\0\0\0', 100005)
root = ask(mount)[32:60]
assert root[:4] == struct.pack('>I', 24)
assert ask(mount)[28:32] == struct.pack('>I', 13)
print('ok   only the first mount gets in')
def handle(n): return root[:4] + struct.pack('>Q', n) + root[12:]
name = struct.pack('>I', 1) + b'x\0\0\0'
for proc in [2, 7, 8, 9, 10, 11, 12, 13, 14, 15, 21]:
    reply = ask(call(proc, root + name + bytes(200)))
    assert struct.unpack('>I', reply[28:32])[0] == 30, (proc, reply[:40])
print('ok   the server refuses every change')
random.seed(1)
for i in range(1500):
    body = root if i % 2 else handle(random.choice([0, 1, 2, 6, 9, 40, 2**48 - 1, 2**64 - 1]))
    body += random.randbytes(random.randrange(60))
    b = call(random.randrange(24), body, random.choice([100003, 100003, 100005])) if i % 5 else random.randbytes(random.randrange(120))
    reply = ask(b)
    assert len(reply) < 28 or struct.unpack('>I', reply[24:28])[0] != 5, ('crash', b)
assert server.poll() is None
server.kill()
assert 'panicked' not in server.stderr.read()
print('ok   1500 broken requests handled')
P
kill -0 "$PID" || fail "server stopped"; [[ $(cat "$M/small.txt") == small ]] || fail "read"
if grep -q panicked "$T/log"; then cat "$T/log"; exit 1; fi
echo "ok   still working afterwards"
umount "$M"
[[ $before == "$(shasum -a 256 "$FILE")" ]] || fail "image changed"; echo "ok   image unchanged"
