#!/usr/bin/env python3
"""Checks an NTFS image without using the engine: check-image.py IMAGE

Every cluster in use must have exactly one owner and be marked as used, sizes must fit together, and
each folder's copy of a file's size must be right.
"""
import struct, sys

with open(sys.argv[1], 'rb') as f:
    disk = f.read()
sector, per = struct.unpack_from('<HB', disk, 11)
cluster = sector * per
total = struct.unpack_from('<Q', disk, 40)[0] // per
size_code = struct.unpack_from('<b', disk, 64)[0]
record_size = 1 << -size_code if size_code < 0 else size_code * cluster
problems = []


def undo(raw, magic):
    raw = bytearray(raw)
    assert raw[:4] == magic, raw[:4]
    at, count = struct.unpack_from('<HH', raw, 4)
    for i in range(1, count):
        assert raw[i * 512 - 2:i * 512] == raw[at:at + 2], 'half-written'
        raw[i * 512 - 2:i * 512] = raw[at + i * 2:at + i * 2 + 2]
    return raw


def runs_of(b):
    pos = lcn = 0
    while b[pos]:
        n, m = b[pos] & 15, b[pos] >> 4
        count = int.from_bytes(b[pos + 1:pos + 1 + n], 'little')
        lcn += int.from_bytes(b[pos + 1 + n:pos + 1 + n + m], 'little', signed=True)
        yield (lcn if m else None), count
        pos += 1 + n + m


def attributes(raw):
    used = struct.unpack_from('<I', raw, 24)[0]
    pos = struct.unpack_from('<H', raw, 20)[0]
    while (kind := struct.unpack_from('<I', raw, pos)[0]) != 0xffffffff:
        length = struct.unpack_from('<I', raw, pos + 4)[0]
        assert length >= 24 and length % 8 == 0 and pos + length < used
        yield kind, raw[pos:pos + length]
        pos += length
    assert pos + 8 == used, 'record length is wrong'


def value(a):
    if not a[8]:
        length, start = struct.unpack_from('<IH', a, 16)
        return bytes(a[start:start + length])
    size = struct.unpack_from('<Q', a, 48)[0]
    out = b''.join(bytes(n * cluster) if lcn is None else disk[lcn * cluster:(lcn + n) * cluster]
                   for lcn, n in runs_of(a[struct.unpack_from('<H', a, 32)[0]:]))
    return out[:size]


mft_at = struct.unpack_from('<Q', disk, 48)[0] * cluster
first = undo(disk[mft_at:mft_at + record_size], b'FILE')
mft = value(next(a for kind, a in attributes(first) if kind == 0x80))
records = {}
for n in range(len(mft) // record_size):
    raw = mft[n * record_size:(n + 1) * record_size]
    if raw[:4] == b'FILE' and struct.unpack_from('<H', raw, 22)[0] & 1:
        records[n] = list(attributes(undo(raw, b'FILE')))

owner, sizes, copies = {0: 'boot'}, {}, []
for n, attrs in records.items():
    for kind, a in attrs:
        if a[8]:
            first_vcn, last = struct.unpack_from('<QQ', a, 16)
            allocated, size, initialized = struct.unpack_from('<QQQ', a, 40)
            count = 0
            for lcn, length in runs_of(a[struct.unpack_from('<H', a, 32)[0]:]):
                count += length
                for c in range(lcn, lcn + length) if lcn is not None else ():
                    if c in owner:
                        problems.append(f'cluster {c}: {owner[c]} and {n}')
                    owner[c] = n
            if (last + 1 - first_vcn) % 2**64 != count or allocated != count * cluster or not initialized <= size <= allocated:
                problems.append(f'record {n}: sizes do not fit together')
        elif kind == 0x80:
            allocated, size = (len(value(a)) + 7) // 8 * 8, len(value(a))
        if kind == 0x80 and not a[9]:
            sizes[n] = (allocated, size)

bitmap = value(next(a for kind, a in records[6] if kind == 0x80))
for c in range(total):
    if (bitmap[c // 8] >> c % 8 & 1) != (c in owner):
        problems.append(f'cluster {c}: marked {"used" if c not in owner else "free"} wrongly')


def entries(b):
    pos = struct.unpack_from('<I', b, 0)[0]
    while True:
        reference, length, key, flags = struct.unpack_from('<QHHH', b, pos)
        if flags & 2:
            return
        yield reference & (1 << 48) - 1, b[pos + 16:pos + 16 + key]
        pos += length


for n, attrs in records.items():
    for kind, a in attrs:
        blocks = []
        if kind == 0x90:
            blocks = [value(a)[16:]]
        elif kind == 0xa0:
            raw = value(a)
            blocks = [undo(raw[i:i + 4096], b'INDX')[24:] for i in range(0, len(raw), 4096)]
        for block in blocks:
            for child, key in entries(block):
                copy = struct.unpack_from('<QQ', key, 40)
                if child in sizes and copy != (0, 0) and copy != sizes[child]:
                    problems.append(f'folder {n}: size of {child} is {copy}, not {sizes[child]}')
if problems:
    print(f'{len(problems)} problems', *problems[:20], sep='\n')
    sys.exit(1)
