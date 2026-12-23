#!/usr/bin/env python3
"""qemu.py [--no-build] [RUN ...] -- exFAT writing in VEILOS

Boots VEILOS in QEMU with USB sticks made here, types in its terminal, runs
/tests/exfat1.exe (win32/tests/exfat) and then judges the sticks on this
machine: fsck.exfat, check.py, and every file compared, read both by check.py
and through another exFAT implementation (the kernel's, or exfat-fuse).

  admin        nothing can be written until VOLUME ... WRITE ON; an ESP and a
               FAT32 volume never can; every kind of change, on a stick with
               files in pieces and on one filled up; WRITE OFF; and a stick
               pulled out with writing on, which comes back read-only
  performance  the same changes in Performance Mode, and the PC loses its
               power two seconds later with writing still on
  user         an ordinary user can't turn writing on
  sleep        writing ends when the PC sleeps. While it does, the stick is
               changed as another PC would: turned on again after waking,
               VEILOS must go by what is on it now, not by what it remembers
  restart, shutdown
               the PC restarts, or its power button is pressed, straight after
               a change: the stick is closed properly first
  pulled       the stick is pulled out while a program writes to it: VEILOS
               carries on, won't write to it again until it is checked, and
               fsck.exfat can repair it with what was there before intact

Needs root (it mounts the sticks), QEMU, exfatprogs, exfat-fuse unless the
kernel has exfat, and the toolchains in README.md. Logs, screens and images go
to target/exfat_test/qemu/.
"""
import concurrent.futures
import hashlib
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import time
import uuid
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
OUT = os.path.join(REPO, "target", "exfat_test", "qemu")
KERNEL = os.path.join(REPO, "target", "x86_64-unknown-none", "debug", "veilos-bios.img")
sys.path.insert(0, HERE)
sys.dont_write_bytecode = True
import check  # noqa: E402

MIB = 1 << 20
FOLDER = "exfat1/Новая папка 文件夹 😀"


def run(*command, **more):
    r = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, **more)
    if r.returncode:
        sys.exit("%s:\n%s" % (" ".join(command), r.stdout))
    return r.stdout


def pattern(seed, off, n):
    """exfat1.c's pattern()."""
    return bytes((i * 31 + seed + (i >> 8) * 7) & 0xFF for i in range(off, off + n))


# -----| the sticks |-----

class Mounted:
    """An exFAT volume in `image`, mounted here by something that isn't VEILOS."""

    def __init__(self, image, offset, size, home):
        self.image, self.offset, self.size = image, offset, size
        self.dir = home + ".mnt"

    def __enter__(self):
        os.makedirs(self.dir, exist_ok=True)
        self.loop = run("losetup", "-f", "--show", "-o", str(self.offset), "--sizelimit", str(self.size), self.image).strip()
        with open("/proc/filesystems") as f:
            in_kernel = re.search(r"\bexfat$", f.read(), re.M)
        run(*(["mount", "-t", "exfat"] if in_kernel else ["mount.exfat-fuse"]), self.loop, self.dir)
        return self.dir

    def __exit__(self, *_):
        run("umount", self.dir)
        for _ in range(50):  # exfat-fuse lets go of the device a moment later
            if subprocess.run(["fuser", "-s", self.loop]).returncode:
                break
            time.sleep(0.1)
        run("losetup", "-d", self.loop)
        os.rmdir(self.dir)


def exfat(path, mib, cluster, fill=False):
    """A volume with files in pieces on it, as another system leaves them."""
    with open(path, "wb") as f:
        f.truncate(mib * MIB)
    run("mkfs.exfat", "-q", "-c", cluster, path)
    with Mounted(path, 0, mib * MIB, path) as d:
        os.mkdir(d + "/exfat1")
        files = [open("%s/exfat1/old%d.bin" % (d, i), "wb", buffering=0) for i in (1, 2, 3)]
        for off in range(0, 300000, 4096):
            for i, f in enumerate(files):
                f.write(pattern(i + 1, off, min(4096, 300000 - off)))
        for f in files:
            f.close()
        if fill:
            with open(d + "/exfat1/fill.txt", "w") as f:
                f.write("fill it")
    with open(path, "rb") as f:
        v = check.Volume(f, 0)
        v.check(False)
        clusters = v.files["/exfat1/old1.bin"][0]
        assert not v.faults, v.faults
        assert any(b != a + 1 for a, b in zip(clusters, clusters[1:])), "old1.bin should be in pieces"


