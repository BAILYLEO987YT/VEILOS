#!/usr/bin/env python3
"""check.py IMAGE [--offset BYTES] [--list | --hashes | --cat PATH] [--dirty-ok]

Check an exFAT volume against the specification, and list what it holds. It
shares nothing with VEILOS's driver, and looks at things fsck.exfat 1.2 lets
pass: that the allocation bitmap has exactly the clusters in use (none lost,
none used twice), every entry set's checksum and name hash, and the FAT chains.
Prints one line for each fault; exit status 1 if there are any.
"""
import argparse
import hashlib
import struct
import sys

FAT_END = 0xFFFFFFFF


def rotate_sum(data, bits, skip=()):
    s, mask = 0, (1 << bits) - 1
    for i, b in enumerate(data):
        if i not in skip:
            s = ((s >> 1 | (s & 1) << (bits - 1)) + b) & mask
    return s


class Volume:
    def __init__(self, f, offset):
        self.f, self.base = f, offset
        self.faults = []
        boot = self.at(0, 512)
        if boot[3:11] != b"EXFAT   " or boot[510:] != b"\x55\xaa":
            sys.exit("not an exFAT volume")
        (self.length, fat_off, self.fat_len, heap, self.count, self.root, _, _, self.flags,
         ss, cs, self.fats) = struct.unpack_from("<QIIIIIIHHBBB", boot, 72)
        self.sector = 1 << ss
        self.cluster = self.sector << cs
        self.heap = heap * self.sector
        self.fat = struct.unpack("<%dI" % (self.count + 2), self.at(fat_off * self.sector, (self.count + 2) * 4))
        region = self.at(0, 12 * self.sector)
        total = rotate_sum(region[:11 * self.sector], 32, (106, 107, 112))
        if region[11 * self.sector:] != struct.pack("<I", total) * (self.sector // 4):
            self.fault("the boot region's checksum is wrong")
        self.owner = {}
        self.files = {}

    def fault(self, text):
        self.faults.append(text)

    def at(self, off, n):
        self.f.seek(self.base + off)
        return self.f.read(n)

    def chain(self, what, first, size, contiguous):
        """The clusters of a stream, noting whose they are."""
        need = None if size is None else -(-size // self.cluster)
        out = []
        if need == 0:
            if first or contiguous:
                self.fault("%s: empty, but has cluster %d / NoFatChain %d" % (what, first, contiguous))
            return out
        if contiguous:
            out = list(range(first, first + need))
        else:
            c, seen = first, set()
            while c != FAT_END:
                if not 2 <= c < self.count + 2 or c in seen:
                    self.fault("%s: bad FAT chain at cluster %#x" % (what, c))
                    break
                seen.add(c)
                out.append(c)
                c = self.fat[c]
            if need is not None and len(out) != need:
                self.fault("%s: %d clusters in its chain, needs %d" % (what, len(out), need))
        for c in out:
            if not 2 <= c < self.count + 2:
                self.fault("%s: cluster %d is outside the volume" % (what, c))
                return []
            if c in self.owner:
                self.fault("%s: cluster %d is also %s's" % (what, c, self.owner[c]))
            self.owner[c] = what
        return out

    def read(self, clusters, size):
        data = bytearray()
        i = 0
        while i < len(clusters) and len(data) < size:
            n = 1
            while i + n < len(clusters) and clusters[i + n] == clusters[i] + n:
                n += 1
            data += self.at(self.heap + (clusters[i] - 2) * self.cluster, min(n * self.cluster, size - len(data)))
            i += n
        return bytes(data[:size])

    def system(self):
        """The bitmap and the up-case table, from the root directory."""
        clusters = self.chain("the root directory", self.root, None, False)
        raw = self.read(clusters, len(clusters) * self.cluster)
        found = {}
        for i in range(0, len(raw), 32):
            if raw[i] == 0:
                break
            if raw[i] in (0x81, 0x82):
                if raw[i] in found:
                    self.fault("two entries of type %#x" % raw[i])
                found[raw[i]] = raw[i:i + 32]
        tables = {}
        for kind, name in ((0x81, "the bitmap"), (0x82, "the up-case table")):
            first, size = struct.unpack_from("<IQ", found[kind], 20)
            tables[kind] = self.read(self.chain(name, first, size, False), size)
        self.bitmap = tables[0x81]
        if rotate_sum(tables[0x82], 32) != struct.unpack_from("<I", found[0x82], 4)[0]:
            self.fault("the up-case table's checksum is wrong")
        units = struct.unpack("<%dH" % (len(tables[0x82]) // 2), tables[0x82])
        self.upcase, i = [], 0
        while i < len(units):
            if units[i] == 0xFFFF and i + 1 < len(units) and len(self.upcase) < 0xFFFF:
                self.upcase += range(len(self.upcase), len(self.upcase) + units[i + 1])
                i += 2
            else:
                self.upcase.append(units[i])
                i += 1
        self.upcase += range(len(self.upcase), 0x10000)
        return raw

    def directory(self, path, raw):
        i, names, ended = 0, set(), False
        subdirs = []
        while i < len(raw):
            kind = raw[i]
            if kind == 0:
                ended = True
            elif ended:
                self.fault("%s: an entry (%#x) after the end mark" % (path or "/", kind))
                break
            if kind != 0x85:
                if kind & 0xC0 == 0xC0:
                    self.fault("%s: a stray secondary entry %#x" % (path or "/", kind))
                i += 32
                continue
            n = raw[i + 1]
            s = raw[i:i + 32 * (n + 1)]
            i += 32 * (n + 1)
            if len(s) != 32 * (n + 1) or n < 2 or s[32] != 0xC0:
                self.fault("%s: a broken entry set" % (path or "/"))
                continue
            chars = s[32 + 3]
            parts = -(-chars // 15)
            if n < 1 + parts or any(s[32 * (2 + k)] != 0xC1 for k in range(parts)):
                self.fault("%s: an entry set without its whole name" % (path or "/"))
                continue
            text = b"".join(s[32 * (2 + k) + 2:32 * (3 + k)] for k in range(parts))
            if any(text[2 * chars:]):
                self.fault("%s: a name isn't padded with zeros" % (path or "/"))
            units = struct.unpack("<%dH" % chars, text[:2 * chars])
            name = text[:2 * chars].decode("utf-16-le", "replace")
            full = path + "/" + name
            if rotate_sum(s, 16, (2, 3)) != struct.unpack_from("<H", s, 2)[0]:
                self.fault("%s: wrong set checksum" % full)
            folded = struct.pack("<%dH" % chars, *(self.upcase[u] for u in units))
            if rotate_sum(folded, 16) != struct.unpack_from("<H", s, 36)[0]:
                self.fault("%s: wrong name hash" % full)
            if folded in names:
                self.fault("%s: the name is there twice" % full)
            names.add(folded)
            if any(u < 32 or chr(u) in '"*/:<>?\\|' for u in units):
                self.fault("%s: a character that isn't allowed" % full)
            attr = struct.unpack_from("<H", s, 4)[0]
            for o in (8, 12, 16):
                t = struct.unpack_from("<I", s, o)[0]
                if not (1 <= t >> 21 & 15 <= 12 and 1 <= t >> 16 & 31 and t >> 11 & 31 < 24 and t >> 5 & 63 < 60 and t & 31 < 30):
                    self.fault("%s: a bad timestamp %#x" % (full, t))
            flags = s[33]
            valid, = struct.unpack_from("<Q", s, 40)
            first, size = struct.unpack_from("<IQ", s, 52)
            if not flags & 1:
                self.fault("%s: AllocationPossible is clear" % full)
            if valid > size:
                self.fault("%s: ValidDataLength %d is past DataLength %d" % (full, valid, size))
            clusters = self.chain(full, first, size, bool(flags & 2))
            if attr & 0x10:
                if size == 0 or size % self.cluster or valid != size:
                    self.fault("%s: a directory of %d bytes (%d valid)" % (full, size, valid))
                self.files[full + "/"] = None
                subdirs.append((full, self.read(clusters, size)))
            else:
                self.files[full] = (clusters, size, valid, bool(flags & 2))
        for full, data in subdirs:
            self.directory(full, data)

    def data(self, path):
        clusters, size, valid, _ = self.files[path]
        return self.read(clusters, valid).ljust(size, b"\0")

    def check(self, dirty_ok):
        self.directory("", self.system())
        if self.flags & 2 and not dirty_ok:
            self.fault("VolumeDirty is set")
        marked = {i + 2 for i in range(self.count) if self.bitmap[i // 8] >> i % 8 & 1}
        lost, unmarked = marked - self.owner.keys(), self.owner.keys() - marked
        if lost:
            self.fault("%d clusters are marked used and nothing uses them (first: %d)" % (len(lost), min(lost)))
        if unmarked:
            c = min(unmarked)
            self.fault("%d clusters in use are marked free (first: %d, %s's)" % (len(unmarked), c, self.owner[c]))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("image")
    ap.add_argument("--offset", type=int, default=0)
    ap.add_argument("--list", action="store_true", help="each file: size, pieces, path")
    ap.add_argument("--hashes", action="store_true", help="each file: SHA-256, path")
    ap.add_argument("--dirty-ok", action="store_true")
    a = ap.parse_args()
    with open(a.image, "rb") as f:
        v = Volume(f, a.offset)
        v.check(a.dirty_ok)
        for path in sorted(v.files):
            if v.files[path] is None:
                if a.list or a.hashes:
                    print("dir", path)
                continue
            clusters, size, valid, contiguous = v.files[path]
            if a.list:
                pieces = sum(1 for i, c in enumerate(clusters) if i == 0 or c != clusters[i - 1] + 1)
                print("%d %d %s %s" % (size, pieces, "nofat" if contiguous else "fat", path))
            if a.hashes:
                print(hashlib.sha256(v.data(path)).hexdigest(), path)
        for text in v.faults:
            print("FAULT", text)
    sys.exit(bool(v.faults))


if __name__ == "__main__":
    main()
