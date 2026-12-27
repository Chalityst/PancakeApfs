#!/usr/bin/env python3
"""Makes a small NTFS image for macos.sh and tests/write.rs, without any NTFS tools:
make-image.py IMAGE CHECKSUMS [CLUSTER SIZE]

It has just enough for reading. The Linux and Windows tests cover volumes made by real NTFS drivers.
"""
import hashlib, random, struct, sys

CLUSTER, RECORD, BLOCK = int(sys.argv[3]) if len(sys.argv) > 3 else 4096, 1024, 4096
TOTAL = (100 if CLUSTER == 4096 else 200) * 1024 * 1024 // CLUSTER
BASE_TIME = 116444736000000000
rng = random.Random(7)
image = bytearray(TOTAL * CLUSTER)
next_cluster = 16
used = {0}


def allocate(count, spare=False):
    global next_cluster
    start = next_cluster
    next_cluster += count
    assert next_cluster <= TOTAL
    if not spare:
        used.update(range(start, next_cluster))
    return start


def clusters(size):
    return (size + CLUSTER - 1) // CLUSTER


def protect(block):
    """Adds the update sequence, which starts at byte 48 of records and 40 of index blocks."""
    at, count = struct.unpack_from('<HH', block, 4)
    block[at:at + 2] = b'\x01\0'
    for i in range(1, count):
        block[at + i * 2:at + i * 2 + 2] = block[i * 512 - 2:i * 512]
        block[i * 512 - 2:i * 512] = b'\x01\0'
    return block


def resident(kind, value, name=''):
    raw = name.encode('utf-16le')
    start = (24 + len(raw) + 7) // 8 * 8
    length = (start + len(value) + 7) // 8 * 8
    head = struct.pack('<IIBBHHHIHH', kind, length, 0, len(name), 24, 0, 0, len(value), start, 0)
    return ((head + raw).ljust(start, b'\0') + value).ljust(length, b'\0')


def mapped(kind, runs, size, name='', initialized=None):
    raw, coded, last = name.encode('utf-16le'), b'', 0
    for lcn, count in runs:
        if lcn is None:
            coded += b'\x04' + struct.pack('<i', count)
        else:
            coded += b'\x44' + struct.pack('<ii', count, lcn - last)
            last = lcn
    total = sum(count for _, count in runs)
    start = (64 + len(raw) + 7) // 8 * 8
    length = (start + len(coded) + 1 + 7) // 8 * 8
    head = struct.pack('<IIBBHHHQQHHIQQQ', kind, length, 1, len(name), 64, 0, 0, 0, total - 1, start, 0, 0,
                       total * CLUSTER, size, size if initialized is None else initialized)
    return ((head + raw).ljust(start, b'\0') + coded).ljust(length, b'\0')


