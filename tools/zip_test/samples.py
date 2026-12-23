#!/usr/bin/env python3
"""samples.py DIR -- make the archives zip_test and QEMU check the zip code with.

DIR/tree        what's in the good ones
DIR/good/*.zip  the tree, archived by Info-ZIP, 7-Zip and Python in several
                ways: each must extract to exactly the tree
DIR/other/*.zip archives with something unusual that must still be read
DIR/bad/*.zip   hostile or damaged ones: each must be refused, or the file
                that is damaged must be
"""
import os, random, shutil, struct, subprocess, sys, zipfile, zlib

out = os.path.abspath(sys.argv[1])
rnd = random.Random(5)
for d in ("tree", "good", "other", "bad"):
    os.makedirs(os.path.join(out, d))
tree = os.path.join(out, "tree")


def put(name, data, t):
    p = os.path.join(tree, name)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "wb") as f:
        f.write(data)
    os.utime(p, (t, t))


T = 1700000000
text = ("The quick brown fox jumps over the lazy dog. " * 40 + "\n").encode()
put("readme.txt", text, T)
put("empty.txt", b"", T + 86400)
put("One Byte", b"x", T + 2 * 86400)
put("docs/long name with spaces.txt", text * 300, T + 3600)
put("docs/deep/er/still/file.bin", rnd.randbytes(300_001), T + 7200)
put("docs/zeros.bin", bytes(3_000_000), T + 10800)
put("docs/numbers.csv", "".join(f"{i},{i*i},{rnd.random()}\n" for i in range(30000)).encode(), T)
put("caf\u00e9/\u00fcber \u65e5\u672c\u8a9e.txt", "gr\u00fc\u00dfe\n".encode(), T)
put("exact64k.bin", rnd.randbytes(65536), T)
os.makedirs(os.path.join(tree, "empty folder"))
for i in range(60):
    put(f"many/file{i}.txt", f"file {i}\n".encode() * i, T + i * 60)


def run(*a):
    subprocess.run(a, cwd=tree, check=True, stdout=subprocess.DEVNULL)


def g(n):
    return os.path.join(out, "good", n)


for level in (0, 1, 6, 9):
    run("zip", "-q", "-r", f"-{level}", g(f"infozip{level}.zip"), ".")
# Written to a pipe: sizes after the data (data descriptors), ZIP64 fields.
with open(g("infozip-pipe.zip"), "wb") as f:
    subprocess.run(["zip", "-q", "-r", "-", "."], cwd=tree, check=True, stdout=f)
run("zip", "-q", "-r", "-fz", g("infozip-zip64.zip"), ".")
run("7z", "a", "-tzip", "-bd", g("7zip.zip"), ".")
run("7z", "a", "-tzip", "-mx=9", "-bd", g("7zip9.zip"), ".")
run("7z", "a", "-tzip", "-mx=0", "-bd", g("7zip0.zip"), ".")


def python(name, method, zip64=False):
    with zipfile.ZipFile(g(name), "w", method) as z:
        for root, dirs, files in os.walk(tree):
            for n in sorted(dirs) + sorted(files):
                p = os.path.join(root, n)
                info = zipfile.ZipInfo.from_file(p, os.path.relpath(p, tree))
                info.compress_type = method
                if info.is_dir():
                    z.writestr(info, b"")
                    continue
                with z.open(info, "w", force_zip64=zip64) as d, open(p, "rb") as s:
                    shutil.copyfileobj(s, d)


python("python.zip", zipfile.ZIP_DEFLATED)
python("python-stored.zip", zipfile.ZIP_STORED)
python("python-zip64.zip", zipfile.ZIP_DEFLATED, True)


# -----| by hand |-----

