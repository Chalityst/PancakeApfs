#!/usr/bin/env python3
"""Replays writes that a driver built with `--features record` has recorded.

replay.py apply DISK RECORD [SEED]   DISK is a raw image or a growing VHD. With SEED, the power fails somewhere:
                                     writes that had not been ordered yet may be missing or half-done.
                                     Disks write pages of TEAR bytes (4096) as a whole.
replay.py unpack VHD RAW             Makes a raw image (with holes, where RAW allows them) from a growing VHD.
"""
import os, random, struct, subprocess, sys


class Raw:
    def __init__(self, path):
        self.f = open(path, 'r+b')

    def write(self, at, data):
        self.f.seek(at)
        self.f.write(data)


class Vhd:
    """A dynamic VHD: a table of blocks, each with a bitmap of the sectors that are in use."""

    def __init__(self, path):
        self.f = open(path, 'r+b')
        self.footer = self.read(0, 512)
        assert self.footer[:8] == b'conectix' and struct.unpack_from('>I', self.footer, 60)[0] == 3, 'not a growing VHD'
        self.size = struct.unpack_from('>Q', self.footer, 48)[0]
        head = self.read(struct.unpack_from('>Q', self.footer, 16)[0], 1024)
        self.table = struct.unpack_from('>Q', head, 16)[0]
        count, self.block = struct.unpack_from('>II', head, 28)
        self.blocks = list(struct.unpack(f'>{count}I', self.read(self.table, count * 4)))
        self.map = (self.block // 512 // 8 + 511) // 512 * 512

    def read(self, at, length):
        self.f.seek(at)
        return self.f.read(length)

    def sectors(self, n):
        """The contents of block n. Sectors that are not in use are zeros."""
        at = self.blocks[n] * 512
        used, data = self.read(at, self.map), bytearray(self.read(at + self.map, self.block))
        for i in range(self.block // 512):
            if not used[i // 8] >> (7 - i % 8) & 1:
                data[i * 512:i * 512 + 512] = bytes(512)
        return data

    def write(self, at, data):
        while data:
            n, inside = divmod(at, self.block)
            part, data = data[:self.block - inside], data[self.block - inside:]
            at += len(part)
            if self.blocks[n] == 0xffffffff:
                self.f.seek(-512, 2)
                start = self.f.tell()
                self.f.write(bytes(self.map + self.block) + self.footer)
                self.blocks[n] = start // 512
                self.f.seek(self.table + n * 4)
                self.f.write(struct.pack('>I', start // 512))
            start = self.blocks[n] * 512
            used = bytearray(self.read(start, self.map))
            for i in range(inside // 512, (inside + len(part) - 1) // 512 + 1):
                if not used[i // 8] >> (7 - i % 8) & 1:
                    self.f.seek(start + self.map + i * 512)
                    self.f.write(bytes(512))
                    used[i // 8] |= 1 << (7 - i % 8)
            self.f.seek(start)
            self.f.write(used)
            self.f.seek(start + self.map + inside)
            self.f.write(part)


def entries(path):
    with open(path, 'rb') as f:
        while head := f.read(17):
            kind, at, length = struct.unpack('<cQQ', head)
            yield kind, at, f.read(length)


def interrupted(all_entries, seed, tear=int(os.environ.get('TEAR', 4096))):
    rng = random.Random(seed)
    stop = rng.randrange(1, len(all_entries))
    safe = max((i for i in range(stop) if all_entries[i][0] != b'W'), default=0)
    yield from all_entries[:safe]
    lost = 0
    for kind, at, data in all_entries[safe:stop]:
        luck = rng.random()
        if luck < 0.4:
            lost += 1
        elif luck < 0.6 and (at % tear + len(data)) > tear:
            lost += 1  # only some of its pages
            while data:
                part, data = data[:tear - at % tear], data[tear - at % tear:]
                if rng.random() < 0.5:
                    yield kind, at, part
                at += len(part)
        else:
            yield kind, at, data
    print(f'power failed at step {stop} of {len(all_entries)}, {lost} writes lost or torn')


def main():
    command, disk, other = sys.argv[1:4]
    with open(disk, 'rb') as f:
        growing = f.read(8) == b'conectix'
    if command == 'unpack':
        vhd = Vhd(disk)
        open(other, 'ab').close()
        if os.name == 'nt':  # Python would write zeros up to the end
            subprocess.run(['fsutil', 'file', 'seteof', other, str(vhd.size)], check=True)
        else:
            os.truncate(other, vhd.size)
        with open(other, 'r+b') as out:
            for n, start in enumerate(vhd.blocks):
                if start != 0xffffffff:
                    out.seek(n * vhd.block)
                    out.write(vhd.sectors(n)[:vhd.size - n * vhd.block])
        return
    target, steps = (Vhd if growing else Raw)(disk), list(entries(other))
    for kind, at, data in interrupted(steps, int(sys.argv[4])) if len(sys.argv) > 4 else steps:
        if kind == b'W':
            target.write(at, data)
    target.f.close()


main()