def store(kind, data, name='', pieces=1):
    """Puts data on the volume, optionally split into pieces stored in reverse order."""
    if len(data) <= 300 and pieces == 1:
        return resident(kind, data, name)
    count = clusters(len(data))
    step = -(-count // pieces)
    parts = [(at, min(step, count - at)) for at in range(0, count, step)]
    runs = {}
    for at, length in reversed(parts):
        lcn = runs[at] = allocate(length)
        chunk = data[at * CLUSTER:(at + length) * CLUSTER]
        image[lcn * CLUSTER:lcn * CLUSTER + len(chunk)] = chunk
        allocate(1, spare=True)  # keeps the pieces apart
    return mapped(kind, [(runs[at], length) for at, length in parts], len(data), name)


def file_name(parent, name, folder):
    return struct.pack('<Q4QQQIIBB', parent | 1 << 48, *[BASE_TIME] * 4, 0, 0, 0x10000000 if folder else 0, 0,
                       len(name.encode('utf-16le')) // 2, 1) + name.encode('utf-16le')


def upper(unit):
    capital = chr(unit).upper()
    return ord(capital) if len(capital) == 1 and ord(capital) < 65536 else unit


def order(entry):
    units = struct.unpack(f'<{entry[1][64]}H', entry[1][66:])
    return [upper(u) for u in units], units


def index(entries):
    """The attributes of a folder. entries: (reference, file name attribute)"""
    def code(reference, key, child, flags=0):
        length = (16 + len(key) + 7) // 8 * 8 + (8 if child is not None else 0)
        head = struct.pack('<QHHI', reference, length, len(key), flags | (child is not None))
        if child is None:
            return (head + key).ljust(length, b'\0')
        return (head + key).ljust(length - 8, b'\0') + struct.pack('<Q', child)

    def node(items, end, start):
        body = b''.join(code(*item) for item in items) + code(0, b'', end, 2)
        return struct.pack('<IIII', start, start + len(body), start + len(body) if start == 16 else BLOCK - 24,
                           end is not None) + bytes(start - 16) + body
    top = struct.pack('<IIII', 0x30, 1, BLOCK, 1 if CLUSTER <= BLOCK else BLOCK // 512)
    items, end = [(*entry, None) for entry in sorted(entries, key=order)], None
    blocks, step = [], max(BLOCK // CLUSTER, 1) if CLUSTER <= BLOCK else BLOCK // 512

    def add_block(items, end):
        blocks.append(protect(bytearray((struct.pack('<4sHHQQ', b'INDX', 40, 9, 0, len(blocks) * step)
                                         + node(items, end, 40)).ljust(BLOCK, b'\0'))))
        return (len(blocks) - 1) * step
    while sum(len(code(*item)) for item in items) >= 400:
        above, current = [], []
        for i, item in enumerate(items):
            if sum(len(code(*one)) for one in current + [item]) > 3900 and i + 1 < len(items):
                above.append((*item[:2], add_block(current, item[2])))
                current = []
            else:
                current.append(item)
        items, end = above, add_block(current, end)
    root = resident(0x90, top + node(items, end, 16), '$I30')
    if not blocks:
        return root
    bits = ((1 << len(blocks)) - 1).to_bytes((len(blocks) + 63) // 64 * 8, 'little')
    return root + store(0xa0, b''.join(blocks), '$I30') + resident(0xb0, bits, '$I30')


records = {}


def record(number, attributes, folder=False):
    block = bytearray(RECORD)
    struct.pack_into('<4sHHQHHHHIIQ', block, 0, b'FILE', 48, 3, 0, 1, 1, 56, 3 if folder else 1,
                     56 + len(attributes) + 8, RECORD, 0)
    assert 56 + len(attributes) + 8 <= RECORD, number
    block[56:56 + len(attributes)] = attributes
    block[56 + len(attributes):60 + len(attributes)] = b'\xff' * 4
    at, count = 56, 0
    while at < 56 + len(attributes):  # each attribute has its own number
        struct.pack_into('<H', block, at + 14, count)
        at, count = at + struct.unpack_from('<I', block, at + 4)[0], count + 1
    struct.pack_into('<HHI', block, 40, count, 0, number)
    records[number] = protect(block)


def times(seconds):
    return resident(0x10, struct.pack('<4QIIII', *[BASE_TIME + seconds * 10**7] * 4, 0, 0, 0, 0))


number = 24
sums = []


def add(tree, me, parent, name, path):
    """tree: a dict is a folder, bytes is a file, a tuple is ready-made attributes and contents."""
    global number
    head = times(1600000000) + resident(0x30, file_name(parent, name, isinstance(tree, dict)))
    if not isinstance(tree, dict):
        data, contents = (store(0x80, tree), tree) if isinstance(tree, bytes) else tree
        sums.append(f'{hashlib.sha256(contents).hexdigest()}  .{path}')
        return record(me, head + data)
    entries = []
    for child, value in tree.items():
        reference, number = number, number + 1
        add(value, reference, me, child, f'{path}/{child}')
        entries.append((reference | 1 << 48, file_name(me, child, isinstance(value, dict))))
    record(me, head + index(entries), folder=True)


reserved = allocate(25)
image[reserved * CLUSTER:(reserved + 25) * CLUSTER] = rng.randbytes(25 * CLUSTER)
begun = bytes(image[reserved * CLUSTER:reserved * CLUSTER + 5000])
pieces = rng.randbytes(3000001)
tail = rng.randbytes(CLUSTER)
lcn = allocate(1)
image[lcn * CLUSTER:(lcn + 1) * CLUSTER] = tail
add({
    'straße.txt': b'sharp s\n', 'empty': b'', 'small.txt': b'small\n', 'large.bin': rng.randbytes(20000003),
    'pieces': (store(0x80, pieces, pieces=40), pieces),
    'sparse': (mapped(0x80, [(None, 2000), (lcn, 1)], 2001 * CLUSTER), bytes(2000 * CLUSTER) + tail),
    # Only the first 5000 bytes were ever written. The rest reads as zeros, whatever the disk holds.
    'reserved': (mapped(0x80, [(reserved, 25)], 100000, initialized=5000), begun + bytes(95000)),
    'Ünïcode 日本 🥞': {'ファイル.txt': b'deep\n', 'Cafe\u0301 decomposed': b'accent\n'},
    'a': {'b': {'c': {'deep.txt': b'deeper\n'}}, 'nothing here': {}},
    'many': {f'file with a long name {i}.txt': f'file {i}\n'.encode() for i in range(3000)},
}, 5, 5, '.', '')

# The change journal: its start has already been dropped, and one cluster is left.
journal, number = number, number + 1
lcn = allocate(1)
record(journal, times(1600000000) + resident(0x30, file_name(11, '$UsnJrnl', False))
       + mapped(0x80, [(None, 100), (lcn, 1)], 100 * CLUSTER + 640, '$J')
       + resident(0x80, struct.pack('<4Q', 1 << 25, 1 << 22, BASE_TIME + 5, 100 * CLUSTER), '$Max'))
record(11, times(1600000000) + index([(journal | 1 << 48, file_name(11, '$UsnJrnl', False))]), folder=True)

record(3, resident(0x60, 'Pancake'.encode('utf-16le')) + resident(0x70, struct.pack('<QBBH', 0, 3, 1, 0)))
# The capital form of every character that has one.
record(10, store(0x80, struct.pack('<65536H', *map(upper, range(65536)))))
# A journal with nothing to replay, and room for the copy of the first records.
log = b''
for copy in range(2):
    page = bytearray(BLOCK)
    struct.pack_into('<4sHHQIIHHH', page, 0, b'RSTR', 30, 9, 0, BLOCK, BLOCK, 48, 1, 1)
    struct.pack_into('<QHHHH', page, 48, 100 + copy, 1, 0, 0xffff, 0)
    log += protect(page)
record(2, store(0x80, log + b'\xff' * BLOCK * 14))
mirror = allocate(1)
record(1, mapped(0x80, [(mirror, 1)], CLUSTER))
mft_clusters = clusters(number * RECORD)
mft, bitmap, mft_bitmap = allocate(mft_clusters), allocate(1), allocate(1)
image[mft_bitmap * CLUSTER:(mft_bitmap + 1) * CLUSTER] = ((1 << number) - 1).to_bytes(CLUSTER, 'little')
bits = sum(1 << n for n in used)
image[bitmap * CLUSTER:(bitmap + 1) * CLUSTER] = bits.to_bytes(CLUSTER, 'little')
record(6, mapped(0x80, [(bitmap, 1)], (TOTAL + 7) // 8))
record(0, mapped(0x80, [(mft, mft_clusters)], mft_clusters * CLUSTER // RECORD * RECORD)
       + mapped(0xb0, [(mft_bitmap, 1)], (mft_clusters * CLUSTER // RECORD + 63) // 64 * 8))
for at, block in records.items():
    image[mft * CLUSTER + at * RECORD:mft * CLUSTER + (at + 1) * RECORD] = block
for at in range(CLUSTER // RECORD):
    image[mirror * CLUSTER + at * RECORD:mirror * CLUSTER + (at + 1) * RECORD] = records.get(at, bytes(RECORD))
boot = bytearray(512)
boot[3:11] = b'NTFS    '
struct.pack_into('<HB', boot, 11, 512, CLUSTER // 512)
struct.pack_into('<QQQbxxxB', boot, 40, TOTAL * CLUSTER // 512, mft, mirror, -10, 1)
struct.pack_into('<Q', boot, 72, 0x1234567890abcdef)
boot[510:] = b'\x55\xaa'
image[:512] = boot
with open(sys.argv[1], 'wb') as f:
    f.write(image)
with open(sys.argv[2], 'w', encoding='utf-8') as f:
    f.write('\n'.join(sums) + '\n')
print(f'free: {(TOTAL - len(used)) * CLUSTER}')