class Zip:
    """A zip written field by field, so each can be wrong."""

    def __init__(self):
        self.b, self.dir, self.n = b"", b"", 0

    def add(self, name, data=b"", method=8, crc=None, size=None, packed=None, flags=0, local=None, offset=None,
            host=0, attr=0, raw=None, extra=b"", psize=None):
        name = name if isinstance(name, bytes) else name.encode()
        crc = zlib.crc32(data) if crc is None else crc
        if raw is None:
            c = zlib.compressobj(9, 8, -15)
            raw = c.compress(data) + c.flush() if method == 8 else data
        size = len(data) if size is None else size
        psize = len(raw) if psize is None else psize
        at = len(self.b) if offset is None else offset
        if offset is None:
            ln = name if local is None else local
            self.b += struct.pack("<IHHHHHIIIHH", 0x04034B50, 20, flags, method, 0x6000, 0x5A21, crc, psize, size,
                                  len(ln), 0) + ln + raw
        self.dir += struct.pack("<IBBHHHHHIIIHHHHHII", 0x02014B50, 20, host, 20, flags, method, 0x6000, 0x5A21, crc,
                                psize, size, len(name), len(extra), 0, 0, 0, attr, at) + name + extra
        self.n += 1
        return self

    def end(self, count=None, dir_size=None, dir_at=None, comment=b"", disk=0):
        n = self.n if count is None else count
        return self.b + self.dir + struct.pack("<IHHHHIIH", 0x06054B50, disk, disk, n, n,
                                               len(self.dir) if dir_size is None else dir_size,
                                               len(self.b) if dir_at is None else dir_at, len(comment)) + comment


def save(kind, name, data):
    with open(os.path.join(out, kind, name), "wb") as f:
        f.write(data)


ok = lambda: Zip().add("hello.txt", b"hello\n")
save("other", "cp437-names.zip", Zip().add(b"caf\x82.txt", b"e acute\n").add(b"\x81ber/\x94l.txt", b"oil\n").end())
save("other", "utf8-unflagged-mac.zip", Zip().add("caf\u00e9.txt", b"mac\n", host=3, attr=0o100644 << 16).end())
u = "\u00e9t\u00e9.txt".encode()
save("other", "unicode-extra.zip", Zip().add(b"?t?.txt", b"summer\n", extra=struct.pack("<HHBI", 0x7075, 5 + len(u), 1,
     zlib.crc32(b"?t?.txt")) + u).end())
save("other", "backslashes.zip", Zip().add("folder\\sub\\file.txt", b"windows\n").end())
save("other", "comment.zip", ok().end(comment=b"PK\x05\x06 not the end, " + b"x" * 300))
save("other", "prefix.zip", b"#!/bin/sh\necho self-extracting\n" * 9 + ok().end())
save("other", "illegal-characters.zip", Zip().add("what?.txt", b"1\n").add("aux: notes*.txt", b"2\n").add("dot.", b"3\n").end())
save("other", "same-name-twice.zip", ok().add("hello.txt", b"second\n").add("HELLO.TXT", b"third\n").end())
save("other", "empty.zip", Zip().end())
save("other", "no-folder-entries.zip", Zip().add("a/b/c.txt", b"deep\n").add("a/d.txt", b"less\n").end())

# Names that lead out of the folder.
for k, n in {
    "dotdot": "../evil.txt", "dotdot-inside": "a/../../evil.txt", "dotdot-middle": "a/../b.txt",
    "backslash-dotdot": "..\\evil.txt", "mixed-dotdot": "a\\..\\../evil.txt", "absolute": "/evil.txt",
    "backslash-absolute": "\\evil.txt", "drive": "C:\\evil.txt", "drive-relative": "C:evil.txt",
    "unc": "\\\\server\\share\\evil.txt", "dots-and-spaces": "a/.. /evil.txt", "three-dots": "a/.../evil.txt",
}.items():
    save("bad", f"name-{k}.zip", ok().add(n, b"evil\n").end())
save("bad", "name-cp437-dotdot.zip", ok().add(b"\x82/../../evil.txt", b"evil\n").end())
save("bad", "name-unicode-extra-dotdot.zip", ok().add(b"nice.txt", b"evil\n", extra=struct.pack(
    "<HHBI", 0x7075, 5 + 11, 1, zlib.crc32(b"nice.txt")) + b"../evil.txt").end())

