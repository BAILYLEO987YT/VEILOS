"""Take a browser out of its Windows installer, with nothing but Python: what
test_rig.py needs for Edge (an MSI) and Brave (Chromium's mini_installer).

    MSI (an OLE compound file)
      └ MicrosoftEdgeInstaller, a program with a resource: LZMA, BCJ2, tar
          └ MicrosoftEdge_X64_*.exe, Chromium's mini_installer: a resource
              └ *.packed.7z, holding chrome.7z or msedge.7z
                  └ Chrome-bin\\..., the browser

The files read here are checked against a pinned hash first (test_rig.py)."""
import io, lzma, os, re, struct, sys, tarfile, zlib


def ole_streams(data):
    """(size, contents()) of each large stream of a compound file."""
    if data[:8] != bytes.fromhex("d0cf11e0a1b11ae1"):
        raise ValueError("not a compound file")
    size = 1 << struct.unpack_from("<H", data, 30)[0]
    root, = struct.unpack_from("<I", data, 48)
    cutoff, = struct.unpack_from("<I", data, 56)
    more, = struct.unpack_from("<I", data, 68)
    sector = lambda n: data[(n + 1) * size:(n + 2) * size]
    words = lambda b: struct.unpack("<%dI" % (len(b) // 4), b)
    END = 0xFFFFFFFA
    tables = list(struct.unpack_from("<109I", data, 76))
    while more < END:
        *t, more = words(sector(more))
        tables += t
    fat = [w for t in tables if t < END for w in words(sector(t))]

    def chain(n):
        while n < END:
            yield sector(n)
            n = fat[n]
    folder = b"".join(chain(root))
    for at in range(0, len(folder), 128):
        kind, start, length = folder[at + 66], *struct.unpack_from("<IQ", folder, at + 116)
        if kind == 2 and length >= cutoff:
            yield length, lambda s=start, n=length: b"".join(chain(s))[:n]


def resources(exe):
    """(size, offset) of each resource of a PE image."""
    pe, = struct.unpack_from("<I", exe, 60)
    count, = struct.unpack_from("<H", exe, pe + 6)
    opt = pe + 24
    sections = opt + struct.unpack_from("<H", exe, pe + 20)[0]
    wide = struct.unpack_from("<H", exe, opt)[0] == 0x20B

    def offset(rva):
        for i in range(count):
            vsize, va, rsize, raw = struct.unpack_from("<IIII", exe, sections + i * 40 + 8)
            if va <= rva < va + max(vsize, rsize):
                return rva - va + raw
        raise ValueError("an address outside the image")
    base = offset(struct.unpack_from("<I", exe, opt + (112 if wide else 96) + 16)[0])

    def walk(at):
        names, ids = struct.unpack_from("<HH", exe, at + 12)
        for i in range(names + ids):
            to, = struct.unpack_from("<I", exe, at + 20 + 8 * i)
            if to >> 31:
                yield from walk(base + (to & 0x7FFFFFFF))
            else:
                rva, size = struct.unpack_from("<II", exe, base + to)
                yield size, offset(rva)
    return walk(base)


def bcj2(main, calls, jumps, bits, size):
    """Undo the BCJ2 filter: x86 calls' and jumps' targets go back in."""
    out = bytearray()
    probs = [1024] * 258
    span, code, at = 0xFFFFFFFF, int.from_bytes(bits[1:5], "big"), 5
    call = jump = 0
    here = 0        # how much of `main` is written
    prev = 0        # the byte written last
    after = False   # that byte is a target's
    find = re.compile(rb"[\xe8\xe9]|(?<=\x0f)[\x80-\x8f]").search
    while len(out) < size:
        # A 0F that ends a target counts too; the search can't see it.
        if after and prev == 0x0F and here < len(main) and main[here] & 0xF0 == 0x80:
            hit = here
        else:
            m = find(main, here)
            hit = m.start() if m else -1
        if hit < 0:
            out += main[here:]
            break
        out += main[here:hit + 1]
        if hit > here:
            prev = main[hit - 1]
        op = main[hit]
        here = hit + 1
        if len(out) >= size:
            break
        which = prev if op == 0xE8 else 256 if op == 0xE9 else 257
        p = probs[which]
        bound = (span >> 11) * p
        if code < bound:
            span = bound
            probs[which] = p + ((2048 - p) >> 5)
            taken = False
        else:
            span -= bound
            code -= bound
            probs[which] = p - (p >> 5)
            taken = True
        if span < 1 << 24:
            span = span << 8 & 0xFFFFFFFF
            code = (code << 8 | bits[at]) & 0xFFFFFFFF
            at += 1
        after = taken
        if not taken:
            prev = op
            continue
        if op == 0xE8:
            target = calls[call:call + 4]
            call += 4
        else:
            target = jumps[jump:jump + 4]
            jump += 4
        target = (int.from_bytes(target, "big") - (len(out) + 4)) & 0xFFFFFFFF
        out += target.to_bytes(4, "little")
        prev = target >> 24
    if len(out) < size:
        raise ValueError("BCJ2: %d bytes, not %d" % (len(out), size))
    del out[size:]
    return out


# -----| 7-Zip archives |-----

def raw_lzma(data, method, props, size):
    if method == b"\x03\x01\x01":
        head = props + struct.pack("<Q", size)
        return lzma.LZMADecompressor(format=lzma.FORMAT_ALONE).decompress(head + data, size)
    if method == b"\x21":
        p = props[0]
        chosen = [{"id": lzma.FILTER_LZMA2, "dict_size": (2 | p & 1) << p // 2 + 11}]
        return lzma.LZMADecompressor(format=lzma.FORMAT_RAW, filters=chosen).decompress(data, size)
    if method == b"\x00":
        return data[:size]
    raise ValueError("7z: method %s isn't known here" % method.hex())


class Reader:
    def __init__(self, data):
        self.d, self.at = data, 0

    def byte(self):
        self.at += 1
        return self.d[self.at - 1]

    def take(self, n):
        self.at += n
        return self.d[self.at - n:self.at]

    def number(self):
        first, mask, value = self.byte(), 0x80, 0
        for i in range(8):
            if not first & mask:
                return value | (first & (mask - 1)) << 8 * i
            value |= self.byte() << 8 * i
            mask >>= 1
        return value

    def flags(self, n):
        b = self.take((n + 7) // 8)
        return [bool(b[i // 8] & 0x80 >> i % 8) for i in range(n)]

    def digests(self, n):
        """n CRCs, None for one that isn't given."""
        known = [True] * n if self.byte() else self.flags(n)
        return [int.from_bytes(self.take(4), "little") if k else None for k in known]


def folder_of(r):
    coders = []
    for _ in range(r.number()):
        f = r.byte()
        method = bytes(r.take(f & 15))
        ins, outs = (r.number(), r.number()) if f & 0x10 else (1, 1)
        coders.append((method, ins, outs, bytes(r.take(r.number())) if f & 0x20 else b""))
    inputs, outputs = sum(c[1] for c in coders), sum(c[2] for c in coders)
    binds = dict((r.number(), r.number()) for _ in range(outputs - 1))
    n = inputs - len(binds)
    packed = [r.number() for _ in range(n)] if n > 1 else [i for i in range(inputs) if i not in binds]
    return coders, binds, packed


def streams_info(r):
    """Where the packed streams are, the folders, and each one's files' (size, CRC)."""
    start, packs, folders, split = 0, [], [], None
    while (k := r.number()) != 0:
        if k == 6:
            start, n = r.number(), r.number()
            while (k := r.number()) != 0:
                if k == 9:
                    packs = [r.number() for _ in range(n)]
                else:
                    r.digests(n)
        elif k == 7:
            assert r.number() == 0x0B
            n = r.number()
            assert r.byte() == 0
            folders = [folder_of(r) for _ in range(n)]
            assert r.number() == 0x0C
            sizes = [[r.number() for c in f[0] for _ in range(c[2])] for f in folders]
            crcs = [None] * n
            while (k := r.number()) != 0:
                crcs = r.digests(n)
            folders = [(*f, s, c) for f, s, c in zip(folders, sizes, crcs)]
        elif k == 8:
            counts = [1] * len(folders)
            k = r.number()
            if k == 0x0D:
                counts = [r.number() for _ in folders]
                k = r.number()
            split = []
            for c, f in zip(counts, folders):
                s = [r.number() for _ in range(c - 1)] if k == 9 else []
                split.append([[n, None] for n in s + [last_size(f) - sum(s)]] if c else [])
            if k == 9:
                k = r.number()
            # One file in a folder: the folder's CRC is its.
            for files, f in zip(split, folders):
                if len(files) == 1:
                    files[0][1] = f[4]
            left = [file for files in split for file in files if file[1] is None]
            while k != 0:
                if k == 0x0A:
                    for file, crc in zip(left, r.digests(len(left))):
                        file[1] = crc
                else:
                    raise ValueError("7z: files' property %d" % k)
                k = r.number()
        else:
            raise ValueError("7z: property %d" % k)
    return start, packs, folders, split if split is not None else [[[last_size(f), f[4]]] for f in folders]


def last_size(f):
    """The size of a folder's output: the one no other coder reads."""
    return next(s for i, s in enumerate(f[3]) if i not in f[1].values())


def unpack_folder(data, at, packs, f):
    coders, binds, packed, sizes, _ = f
    given = {}
    for i, n in zip(packed, packs):
        given[i] = data[at:at + n]
        at += n
    first_in = [sum(c[1] for c in coders[:i]) for i in range(len(coders))]

    def output(o):
        method, ins, outs, props = coders[o]     # each coder here has one output
        assert outs == 1
        src = [given[i] if i in given else output(binds[i]) for i in range(first_in[o], first_in[o] + ins)]
        if method == b"\x03\x03\x01\x1b":
            return bcj2(*src, sizes[o])
        return raw_lzma(src[0], method, props, sizes[o])
    return output(next(i for i in range(len(coders)) if i not in binds.values()))


def seven_zip(data):
    """(name, contents) of each file of a 7z archive."""
    if data[:6] != b"7z\xbc\xaf\x27\x1c":
        raise ValueError("not a 7z archive")
    at, size = struct.unpack_from("<QQ", data, 12)
    r = Reader(bytes(data[32 + at:32 + at + size]))
    while (k := r.number()) == 0x17:
        start, packs, folders, _ = streams_info(r)
        r = Reader(bytes(unpack_folder(data, 32 + start, packs, folders[0])))
    assert k == 1
    start = packs = folders = split = None
    names, empty, dirs = [], [], []
    while (k := r.number()) != 0:
        if k == 4:
            start, packs, folders, split = streams_info(r)
        elif k == 5:
            count = r.number()
            empty, dirs = [False] * count, []
            while (k := r.number()) != 0:
                body = Reader(r.take(r.number()))
                if k == 0x11:
                    assert body.byte() == 0
                    names = body.d[1:].decode("utf-16le").split("\0")[:count]
                elif k == 0x0E:
                    empty = body.flags(count)
                elif k == 0x0F:
                    files = iter(body.flags(sum(empty)))
                    dirs = [not next(files) if e else False for e in empty]
        else:
            raise ValueError("7z: header part %d" % k)
    dirs = dirs or empty
    whole = iter(zip(names, empty, dirs))
    at = 32 + start
    for f, parts in zip(folders, split):
        n = len(f[2])
        contents = memoryview(unpack_folder(data, at, packs[:n], f))
        at += sum(packs[:n])
        packs = packs[n:]
        for size, crc in parts:
            for name, nothing, is_dir in whole:
                if not nothing:
                    if crc is not None and zlib.crc32(contents[:size]) != crc:
                        raise ValueError("7z: %s came out damaged" % name)
                    yield name, contents[:size]
                    break
                if not is_dir:
                    yield name, b""
            contents = contents[size:]
    for name, nothing, is_dir in whole:
        if nothing and not is_dir:
            yield name, b""


# -----| the installers |-----

def browser_archive(exe):
    """mini_installer's archive of the browser, out of its .packed.7z."""
    for size, at in sorted(resources(exe), reverse=True):
        if exe[at:at + 6] == b"7z\xbc\xaf\x27\x1c":
            for name, data in seven_zip(memoryview(exe)[at:at + size]):
                if name.lower().endswith(".7z"):
                    return bytes(data)
            return exe[at:at + size]
    raise ValueError("no archive in the installer")


def edge_exe(msi):
    """MicrosoftEdge_X64_*.exe out of Edge's MSI."""
    updater = max(ole_streams(msi), key=lambda s: s[0])[1]()
    size, at = max(resources(updater))
    packed = lzma.LZMADecompressor(format=lzma.FORMAT_ALONE).decompress(updater[at:at + size])
    whole, *sizes = struct.unpack_from("<5I", packed)
    parts, at = [], 20
    for n in sizes:
        parts.append(packed[at:at + n])
        at += n
    with tarfile.open(fileobj=io.BytesIO(bcj2(*parts, whole))) as tar:
        exe = max((m for m in tar if m.name.startswith("MicrosoftEdge_X64_")), key=lambda m: m.size)
        return tar.extractfile(exe).read()


def unpack(installer, to):
    with open(installer, "rb") as f:
        data = f.read()
    if data[:2] != b"MZ":
        data = edge_exe(data)
    for name, contents in seven_zip(browser_archive(data)):
        parts = name.replace("\\", "/").split("/")
        # The program beside its DLL, as in Chromium's zips, not in a folder
        # named after the version.
        if parts[0] == "Chrome-bin":
            parts = parts[1:]
        if re.fullmatch(r"\d+(\.\d+){3}", parts[0]):
            parts = parts[1:]
        if not parts or any(p in ("", ".", "..") or ":" in p for p in parts):
            raise ValueError("a name that isn't a file's: %r" % name)
        path = os.path.join(to, *parts)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(contents)


if __name__ == "__main__":
    unpack(*sys.argv[1:])
