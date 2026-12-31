#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR [CASE...] -- damage the accounts and the owners'
table on a disk, start VEILOS from it in QEMU, and look at what it did.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios). Needs QEMU and
mtools. Exit status 0 if every case is as expected."""
import concurrent.futures, json, os, re, socket, subprocess, sys, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
USERS, COPY, BAD = "/etc/users2.vdb", "/etc/users2.bak", "/etc/users2.vdb.bad"
OWNERS, OWNERS_COPY = "/etc/owners.vdb", "/etc/owners.bak"
# As a build before the checksum wrote it. boss signs in by itself.
OLD = (b"# VEILOS users v2 - do not edit by hand\n@setup=done\n"
       b"user=boss\trole=Admin\tuid=1000\thome=/home/boss\tflags=eak\tsteps=\n"
       b"user=ann\trole=Standard\tuid=1001\thome=/home/ann\tflags=ek\tsteps=\n")
KEYS = {" ": "spc", ".": "dot", "/": "slash"}


class Pc:
    """VEILOS from `disk`, where the kernel image finds its files. `unread`:
    byte offsets of the disk whose sectors can't be read. `extra`: more of
    QEMU's arguments."""

    def __init__(self, folder, kernel, disk, unread=(), extra=()):
        self.log_path, sock = folder + "/serial.log", folder + "/qmp"
        for f in (self.log_path, sock):
            if os.path.exists(f):
                os.remove(f)
        if unread:
            with open(folder + "/faults", "w") as f:
                f.writelines('[inject-error]\nevent = "read_aio"\nerrno = "5"\nsector = "%d"\nonce = "off"\n\n' % (o // 512) for o in unread)
            drive = "file.driver=blkdebug,file.config=%s/faults,file.image.driver=file,file.image.filename=%s" % (folder, disk)
        else:
            drive = "file=" + disk
        self.p = subprocess.Popen(
            ["qemu-system-x86_64", "-cpu", "qemu64", "-smp", "2", "-m", "1G", "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none", "-nic", "none",
             "-drive", "format=raw,snapshot=on,file=" + kernel, "-drive", "id=disk,if=none,format=raw," + drive,
             "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0", "-qmp", "unix:%s,server=on,wait=off" % sock, "-serial", "file:" + self.log_path, *extra],
            stdin=subprocess.DEVNULL)
        end = time.monotonic() + 150
        while "gui_refresh_task started" not in self.log():
            if time.monotonic() > end or self.p.poll() is not None or "KERNEL PANIC" in self.log():
                self.p.kill()
                raise RuntimeError("no desktop: see " + self.log_path)
            time.sleep(0.5)
        time.sleep(5)
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(sock)
        self.f = self.s.makefile()
        self.f.readline()
        self.tell("qmp_capabilities")

    def log(self):
        return open(self.log_path, errors="replace").read() if os.path.exists(self.log_path) else ""

    def tell(self, execute, **arguments):
        self.s.sendall(json.dumps({"execute": execute, "arguments": arguments}).encode())
        while "event" in (a := json.loads(self.f.readline())):
            pass
        assert "error" not in a, a
        return a["return"]

    def key(self, keys):
        self.tell("send-key", keys=[{"type": "qcode", "data": k} for k in keys.split("-")], **{"hold-time": 40})
        time.sleep(0.12)

    def line(self, text):
        for c in text:
            self.key(KEYS.get(c, c))
        self.key("ret")

    def off(self, picture):
        """The power button: VEILOS saves and turns itself off."""
        self.tell("screendump", filename=picture, format="png")
        self.tell("system_powerdown")
        try:
            self.p.wait(40)
        except subprocess.TimeoutExpired:
            self.p.kill()
            raise RuntimeError("did not turn off")
        return self.log()


def start_of(disk):
    """Where the volume is: the GPT's or MBR's largest partition."""
    with open(disk, "rb") as f:
        head = f.read(4096)
    if head[512:520] == b"EFI PART":
        best = 0
        for i in range(8):
            e = head[1024 + i * 128:1024 + (i + 1) * 128]
            a, b = int.from_bytes(e[32:40], "little"), int.from_bytes(e[40:48], "little")
            if any(e[:16]) and b - a > best:
                best, at = b - a, a * 512
        return at
    parts = [(int.from_bytes(head[i + 12:i + 16], "little"), int.from_bytes(head[i + 8:i + 12], "little")) for i in range(446, 510, 16)]
    return max(parts)[1] * 512


def mtools(disk, *command, data=None):
    return subprocess.run([command[0], "-i", "%s@@%d" % (disk, start_of(disk)), *command[1:]], input=data, capture_output=True)


def get(disk, path):
    r = mtools(disk, "mtype", "::" + path)
    return r.stdout if r.returncode == 0 else None


def put(disk, path, data):
    mtools(disk, "mdel", "::" + path)
    if data is not None:
        r = mtools(disk, "mcopy", "-", "::" + path, data=data)
        assert r.returncode == 0, r.stderr


def where(disk, path):
    """Where the file `path` starts on the disk (FAT32)."""
    cluster = int(re.search(rb"<(\d+)", mtools(disk, "mshowfat", "::" + path).stdout)[1])
    at = start_of(disk)
    with open(disk, "rb") as f:
        f.seek(at)
        b = f.read(512)
        n = lambda o, size: int.from_bytes(b[o:o + size], "little")
        found = at + (n(14, 2) + b[16] * n(36, 4) + (cluster - 2) * b[13]) * 512
        f.seek(found)
        assert f.read(17) == b"# VEILOS users v2", "not where the file is"
    return found


def names(data):
    return re.findall(rb"^user=(\w+)", data or b"", re.M)


ALL = [b"root", b"boss", b"ann", b"guest"]


def wrong(data, a, b):
    assert a in data, "nothing to damage"
    return data.replace(a, b, 1)


byte = lambda d: wrong(d, b"user=ann", b"user=\xffnn")
role = lambda d: wrong(d, b"role=standard", b"role=xtandard")
# What is damaged, and what comes of it: "main" (the file is used), "copy",
# "locked" (nobody signs in, nothing written), "new" (the first-boot setup).
CASES = {
    "good": (lambda m, c: (m, c), "main"),
    "byte": (lambda m, c: (byte(m), c), "copy"),
    "role": (lambda m, c: (role(m), c), "copy"),
    "cut": (lambda m, c: (m[:len(m) * 2 // 3], c), "copy"),
    "cut-early": (lambda m, c: (m[:45], c), "copy"),
    "empty": (lambda m, c: (b"", c), "copy"),
    "zeros": (lambda m, c: (bytes(len(m)), c), "copy"),
    "gone": (lambda m, c: (None, c), "copy"),
    "copy-byte": (lambda m, c: (m, byte(c)), "main"),
    "copy-gone": (lambda m, c: (m, None), "main"),
    "both": (lambda m, c: (byte(m), role(c)), "locked"),
    "gone-byte": (lambda m, c: (None, byte(c)), "locked"),
    "old": (lambda m, c: (OLD, None), "main"),
    "old-byte": (lambda m, c: (byte(OLD), None), "locked"),
    "old-cut": (lambda m, c: (OLD[:-9], None), "locked"),
    "none": (lambda m, c: (None, None), "new"),
}


def case(name, kernel, out, base):
    folder = out + "/" + name
    os.makedirs(folder, exist_ok=True)
    disk = folder + "/disk.img"
    subprocess.run(["cp", "--sparse=always", base, disk], check=True)
    m, c = get(disk, USERS), get(disk, COPY)
    picture, bad = folder + "/end.png", []

    def want(what, ok):
        if not ok:
            bad.append(what)
    if name == "change":
        pc = Pc(folder, kernel, disk)
        pc.key("meta_l-s")
        time.sleep(2)
        pc.line("terminal")
        time.sleep(4)
        pc.line("useradd bob standard")
        time.sleep(2)
        for _ in range(2):
            pc.line("bobpass77")
            time.sleep(2)
        pc.off(picture)
        want("bob in both", names(get(disk, USERS)) == names(get(disk, COPY)) and b"bob" in names(get(disk, USERS)))
        Pc(folder, kernel, disk).off(picture)
        want("bob after a restart", b"bob" in names(get(disk, USERS)))
    elif name in ("unread", "unread-both"):
        chosen = [where(disk, p) for p in ([USERS, COPY] if name == "unread-both" else [USERS])]
        log = Pc(folder, kernel, disk, chosen).off(picture)
        after = get(disk, USERS)
        if name == "unread-both":
            want("nobody signed in", "signed in automatically" not in log and "nobody can sign in" in log)
            want("nothing written", (after, get(disk, COPY)) == (m, c))
        else:
            want("the copy used", "users2.bak is whole: used" in log and "signed in automatically" in log)
            want("the accounts kept", names(after) == ALL and names(get(disk, COPY)) == ALL)
    elif name in ("owners-byte", "owners-both"):
        o = get(disk, OWNERS)
        damaged = wrong(o, b"/tmp\tshared", b"/tmp\t\xffhared")
        put(disk, OWNERS, damaged)
        if name == "owners-both":
            put(disk, OWNERS_COPY, damaged)
        log = Pc(folder, kernel, disk).off(picture)
        after = get(disk, OWNERS)
        want("the damaged one kept", get(disk, OWNERS + ".bad") == damaged)
        want("both the same", after == get(disk, OWNERS_COPY))
        if name == "owners-both":
            want("no owner made up", b"\n@default=4294967294\n" in after and "administrators only" in log)
        else:
            want("as it was", after == o)
        want("accounts untouched", names(get(disk, USERS)) == ALL)
    else:
        damage, expected = CASES[name]
        m, c = damage(m, c)
        put(disk, USERS, m)
        put(disk, COPY, c)
        log = Pc(folder, kernel, disk).off(picture)
        after, copy = get(disk, USERS), get(disk, COPY)
        signed_in = "signed in automatically" in log
        if expected in ("main", "copy"):
            want("boss signed in", signed_in)
            want("every account there", names(after) == names(copy) and sorted(names(after)) == sorted(ALL))
            want("both the same, with a checksum", after == copy and b"\n@crc=" in after)
            want("said so", ("users2.bak is whole: used" in log) == (expected == "copy"))
            want("the damaged one kept", get(disk, BAD) == (m if expected == "copy" else None))
        elif expected == "locked":
            want("nobody signed in", not signed_in and "nobody can sign in" in log)
            want("nothing written", (after, copy) == (m, c) and get(disk, BAD) is None)
        else:
            want("the first-boot setup", "first-boot wizard" in log and not signed_in)
            want("new files", names(after) == [b"root", b"guest"] and after == copy)
    want("no panic", "KERNEL PANIC" not in open(folder + "/serial.log", errors="replace").read())
    os.remove(disk)
    return bad


def main():
    kernel, out = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    chosen = sys.argv[3:] or list(CASES) + ["change", "unread", "unread-both", "owners-byte", "owners-both"]
    os.makedirs(out + "/base", exist_ok=True)
    base = out + "/base/disk.img"
    open(out + "/base/users", "wb").write(OLD)
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", base, "--size", "512M", "--add", out + "/base/users=" + USERS], check=True, stdout=subprocess.DEVNULL)
    # The first start of this build on it writes both files.
    Pc(out + "/base", kernel, base).off(out + "/base/end.png")
    failed = 0
    with concurrent.futures.ThreadPoolExecutor(max(1, min(4, (os.cpu_count() or 2) // 2))) as pool:
        jobs = [(n, pool.submit(case, n, kernel, out, base)) for n in chosen]
        for n, j in jobs:
            try:
                bad = j.result()
            except Exception as e:
                bad = [repr(e)]
            failed += bool(bad)
            print("%-12s %s" % (n, "ok" if not bad else "FAILED: " + ", ".join(bad)), flush=True)
    print("%d of %d as expected" % (len(chosen) - failed, len(chosen)))
    return failed != 0


if __name__ == "__main__":
    sys.exit(main())