def put_mbr(disk, volume):
    """`volume` as partition 1 of an MBR disk, as sticks come."""
    data = open(volume, "rb").read()
    entry = struct.pack("<B3sB3sII", 0, b"\xfe\xff\xff", 7, b"\xfe\xff\xff", 2048, len(data) // 512)
    with open(disk, "wb") as f:
        f.write(bytes(446) + entry + bytes(48) + b"\x55\xaa")
        f.seek(MIB)
        f.write(data)


def put_gpt(disk, parts):
    """A GPT disk of (type GUID, name, volume file)."""
    entries, at, blobs = b"", 2048, []
    for kind, name, volume in parts:
        data = open(volume, "rb").read()
        n = len(data) // 512
        entries += (uuid.UUID(kind).bytes_le + uuid.uuid4().bytes_le + struct.pack("<QQQ", at, at + n - 1, 0) + name.encode("utf-16le").ljust(72, b"\0"))
        blobs.append((at, data))
        at += (n + 2047) // 2048 * 2048
    total = at + 2048
    entries = entries.ljust(128 * 128, b"\0")
    guid = uuid.uuid4().bytes_le

    def header(here, other, table):
        h = struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, here, other, 34, total - 34, guid, table, 128, 128, zlib.crc32(entries))
        return (h[:16] + struct.pack("<I", zlib.crc32(h)) + h[20:]).ljust(512, b"\0")

    with open(disk, "wb") as f:
        f.write(bytes(446) + struct.pack("<B3sB3sII", 0, b"\0\2\0", 0xEE, b"\xff\xff\xff", 1, total - 1) + bytes(48) + b"\x55\xaa")
        f.write(header(1, total - 1, 2) + entries)
        for lba, data in blobs:
            f.seek(lba * 512)
            f.write(data)
        f.seek((total - 33) * 512)
        f.write(entries + header(total - 1, 1, total - 33))


# -----| the VM |-----

KEYS = {" ": "spc", "/": "slash", ".": "dot", "\n": "ret", "-": "minus"}


