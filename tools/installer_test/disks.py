"""Disk images: making them, and reading them from the host."""
import hashlib
import os
import struct
import subprocess

from vm import T


def sh(*a):
    subprocess.run(a, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def blank(name, mib):
    path = f"{T}/{name}.img"
    if os.path.exists(path):
        os.remove(path)
    with open(path, "wb") as f:
        f.truncate(mib << 20)
    return path


def copy(src, name):
    sh("cp", "--sparse=always", f"{T}/{src}.img", f"{T}/{name}.img")
    return f"{T}/{name}.img"


def _put(path, start, mib, *mkfs):
    part = blank(os.path.basename(path)[:-4] + "-part", mib)
    sh(*mkfs, part)
    sh("dd", f"if={part}", f"of={path}", f"seek={start}", "conv=notrunc,sparse", "bs=512")
    os.remove(part)


def windows(name, kind):
    """An 8 GiB disk as Windows and others leave one."""
    path = blank(name, 8192)
    if kind == "uefi":
        sh("sgdisk", "-n", "1:2048:+100M", "-t", "1:ef00", "-n", "2:0:+16M", "-t", "2:0c01", "-n", "3:0:+3G", "-t", "3:0700",
           "-n", "4:0:+500M", "-t", "4:2700", "-n", "5:0:+1G", "-t", "5:8300", path)
        _put(path, 2048, 100, "mkfs.fat", "-F", "32")
        _put(path, 2048 + (116 << 11), 3072, "mkfs.ntfs", "-F", "-Q")
    else:
        entry = lambda a, t, s, n: struct.pack("<B3sB3sII", a, b"\xfe\xff\xff", t, b"\xfe\xff\xff", s, n)
        with open(path, "r+b") as f:
            f.write(b"\x33\xc0" + b"W" * 438 + b"\1\2\3\4\0\0" + entry(0x80, 7, 2048, 6 << 20) + entry(0, 15, 8 << 20, 2 << 20) + bytes(32) + b"\x55\xaa")
        _put(path, 2048, 3072, "mkfs.ntfs", "-F", "-Q")
    return path


def faulty(name, image, sector=None):
    """A -drive for `image` whose writes fail: all, or those touching `sector`."""
    conf = f"{T}/{name}.conf"
    with open(conf, "w") as f:
        f.write('[inject-error]\nevent = "write_aio"\nerrno = "5"\n' + (f'sector = "{sector}"\n' if sector else ""))
    return f"driver=raw,file.driver=blkdebug,file.config={conf},file.image.driver=file,file.image.filename={image}"


def slow(image):
    return f"file={image},format=raw,throttling.bps-write=6000000"


def parts(image):
    """[(first, last sector)] by the partition table; [] without one."""
    b = open(image, "rb").read(1 << 20)
    if b[510:512] != b"\x55\xaa":
        return []
    if b[512:520] == b"EFI PART":
        n = struct.unpack_from("<I", b, 592)[0]
        entries = [b[1024 + i * 128:1152 + i * 128] for i in range(n)]
        return [struct.unpack_from("<QQ", e, 32) for e in entries if any(e[:16])]
    return [(s, s + n - 1) for s, n in (struct.unpack_from("<II", b, 454 + i * 16) for i in range(4)) if n]


def no_table(image):
    b = open(image, "rb").read(1024)
    return not any(b[:512]) and b[512:520] != b"EFI PART"


def md5(image, first=0, count=None):
    h, left = hashlib.md5(), (count if count is not None else os.path.getsize(image) // 512 - first) * 512
    with open(image, "rb") as f:
        f.seek(first * 512)
        while left > 0 and (d := f.read(min(left, 1 << 22))):
            h.update(d)
            left -= len(d)
    return h.hexdigest()


def outside_volume(image):
    first, last = parts(image)[-1]
    return md5(image, 0, first), md5(image, last + 1)


def put(image, text, path):
    """Write a file into the VEILOS volume (its folders are made)."""
    at = f"{image}@@{parts(image)[-1][0] * 512}"
    folders = path.split("/")[1:-1]
    for n in range(1, len(folders) + 1):
        subprocess.run(["mmd", "-D", "s", "-i", at, "::/" + "/".join(folders[:n])], stdin=subprocess.DEVNULL, capture_output=True)
    subprocess.run(["mcopy", "-o", "-i", at, "-", "::" + path], input=text.encode(), check=True)


def get(image, path):
    at = f"{image}@@{parts(image)[-1][0] * 512}"
    return subprocess.run(["mtype", "-i", at, "::" + path], capture_output=True, text=True, check=True).stdout


def tree(image, name):
    """{path: md5} of the VEILOS volume, but its journal."""
    d = f"{T}/tree-{name}"
    subprocess.run(["rm", "-rf", d], check=True)
    os.mkdir(d)
    sh("mcopy", "-s", "-n", "-Q", "-i", f"{image}@@{parts(image)[-1][0] * 512}", "::/", d + "/")
    out = {}
    for root, _, files in os.walk(d):
        for f in files:
            if f.upper() != "VEILOS.JNL":
                p = os.path.join(root, f)
                out[os.path.relpath(p, d)] = hashlib.md5(open(p, "rb").read()).hexdigest()
    subprocess.run(["rm", "-rf", d], check=True)
    return out


def damage(image):
    """What fsck.fat (and sgdisk) say is wrong. Not the volume label, which
    VEILOS's volumes have in the boot sector only (tools/mkdisk.py)."""
    first, last = parts(image)[-1]
    part = image + ".volume"
    sh("dd", f"if={image}", f"of={part}", f"skip={first}", f"count={last - first + 1}", "bs=512", "conv=sparse")
    text = subprocess.run(["fsck.fat", "-n", part], capture_output=True, text=True).stdout
    os.remove(part)
    known = ("fsck.fat 4", "Label in boot", "Auto-removing", "Leaving file", os.path.basename(part))
    out = [l for l in text.splitlines() if l.strip() and not any(k in l for k in known)]
    if open(image, "rb").read(520)[512:] == b"EFI PART":
        v = subprocess.run(["sgdisk", "-v", image], capture_output=True, text=True).stdout
        if "No problems found" not in v:
            out.append(v)
    return out