# Bombs.
c = zlib.compressobj(9, 8, -15)
zeros = c.compress(bytes(10_000_000)) + c.flush()
save("bad", "bomb-lies-about-size.zip", Zip().add("small.txt", b"", raw=zeros, size=10, crc=0).end())
z = Zip().add("kernel", bytes(1_000_000))
for i in range(2000):
    z.add("kernel", bytes(1_000_000), offset=0)
save("bad", "bomb-overlapping.zip", z.end())
z = Zip()
for i in range(6):
    z.add(f"huge{i}.bin", b"", raw=b"\x03\x00", size=0xFFFFFF00, crc=0)
save("bad", "bomb-more-than-the-disk.zip", z.end())

# Damage.
whole = ok().add("second.txt", text * 20).end()
save("bad", "crc.zip", Zip().add("good.txt", b"good\n").add("bad.txt", b"hello\n", crc=1).end())
save("bad", "stored-crc.zip", Zip().add("bad.txt", b"hello\n", method=0, crc=1).end())
save("bad", "bad-deflate.zip", Zip().add("bad.txt", b"", raw=b"\xff" * 50, size=500, crc=5).end())
save("bad", "short-deflate.zip", Zip().add("bad.txt", b"", raw=zeros[:200], size=10_000_000, crc=5).end())
save("bad", "local-name-differs.zip", Zip().add("shown.txt", b"hello\n", local=b"other.txt").end())
save("bad", "encrypted.zip", ok().add("secret.txt", b"secret\n", flags=1).end())
save("bad", "lzma.zip", ok().add("new.txt", b"abc", method=14).end())
save("bad", "link.zip", ok().add("link", b"/etc/keys", method=0, host=3, attr=0o120777 << 16).end())
save("bad", "count-wrong.zip", ok().end(count=5))
save("bad", "directory-outside.zip", ok().end(dir_at=0x7FFFFFF0))
save("bad", "directory-size-huge.zip", ok().end(dir_size=0xFFFFFFF0))
save("bad", "entry-outside.zip", Zip().add("a.txt", b"a", offset=0x7FFFFFF0).end())
save("bad", "packed-size-huge.zip", Zip().add("a.txt", b"a", psize=0xFFFFFFF0).end())
save("bad", "split.zip", ok().end(disk=3))
z64 = struct.pack("<HHQQQ", 1, 24, 2**64 - 1, 2**64 - 1, 2**64 - 1)
z = ok()
z.dir += struct.pack("<IBBHHHHHIIIHHHHHII", 0x02014B50, 45, 0, 45, 0, 8, 0x6000, 0x5A21, 0, 0xFFFFFFFF, 0xFFFFFFFF, 5,
                     len(z64), 0, 0, 0, 0, 0xFFFFFFFF) + b"a.txt" + z64
z.n += 1
save("bad", "zip64-overflow.zip", z.end())
part = whole[:-22]  # without its end record
at = len(part)
e64 = struct.pack("<IQHHIIQQQQ", 0x06064B50, 44, 45, 45, 0, 0, 2**64 - 1, 2**64 - 1, 2**64 - 1, 2**64 - 1)
save("bad", "zip64-end-overflow.zip", part + e64 + struct.pack("<IIQI", 0x07064B50, 0, at, 1)
     + struct.pack("<IHHHHIIH", 0x06054B50, 0, 0, 0xFFFF, 0xFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0))
save("bad", "long-name.zip", ok().add("n" * 5000, b"x").end())
save("bad", "too-deep.zip", ok().add("d/" * 500 + "f", b"x").end())
save("bad", "not-a-zip.zip", text)
save("bad", "nothing.zip", b"")
for cut in (3, 21, 60, len(whole) // 2, len(whole) - 30, len(whole) - 1):
    save("bad", f"cut-at-{cut}.zip", whole[:cut])