class Vm:
    def __init__(self, home, role, sticks):
        self.home = home
        accounts = os.path.join(home, "users2.vdb")
        with open(accounts, "w", newline="\n") as f:
            f.write("# VEILOS users v2 - do not edit by hand\n@setup=done\nuser=tester\trole=%s\tuid=1000\thome=/home/tester\tflags=eak\tsteps=\n" % role)
        disk = os.path.join(home, "disk.img")
        run(sys.executable, os.path.join(REPO, "tools", "mkdisk.py"), disk, "--size", "512M", "--add", accounts + "=/etc/users2.vdb")
        self.serial = os.path.join(home, "serial.log")
        open(self.serial, "w").close()
        self.mark = 0
        command = ["qemu-system-x86_64", "-machine", "q35", "-cpu", "qemu64", "-smp", "2", "-m", "1G", "-accel", "tcg,thread=multi",
                   "-vga", "std", "-display", "none", "-no-reboot", "-nic", "none",
                   "-drive", "id=boot,if=none,format=raw,snapshot=on,file=" + KERNEL, "-device", "ide-hd,drive=boot,bus=ide.0,bootindex=0",
                   "-drive", "id=disk,if=none,format=raw,file=disk.img", "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0",
                   "-device", "qemu-xhci,id=xhci", "-qmp", "unix:qmp,server=on,wait=off", "-serial", "file:serial.log"]
        for i, stick in enumerate(sticks):
            command += ["-drive", "id=stick%d,if=none,format=raw,file=%s" % (i, stick),
                        "-device", "usb-storage,id=usb%d,drive=stick%d,bus=xhci.0,port=%d" % (i, i, i + 1)]
        with open(os.path.join(home, "qemu.log"), "w") as log:
            self.process = subprocess.Popen(command, cwd=home, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        # A socket's path can't be longer than 107 bytes: go by a relative one.
        for _ in range(100):
            try:
                self.socket = socket.socket(socket.AF_UNIX)
                self.socket.connect(os.path.relpath(os.path.join(home, "qmp")))
                break
            except OSError:
                time.sleep(0.1)
        self.answers = self.socket.makefile("r")
        self.answers.readline()
        self.qmp("qmp_capabilities")

    def qmp(self, command, **arguments):
        self.socket.sendall(json.dumps({"execute": command, "arguments": arguments}).encode())
        while "event" in (answer := json.loads(self.answers.readline())):
            pass
        if "error" in answer:
            raise RuntimeError("%s: %s" % (command, answer["error"]["desc"]))
        return answer["return"]

    def qmp_status(self):
        return self.qmp("query-status")["status"]

    def key(self, *codes):
        self.qmp("send-key", keys=[{"type": "qcode", "data": c} for c in codes])
        time.sleep(0.12)

    def type(self, text):
        for c in text + "\n":
            self.key(KEYS.get(c, c))

    def log(self):
        with open(self.serial, encoding="utf-8", errors="replace") as f:
            return f.read()

    def wait(self, what, seconds, after=None):
        """Until the serial log matches `what` past the last match waited for."""
        end = time.monotonic() + seconds
        while True:
            text = self.log()
            if m := re.compile(what, re.M).search(text, self.mark if after is None else after):
                self.mark = m.end()
                return m
            if "KERNEL PANIC" in text or self.process.poll() is not None or time.monotonic() > end:
                self.screen("failed")
                raise RuntimeError("%s: no '%s' in the log. Its end:\n%s" % (self.home, what, "\n".join(text[self.mark:].splitlines()[-25:])))
            time.sleep(0.25)

    def screen(self, name):
        if self.process.poll() is None:
            self.qmp("screendump", filename=name + ".png", format="png")

    def desktop(self):
        self.wait(r"\S", 60)  # the kernel has started at all
        self.wait(r"gui_refresh_task started", 240)
        time.sleep(3)
        self.terminal()

    def terminal(self):
        """A new terminal, with the keyboard."""
        self.key("meta_l", "s")
        time.sleep(2)
        self.type("terminal")
        time.sleep(3)

    def volume(self, path, on, expect):
        self.type("volume %s write %s" % (path, "on" if on else "off"))
        return self.wait(r"^\[VOLUME\] (?!writing).*" + expect, 60)

    def program(self, expect):
        """Run exfat1.exe: what it said."""
        self.type("run /tests/exfat1.exe")
        start = self.mark
        m = self.wait(r"exfat1: done, (\d+) failures", 400)
        said = [line for line in re.findall(r"^\[CONSOLE \d+\] (exfat1: .*\S)", self.log()[start:m.end()], re.M)]
        assert m.group(1) == "0", "\n".join(said)
        for e in expect:
            assert any(re.search(e, line) for line in said), "not said: %s\n%s" % (e, "\n".join(said))
        # The program's window has the keyboard, or whatever was behind it.
        self.terminal()
        return said

    def kill(self):
        self.process.kill()
        self.process.wait()


def digest(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


# -----| what must be on them |-----

def worked():
    """What exfat1.c's work() leaves."""
    with open(os.path.join(REPO, "storage", "WALLPAPR.JPG"), "rb") as f:
        picture = f.read()
    part = "Длинное имя 長い名前 é"
    longest = "b" + (part * 20)[:253] + "z"
    turn1 = pattern(4, 0, 100000) + pattern(6, 100000, 30000) + pattern(4, 130000, 110000)
    turn2 = pattern(5, 0, 70001) + bytes(129999) + pattern(7, 200000, 1000)
    want = {
        FOLDER + "/big.bin": pattern(2, 0, 1300001),
        FOLDER + "/empty": b"",
        FOLDER + "/inner/moved.bin": pattern(12, 0, 90000),
        FOLDER + "/to/in it.bin": pattern(15, 0, 40000),
        "exfat1/turn1.bin": turn1,
        "exfat1/turn2.bin": turn2,
        "exfat1/old1.bin": pattern(1, 0, 360000),
        "exfat1/old2.bin": pattern(2, 0, 12345),
        "exfat1/" + longest: pattern(8, 0, 5000),
        "exfat1/after 😀.txt": pattern(10, 0, 700),
        "exfat1/École.txt": pattern(11, 0, 800),
        "exfat1/taken.txt": pattern(16, 0, 200),
        "exfat1/copied.jpg": picture,
    }
    for i in range(150):
        if i % 3:
            want["exfat1/many/файл с длинным именем номер %03d" % i] = pattern(20 + i, 0, i * 37)
    for i in range(30):
        want["exfat1/many/m%03d" % i] = pattern(200 + i, 0, 100)
    return want, {"exfat1", FOLDER, FOLDER + "/inner", FOLDER + "/to", "exfat1/many"}


def filled(length):
    """What exfat1.c's fill() leaves."""
    return {
        "exfat1/old1.bin": pattern(1, 0, 300000),
        "exfat1/old3.bin": pattern(3, 0, 300000),
        "exfat1/fill.txt": b"fill it",
        "exfat1/full.bin": pattern(9, 0, length),
        "exfat1/after.bin": pattern(4, 0, 100000),
    }, {"exfat1"}


def judge(image, offset, size, want, folders):
    """Is the volume sound, and does it hold exactly that? In three ways."""
    volume = image + ".volume"
    with open(image, "rb") as f, open(volume, "wb") as out:
        f.seek(offset)
        out.write(f.read(size))
    said = run("fsck.exfat", "-n", volume)
    assert ": clean." in said, said
    with open(image, "rb") as f:
        v = check.Volume(f, offset)
        v.check(False)
        assert not v.faults, "\n".join(v.faults)
        got = {p[1:]: v.data(p) for p, x in v.files.items() if x is not None}
        got_folders = {p[1:-1] for p, x in v.files.items() if x is None}
        pieces = [p for p, x in v.files.items() if x and any(b != a + 1 for a, b in zip(x[0], x[0][1:]))]
    differ(got, got_folders, want, folders, "check.py")
    with Mounted(volume, 0, size, volume) as d:
        got, got_folders = {}, set()
        for where, dirs, names in os.walk(d):
            rel = os.path.relpath(where, d)
            got_folders |= {os.path.normpath(os.path.join(rel, n)) for n in dirs}
            for n in names:
                with open(os.path.join(where, n), "rb") as f:
                    got[os.path.normpath(os.path.join(rel, n))] = f.read()
    differ(got, got_folders, want, folders, "mounted")
    os.remove(volume)
    return "%d files and %d folders as they should be, %d of them in pieces; %s" % (len(want), len(folders), len(pieces), said.strip().splitlines()[-1].split(": ", 1)[1])


def differ(got, got_folders, want, folders, how):
    assert got.keys() == want.keys(), "%s: files: extra %s, missing %s" % (how, sorted(got.keys() - want.keys()), sorted(want.keys() - got.keys()))
    assert got_folders == folders, "%s: folders: %s" % (how, sorted(got_folders ^ folders))
    for p in want:
        assert got[p] == want[p], "%s: the contents of %s differ" % (how, p)


# -----| the runs |-----

def mounts(vm, n):
    """Where the first partition of each stick is mounted."""
    return [vm.wait(r"mounted \S+ on disk usb%d partition 0 .* at (/mnt/\S+)," % i, 5, after=0).group(1) for i in range(n)]


def admin(home, sticks):
    work, full, esp = sticks
    before = {s: digest(s) for s in sticks}
    vm = Vm(home, "Admin", sticks)
    try:
        vm.desktop()
        w, f, e = mounts(vm, 3)
        fat = e[:-1] + "1"
        report = []
        said = vm.program([r"read-only, all refused"])
        assert sum("all refused" in line for line in said) == 3, said
        # What VEILOS writes with nobody asking hasn't gone there either.
        assert {s: digest(s) for s in sticks} == before, "a stick was written to before anyone turned it on"
        report.append("off: every change refused on 3 sticks, images unchanged")

        vm.volume(e, True, r"stays read-only: it is an EFI System Partition")
        vm.volume(fat, True, r"stays read-only: VEILOS only writes to other disks if they are exFAT")
        vm.volume("/", True, r"/ can be written to already")
        report.append("an ESP (even with exFAT in it) and a FAT32 volume refused")

        vm.volume(w, True, r"can be written to now")
        vm.volume(f, True, r"can be written to now")
        vm.type("volume")
        time.sleep(1)
        vm.screen("on")
        said = vm.program([r"exfat1: written", r"exfat1: full at \d+", r"all refused"])
        length = int(next(re.search(r"full at (\d+)", s).group(1) for s in said if "full at" in s))
        vm.volume(f, False, r"safe to unplug")
        vm.type("mkdir %s/exfat1/late" % f)
        vm.type("mkdir %s/exfat1/typed" % w)
        time.sleep(4)  # idle for longer than exfat.rs waits
        # Pulled out, with writing on.
        vm.qmp("device_del", id="usb0")
        vm.wait(r"^\[VOLUME\] writing turned off: %s \(it was unplugged\)" % w, 30)
        time.sleep(1)
        vm.qmp("blockdev-add", driver="raw", **{"node-name": "again", "file": {"driver": "file", "filename": work}})
        vm.qmp("device_add", driver="usb-storage", id="again", drive="again", bus="xhci.0", port="1")
        again = vm.wait(r"mounted exFAT on disk usb3 partition 0 .* at (/mnt/\S+), read-only", 60).group(1)
        time.sleep(1)
        vm.type("mkdir %s/exfat1/again" % again)
        time.sleep(2)
        vm.type("volume")
        time.sleep(1)
        vm.screen("again")
    finally:
        vm.kill()
    assert digest(esp) == before[esp], "the ESP's disk changed"
    want, folders = worked()
    report.append("work: " + judge(work, MIB, os.path.getsize(work) - MIB, want, folders | {"exfat1/typed"}))
    report.append("full: " + judge(full, 0, os.path.getsize(full), *filled(length)))
    report.append("pulled out with writing on: clean; back in: read-only")
    return report


def performance(home, sticks):
    vm = Vm(home, "Admin", sticks)
    try:
        vm.desktop()
        (w,) = mounts(vm, 1)
        vm.type("mode performance")
        time.sleep(2)
        vm.screen("mode")
        vm.volume(w, True, r"can be written to now")
        vm.program([r"exfat1: written"])
        time.sleep(2)
    finally:
        vm.kill()
    return ["power lost with writing on: " + judge(sticks[0], MIB, os.path.getsize(sticks[0]) - MIB, *worked())]


def user(home, sticks):
    before = digest(sticks[0])
    vm = Vm(home, "Standard", sticks)
    try:
        vm.desktop()
        (w,) = mounts(vm, 1)
        vm.volume(w, True, r"permission denied")
        vm.program([r"all refused"])
    finally:
        vm.kill()
    assert digest(sticks[0]) == before, "the stick changed"
    return ["refused, image unchanged"]


def sleep(home, sticks):
    vm = Vm(home, "Admin", sticks)
    size = os.path.getsize(sticks[0]) - MIB
    try:
        vm.desktop()
        (w,) = mounts(vm, 1)
        vm.volume(w, True, r"can be written to now")
        vm.type("mkdir %s/exfat1/before" % w)
        time.sleep(1)
        vm.type("sleep")
        vm.wait(r"^\[VOLUME\] writing turned off: %s \(sleep, restart or power-off\)$" % w, 30)
        end = time.monotonic() + 60
        while vm.qmp_status() != "suspended":
            assert time.monotonic() < end, "it didn't sleep"
            time.sleep(0.5)
        # Elsewhere: old3.bin goes, and new files take its place.
        with Mounted(sticks[0], MIB, size, sticks[0]) as d:
            os.remove(d + "/exfat1/old3.bin")
            for i in range(20):
                with open("%s/exfat1/elsewhere%d" % (d, i), "wb") as f:
                    f.write(pattern(50 + i, 0, 9000))
        vm.qmp("system_wakeup")
        vm.wait(r"^\[USB\] disk at port \S+ is back", 90)
        time.sleep(4)
        vm.terminal()
        vm.type("mkdir %s/exfat1/no" % w)  # off now
        vm.volume(w, True, r"can be written to now")
        for i in range(12):
            vm.type("mkdir %s/exfat1/after%d" % (w, i))
        vm.volume(w, False, r"safe to unplug")
        vm.screen("woken")
    finally:
        vm.kill()
    want = {"exfat1/old1.bin": pattern(1, 0, 300000), "exfat1/old2.bin": pattern(2, 0, 300000)}
    want.update({"exfat1/elsewhere%d" % i: pattern(50 + i, 0, 9000) for i in range(20)})
    folders = {"exfat1", "exfat1/before"} | {"exfat1/after%d" % i for i in range(12)}
    return ["off while asleep; changed elsewhere, on again: " + judge(sticks[0], MIB, size, want, folders)]


def off(home, sticks, how):
    vm = Vm(home, "Admin", sticks)
    size = os.path.getsize(sticks[0]) - MIB
    try:
        vm.desktop()
        (w,) = mounts(vm, 1)
        vm.volume(w, True, r"can be written to now")
        vm.type("mkdir %s/exfat1/last" % w)
        with open(sticks[0], "rb") as f:
            f.seek(MIB + 106)
            in_use = f.read(1)[0] & 2
        if how == "restart":
            vm.type("reboot")
        else:
            vm.qmp("system_powerdown")
        vm.wait(r"^\[VOLUME\] writing turned off: %s \(sleep, restart or power-off\)$" % w, 60)
        vm.process.wait(60)  # -no-reboot: QEMU ends at a restart too
    except subprocess.TimeoutExpired:
        raise RuntimeError("it closed the stick, but didn't go off")
    finally:
        vm.kill()
    want = {"exfat1/old%d.bin" % i: pattern(i, 0, 300000) for i in (1, 2, 3)}
    return ["VolumeDirty was %s just before; after: " % ("on" if in_use else "off") + judge(sticks[0], MIB, size, want, {"exfat1", "exfat1/last"})]


def pulled(home, sticks):
    vm = Vm(home, "Admin", sticks)
    size = os.path.getsize(sticks[0]) - MIB
    try:
        vm.desktop()
        (w,) = mounts(vm, 1)
        vm.volume(w, True, r"can be written to now")
        vm.type("run /tests/exfat1.exe")
        vm.wait(r"exfat1: on ", 60)
        time.sleep(1)
        vm.qmp("device_del", id="usb0")
        vm.wait(r"^\[VOLUME\] writing turned off: %s .*NOT CLEAN" % w, 60)
        vm.wait(r"exfat1: done, [1-9]\d* failures", 200)
        # Leaving Performance Mode flushes every disk: the one that is gone
        # must not make that fail from now on.
        vm.terminal()
        at = len(vm.log())
        vm.type("mode performance")
        time.sleep(1)
        vm.type("mode security")
        time.sleep(3)
        assert "switched to Security Mode" in vm.log()[at:], "the mode didn't change"
        assert "flush failed" not in vm.log()[at:], "flushes fail after the stick is gone"
        vm.qmp("blockdev-add", driver="raw", **{"node-name": "again", "file": {"driver": "file", "filename": sticks[0]}})
        vm.qmp("device_add", driver="usb-storage", id="again", drive="again", bus="xhci.0", port="1")
        again = vm.wait(r"mounted exFAT on disk usb1 partition 0 .* at (/mnt/\S+), read-only", 60).group(1)
        time.sleep(1)
        vm.volume(again, True, r"stays read-only: it wasn't removed safely")
    finally:
        vm.kill()
    volume = sticks[0] + ".volume"
    with open(sticks[0], "rb") as f, open(volume, "wb") as out:
        f.seek(MIB)
        out.write(f.read(size))
    subprocess.run(["fsck.exfat", "-y", volume], stdout=subprocess.DEVNULL)
    assert ": clean." in run("fsck.exfat", "-n", volume)
    with open(volume, "rb") as f:
        v = check.Volume(f, 0)
        v.check(False)
        # The program only adds to the one and cuts the other short.
        assert v.data("/exfat1/old1.bin")[:300000] == pattern(1, 0, 300000), "old1.bin is damaged"
        assert v.data("/exfat1/old2.bin")[:12345] == pattern(2, 0, 12345), "old2.bin is damaged"
        # fsck.exfat 1.2 leaves lost clusters marked used; nothing else.
        assert all("nothing uses them" in x for x in v.faults), "\n".join(v.faults)
    return ["not written to again until checked; repaired, files from before intact (%d files)" % sum(x is not None for x in v.files.values())]


def main():
    names = [a for a in sys.argv[1:] if not a.startswith("-")]
    tests = {"admin": admin, "performance": performance, "user": user, "sleep": sleep, "pulled": pulled,
             "restart": lambda h, s: off(h, s, "restart"), "shutdown": lambda h, s: off(h, s, "shutdown")}
    if os.geteuid() or any(n not in tests for n in names):
        sys.exit(__doc__)
    if "--no-build" not in sys.argv:
        run("sh", os.path.join(REPO, "tools", "build.sh"), "--bios")
    shutil.rmtree(OUT, ignore_errors=True)
    os.makedirs(OUT)
    os.chdir(OUT)
    exfat("work", 48, "4K")
    exfat("full", 6, "4K", fill=True)
    run(sys.executable, os.path.join(REPO, "tools", "mkdisk.py"), "fat", "--size", "40M", "--no-marker", "--from", HERE)

    def one(name):
        home = os.path.join(OUT, name)
        os.makedirs(home)
        at = lambda n: os.path.join(home, n)
        put_mbr(at("work.img"), "work")
        sticks = [at("work.img")]
        if name == "admin":
            shutil.copy("full", at("full.img"))
            # What an ESP must never be, but could: exFAT.
            put_gpt(at("esp.img"), [("C12A7328-F81F-11D2-BA4B-00A0C93EC93B", "EFI system partition", "work"),
                                    ("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "Basic data", "fat")])
            sticks += [at("full.img"), at("esp.img")]
        start = time.monotonic()
        try:
            return True, name, tests[name](home, sticks), time.monotonic() - start
        except (AssertionError, RuntimeError) as e:
            return False, name, [str(e)], time.monotonic() - start

    ok = True
    with concurrent.futures.ThreadPoolExecutor(max(1, min(3, (os.cpu_count() or 2) - 1))) as pool:
        for passed, name, report, took in pool.map(one, names or list(tests)):
            ok &= passed
            print("%s %s (%d s)\n  %s" % ("PASS" if passed else "FAIL", name, took, "\n  ".join(report)), flush=True)
    sys.exit(not ok)


if __name__ == "__main__":
    main()
