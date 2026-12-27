#!/usr/bin/env python3
"""Checks an NTFS image without using the engine: check-image.py IMAGE

Every cluster in use must have exactly one owner and be marked as used, and sizes must fit together.
Folders must be sorted, use all of their blocks once, and hold every name of every file exactly once,
with the right size. Records must be marked as used when they are.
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


def name_of(a):
    at = struct.unpack_from('<H', a, 10)[0]
    return a[at:at + a[9] * 2].decode('utf-16-le')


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
records, heads = {}, {}
for n in range(len(mft) // record_size):
    raw = mft[n * record_size:(n + 1) * record_size]
    if raw[:4] == b'FILE' and struct.unpack_from('<H', raw, 22)[0] & 1:
        heads[n] = undo(raw, b'FILE')
        records[n] = list(attributes(heads[n]))
        ids = [struct.unpack_from('<H', a, 14)[0] for _, a in records[n]]
        if len(set(ids)) < len(ids) or max(ids, default=-1) >= struct.unpack_from('<H', heads[n], 40)[0]:
            problems.append(f'record {n}: attribute numbers are wrong')
        if [kind for kind, _ in records[n]] != sorted(kind for kind, _ in records[n]):
            problems.append(f'record {n}: attributes are not sorted')

def base_of(n):
    """The file that record n belongs to: large files need more than one record."""
    return (struct.unpack_from('<Q', heads[n], 32)[0] & (1 << 48) - 1) or n


owner, sizes, pieces = {0: 'boot'}, {}, {}
for n, attrs in records.items():
    for kind, a in attrs:
        if a[8]:
            first_vcn, last = struct.unpack_from('<QQ', a, 16)
            count = 0
            for lcn, length in runs_of(a[struct.unpack_from('<H', a, 32)[0]:]):
                count += length
                for c in range(lcn, lcn + length) if lcn is not None else ():
                    if c in owner and (owner[c], n) != ('boot', 7):  # $Boot is the boot sector
                        problems.append(f'cluster {c}: {owner[c]} and {n}')
                    owner[c] = n
            if (last + 1 - first_vcn) % 2**64 != count:
                problems.append(f'record {n}: a list of clusters has the wrong length')
            pieces.setdefault((base_of(n), kind, name_of(a)), []).append((first_vcn, count, a))
        elif kind == 0x80 and not a[9]:
            sizes[base_of(n)] = ((len(value(a)) + 7) // 8 * 8, len(value(a)))
for (n, kind, name), parts in pieces.items():
    parts.sort(key=lambda part: part[0])
    a, end = parts[0][2], 0
    for first_vcn, count, _ in parts:
        if first_vcn != end:
            problems.append(f'record {n}: clusters are missing')
        end = first_vcn + count
    allocated, size, initialized = struct.unpack_from('<QQQ', a, 40)
    if allocated != end * cluster or not initialized <= size <= allocated:
        problems.append(f'record {n}: sizes do not fit together')
    if kind == 0x80 and not name:
        if a[34]:  # compressed: folders show the space that is really used
            allocated = struct.unpack_from('<Q', a, 64)[0]
        sizes[n] = (allocated, size)

bitmap = value(next(a for kind, a in records[6] if kind == 0x80))
for c in range(total):
    if (bitmap[c // 8] >> c % 8 & 1) != (c in owner):
        problems.append(f'cluster {c}: marked {"used" if c not in owner else "free"} wrongly')


marks = value(next(a for kind, a in records[0] if kind == 0xb0))
for n in range(len(mft) // record_size):
    if (marks[n // 8] >> n % 8 & 1) != (n in records) and (n >= 24 or n in records):
        problems.append(f'record {n}: marked {"free" if n in records else "used"} wrongly')


def upper(unit):
    capital = chr(unit).upper()
    return ord(capital) if len(capital) == 1 and ord(capital) < 65536 else unit


def walk(n, b, blocks, used, size):
    """Every (reference, key) below the index header at the start of b, in order."""
    pos, end = struct.unpack_from('<II', b, 0)
    deep = b[12] & 1
    while True:
        reference, length, key, flags = struct.unpack_from('<QHHH', b, pos)
        if flags & 1 != deep:
            problems.append(f'folder {n}: levels are mixed up')
        if flags & 1:
            child = struct.unpack_from('<Q', b, pos + length - 8)[0]
            at = child * (cluster if cluster <= size else 512)
            if at // size in used:
                problems.append(f'folder {n}: a block is used twice')
            used.add(at // size)
            block = undo(blocks[at:at + size], b'INDX')
            assert struct.unpack_from('<Q', block, 16)[0] == child
            if struct.unpack_from('<I', block, 32)[0] != size - 24:
                problems.append(f'folder {n}: a block has the wrong size')
            yield from walk(n, block[24:], blocks, used, size)
        if flags & 2:
            if pos == struct.unpack_from('<I', b, 0)[0] != 16:
                problems.append(f'folder {n}: a block is empty')
            if pos + length != end:
                problems.append(f'folder {n}: a node has the wrong length')
            return
        yield reference, bytes(b[pos + 16:pos + 16 + key])
        pos += length


def details(key):
    return struct.unpack_from('<Q', key, 0)[0], key[64:]


names, family = {}, {}
for n in records:
    family.setdefault(base_of(n), []).append(n)
for n, attrs in records.items():
    if base_of(n) != n:
        continue
    mine = [details(value(a)) for m in family[n] for kind, a in records[m] if kind == 0x30]
    if n >= 24 and struct.unpack_from('<H', heads[n], 18)[0] != len(mine):
        problems.append(f'record {n}: wrong number of links')
    for one in mine if n >= 24 else ():
        names[n, one] = 0
for n, attrs in records.items():
    # Other indexes, such as the one for security settings, do not hold names.
    parts = {kind: value(a) for m in family.get(n, ()) for kind, a in records[m] if name_of(a) == '$I30'}
    if 0x90 not in parts:
        continue
    size, used, last = struct.unpack_from('<I', parts[0x90], 8)[0], set(), None
    for reference, key in walk(n, parts[0x90][16:], parts.get(0xa0, b''), used, size):
        child, sequence = reference & (1 << 48) - 1, reference >> 48
        units = struct.unpack(f'<{key[64]}H', key[66:66 + key[64] * 2])
        order = [upper(u) for u in units], units
        if last is not None and order <= last:
            problems.append(f'folder {n}: not sorted')
        last = order
        if child not in records or struct.unpack_from('<H', heads[child], 16)[0] != sequence:
            problems.append(f'folder {n}: entry for a deleted file {child}')
            continue
        if child >= 24:
            if (child, details(key)) not in names or details(key)[0] & (1 << 48) - 1 != n:
                problems.append(f'folder {n}: wrong name for {child}')
            else:
                names[child, details(key)] += 1
        copy = struct.unpack_from('<QQ', key, 40)
        # NTFS does not keep the sizes of its own files up to date here; chkdsk accepts that.
        if child >= 24 and child in sizes and copy != (0, 0) and copy != sizes[child]:
            problems.append(f'folder {n}: size of {child} is {copy}, not {sizes[child]}')
    marked = int.from_bytes(parts.get(0xb0, b''), 'little')
    if marked != sum(1 << i for i in used):
        problems.append(f'folder {n}: blocks are marked wrongly')
problems += [f'record {n}: a name is in its folder {count} times' for (n, _), count in names.items() if count != 1]
if problems:
    print(f'{len(problems)} problems', *problems[:20], sep='\n')
    sys.exit(1)
