#!/usr/bin/env python3
"""soak.py [WORKLOAD ...] [--cycles N] [--jobs N] -- does VEILOS leak or slow down?

    sh tools/build.sh --bios && python3 tools/soak/soak.py

Boots VEILOS in QEMU once per workload, repeats the workload's work N times by
typing in the terminal and pressing keys as a person would, and after each
repetition reads what the kernel holds from the serial port (the COUNTERS
command, src/sys/counters.rs): heap, free frames, threads, processes, handles,
windows, sockets, open files... Then, past the warm-up, it fits a line to each
number and to the time a repetition takes, and prints what grows.

Real days show the same growth, only slower: a leak of 4 KiB for each program
started is 4 MiB after a thousand, here within minutes.

  --list       the workloads
  --jobs N     how many VMs at once (default 2; each has two CPUs)
  --out DIR    logs, the samples (NAME.csv) and a screenshot of each
               (default target/soak)
  --from FILE  fit an earlier NAME.csv again
  --trace      say who allocated what grows: needs a kernel built with
               sh tools/build.sh --bios --features heap-trace

Exit status: 0 nothing grows, 1 something does or a repetition didn't end,
2 a machine crashed, hung or didn't start. Needs QEMU (no KVM).
"""
import argparse
import concurrent.futures
import csv
import json
import math
import os
import re
import shutil
import socket
import statistics
import struct
import subprocess
import sys
import threading
import time
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
IMAGE = os.path.join(REPO, "target/x86_64-unknown-none/debug/veilos-bios.img")
# One Admin, signed in without a password.
ACCOUNTS = ("# VEILOS users v2 - do not edit by hand\n@setup=done\n"
            "user=rig\trole=Admin\tuid=1000\thome=/home/rig\tflags=eak\tsteps=\n")
KEYS = {" ": "spc", ".": "dot", "/": "slash", "-": "minus", "\\": "backslash", ":": "shift-semicolon", "_": "shift-minus", ",": "comma"}
SAMPLE_MS = 120
# What must be back where it was before a repetition counts as ended.
SETTLED = ("procs", "windows", "uwin", "threads")


class Trouble(Exception):
    """The machine crashed, hung or never started."""


# -----| the machine |-----

class Vm:
    def __init__(self, args, name, extra_files, more=()):
        """`more`: further arguments for QEMU (tools/thermal_test)."""
        self.name, self.dir = name, os.path.join(args.out, name)
        shutil.rmtree(self.dir, ignore_errors=True)
        os.makedirs(self.dir)
        disk = self.path("disk.img")
        with open(self.path("users2.vdb"), "w", newline="\n") as f:
            f.write(ACCOUNTS)
        adds = [self.path("users2.vdb") + "=/etc/users2.vdb"]
        # Nobody is there to say whether its programs may go online.
        with open(self.path("online.txt"), "w", newline="\n") as f:
            f.write("unasked 1000\n")
        adds.append(self.path("online.txt") + "=/etc/online.txt")
        # What `warm` reads to fill the block cache.
        os.mkdir(self.path("warm"))
        for n in range(48):
            with open(self.path("warm/%d.txt" % n), "w") as f:
                f.write(("line %d\n" % n) * 3500)
        adds.append(self.path("warm") + "=/home/rig/warm")
        for guest, data in extra_files.items():
            host = self.path(os.path.basename(guest))
            with open(host, "wb") as f:
                f.write(data)
            adds.append(host + "=" + guest)
        subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "1G"] + [a for s in adds for a in ("--add", s)],
                       check=True, stdout=subprocess.DEVNULL)
        self.more = more
        self.boot(args)

    def boot(self, args):
        """Start the machine (again, once it has ended)."""
        self.serial, self.at, self.rest = self.path("serial.log"), 0, ""
        # AF_UNIX paths are short; a relative one always fits.
        self.qemu = subprocess.Popen(
            ["qemu-system-x86_64", "-cpu", "qemu64,+arat", "-smp", "2", "-m", "1G", "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none",
             "-drive", "format=raw,snapshot=on,file=" + os.path.abspath(args.boot),
             "-device", "usb-ehci,id=usb", "-device", "usb-tablet,bus=usb.0",
             "-drive", "id=disk,if=none,format=raw,file=disk.img", "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0",
             "-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0",
             "-audiodev", "none,id=snd0", "-device", "intel-hda", "-device", "hda-output,audiodev=snd0",
             "-qmp", "unix:qmp,server=on,wait=off", "-serial", "file:serial.log", *self.more],
            cwd=self.dir, stdin=subprocess.DEVNULL, stdout=open(self.path("qemu.out"), "w"), stderr=subprocess.STDOUT)
        self.samples, self.heap, self.sock = [], {}, None
        self.said = []  # what programs printed, since run_program

    def path(self, name):
        return os.path.join(self.dir, name)

    def close(self):
        self.qemu.kill()
        self.qemu.wait()
        os.unlink(self.path("disk.img"))

    # The serial port.

    def poll(self):
        """Read what's new; the counters into `samples`."""
        try:
            with open(self.serial, "rb") as f:
                f.seek(self.at)
                new = f.read()
        except FileNotFoundError:
            new = b""
        self.at += len(new)
        lines = (self.rest + new.decode("utf-8", "replace")).split("\n")
        self.rest = lines.pop()
        self.said += [l for l in lines if "[CONSOLE " in l]
        for l in lines:
            if "KERNEL PANIC" in l or "[WATCHDOG]" in l:
                raise Trouble(l.strip()[:200])
            at = l.find("[COUNT] ")
            if at >= 0:
                s = dict(re.findall(r"(\w+)=(\d+)", l[at:]))
                if "cached" in s:  # the last one: a whole line
                    self.samples.append({k: int(v) for k, v in s.items()} | {"wall": time.monotonic()})
            at = l.find("[HEAP] ")
            if at >= 0 and self.samples:
                self.samples[-1].update({"b" + k: int(v) for k, v in re.findall(r"(\d+):(\d+)", l[at:])})
        if self.qemu.poll() is not None:
            raise Trouble("QEMU ended: " + open(self.path("qemu.out")).read()[-300:])
        return lines

    def wait_text(self, text, limit):
        end = time.monotonic() + limit
        while time.monotonic() < end:
            if any(text in l for l in self.poll()):
                return
            time.sleep(0.1)
        raise Trouble("%r not seen on the serial port in %d s" % (text, limit))

    def next_sample(self, limit=60):
        """The next counters: the desktop's loop still runs."""
        n, end = len(self.samples), time.monotonic() + limit
        while len(self.samples) <= n:
            self.poll()
            if time.monotonic() > end:
                raise Trouble("hang: no counters for %d s" % limit)
            time.sleep(0.03)
        return self.samples[-1]

    def until(self, test, limit):
        """The first sample passing `test`, or None after `limit` s."""
        end = time.monotonic() + limit
        while True:
            s = self.next_sample()
            if test(s):
                return s
            if time.monotonic() > end:
                return None

    # The keyboard and the rest of QMP.

    def tell(self, execute, **arguments):
        if self.sock is None:
            self.sock = socket.socket(socket.AF_UNIX)
            here = os.open(self.dir, os.O_RDONLY)
            try:
                self.sock.connect("/proc/self/fd/%d/qmp" % here)
            finally:
                os.close(here)
            self.replies = self.sock.makefile()
            self.replies.readline()
            self.tell("qmp_capabilities")
        self.sock.sendall(json.dumps({"execute": execute, "arguments": arguments}).encode())
        while "event" in (a := json.loads(self.replies.readline())):
            pass
        if "error" in a:
            raise Trouble("QMP: %s" % a)
        return a["return"]

    def key(self, keys, gap=0.03):
        codes = [{"type": "qcode", "data": k} for k in keys.split("-")]
        for down in (True, False):
            self.tell("input-send-event", events=[{"type": "key", "data": {"down": down, "key": c}} for c in (codes if down else codes[::-1])])
            time.sleep(gap / 2)

    def line(self, text):
        for c in text:
            self.key("shift-" + c.lower() if c.isupper() else KEYS.get(c, c))
        self.key("ret")

    def shot(self, name):
        self.tell("screendump", filename=self.path(name), format="png")

    # The desktop.

    def start(self):
        self.wait_text("gui_refresh_task started", 240)
        # The desktop's first frames, the shell's scripts and the fonts.
        time.sleep(12)
        self.terminal()

    def warm(self):
        """Fill the disk's block cache, which would go on filling (to its
        limit) during the first hundreds of repetitions."""
        self.line("zip /home/rig/warm.zip /home/rig/warm")
        full = 0
        for _ in range(240):
            n = self.next_sample()["cached"]
            full = full + 1 if n >= 1500 else 0
            if full >= 6:
                return
        print("  %s: the block cache didn't fill (%d sectors)" % (self.name, n), flush=True)

    def terminal(self):
        """Open a terminal and have it print the counters."""
        for _ in range(3):
            self.key("meta_l-s")
            time.sleep(1.5)
            self.line("terminal")
            time.sleep(2.5)
            self.line("counters every %d" % SAMPLE_MS)
            try:
                return self.next_sample(8)
            except Trouble as e:
                if "hang" not in str(e):
                    raise
        self.shot("start.png")
        raise Trouble("no terminal: see start.png")


# -----| the workloads |-----
#
# Each: files it needs on the disk, `once` before the first repetition, and
# `cycle(vm, i, base)`, which does the work and returns when it has ended
# (soak() then waits for the counters to settle). `base` is the first settled
# sample.

WORKLOADS = {}


def workload(cycles, files=None, once=None, settled=SETTLED, clear=True):
    def add(f):
        WORKLOADS[f.__name__] = dict(cycle=f, cycles=cycles, files=files or (lambda: {}), once=once, settled=settled, clear=clear, about=f.__doc__.strip())
        return f
    return add


def missing(what):
    raise RuntimeError("the repetition didn't end: " + what)


def run_program(vm, command, limit=60, says="", meanwhile=None):
    """RUN a program and wait for it to end. It must have printed `says`, and
    no FAIL: a program that only says how to use it tests nothing."""
    pids = vm.next_sample()["pids"]
    procs = vm.samples[-1]["procs"]
    vm.said = []
    vm.line("run " + command)
    if meanwhile:
        meanwhile()
    if not vm.until(lambda s: s["pids"] > pids and s["procs"] <= procs, limit):
        missing(command)
    failed = [l for l in vm.said if "FAIL" in l]
    # w4sync reads the same clock twice, GetTickCount64 before GetTickCount,
    # and fails if the millisecond ends between the two: about 1 run in 100.
    if len(failed) == 2 and "FAIL GetTickCount64 agrees" in failed[0] and "FAILURES 1" in failed[1]:
        failed = []
    if failed or not any(says in l for l in vm.said):
        missing("%s said %s" % (command, vm.said[-3:]))


def window(vm, command, limit=30):
    """A command that opens a window, and Alt+F4 once it is there."""
    n = vm.next_sample()["windows"]
    vm.line(command) if not command.startswith("ctrl-") else vm.key(command)
    if not vm.until(lambda s: s["windows"] > n, limit):
        missing("no window from " + command)
    time.sleep(0.4)
    vm.key("alt-f4")
    if not vm.until(lambda s: s["windows"] <= n, limit):
        missing("the window of %r stayed" % command)


@workload(300)
def idle(vm, i, base):
    """nothing at all: what the desktop itself does over time"""
    time.sleep(0.5)


@workload(300)
def console(vm, i, base):
    """a console Windows program, started and ended"""
    run_program(vm, "/tests/w2hello.exe")


@workload(300)
def children(vm, i, base):
    """a program that starts others, with pipes and waits"""
    run_program(vm, "/tests/w6proc.exe")


@workload(300)
def threads(vm, i, base):
    """a program that makes threads, events and locks"""
    run_program(vm, "/tests/w6thread.exe" if i % 2 else "/tests/w4sync.exe")


@workload(300)
def program_window(vm, i, base):
    """a Windows program with a window (w8win), opened and closed"""
    window(vm, "run /tests/w8win.exe wait")


@workload(300)
def terminals(vm, i, base):
    """built-in windows: a terminal, the File Manager, the launcher, the Task Manager"""
    window(vm, ("open terminal", "open explorer", "open launcher", "ctrl-shift-esc")[i % 4])


@workload(300)
def files(vm, i, base):
    """files and folders made, copied, listed and deleted"""
    for c in ("mkdir /home/rig/s", "cp /tests/unicode.txt /home/rig/s/a.txt", "cp /tests/w5cpp.exe /home/rig/s/b.exe",
              "ls /home/rig/s", "rm /home/rig/s/a.txt", "rm /home/rig/s/b.exe", "rm /home/rig/s"):
        vm.line(c)


@workload(200)
def filecalls(vm, i, base):
    """a Windows program using files every way (w16file)"""
    run_program(vm, "/tests/w16file.exe")


@workload(200)
def sound(vm, i, base):
    """a program playing sound (snd1)"""
    run_program(vm, "/tests/snd1.exe quiet")


@workload(100)
def directsound(vm, i, base):
    """a program playing sound through DirectSound (dsound1)"""
    run_program(vm, "/tests/dsound1.exe", 120, "dsound1: all passed")


@workload(300)
def clipboard(vm, i, base):
    """the clipboard: text, a picture and a format of its own copied by one
    program, pasted by two others, one through OLE (clipole)"""
    how = ("copy", "paste", "olepaste")[i % 3]
    run_program(vm, "/tests/clipole.exe " + how, says=how + ": ")


@workload(200)
def network(vm, i, base):
    """sockets to a server on this machine, and to itself (w19net)"""
    run_program(vm, "/tests/w19net.exe 10.0.2.2")


@workload(300)
def interrupted(vm, i, base):
    """a console program waiting for a line, ended with Ctrl+C"""
    n = vm.next_sample()["procs"]
    vm.line("run /tests/w3echo.exe")
    if not vm.until(lambda s: s["procs"] > n, 30):
        missing("w3echo.exe didn't start")
    time.sleep(0.6)
    vm.key("ctrl-c")
    if not vm.until(lambda s: s["procs"] <= n, 30):
        missing("w3echo.exe didn't end")


@workload(200)
def ended(vm, i, base):
    """a program with a window (w8win) ended from the terminal (KILL) while it waits for input"""
    s = vm.next_sample()
    vm.line("run /tests/w8win.exe wait")
    if not vm.until(lambda t: t["uwin"] > s["uwin"], 30):
        missing("w8win.exe opened no window")
    time.sleep(0.5)
    vm.key("alt-tab")  # back to the terminal
    time.sleep(0.4)
    vm.line("kill %d" % (s["pids"] + 1))
    if not vm.until(lambda t: t["procs"] <= s["procs"], 20):
        missing("w8win.exe wasn't ended")


@workload(200)
def session(vm, i, base):
    """signed out and in again"""
    vm.line("logout")
    if not vm.until(lambda s: s["windows"] == 0, 30):
        missing("still signed in")
    time.sleep(1.5)
    vm.key("ret")  # the account's tile
    time.sleep(1)
    vm.key("ret")  # it has no password
    time.sleep(3)
    vm.key("meta_l-s")
    time.sleep(1)
    vm.line("terminal")
    if not vm.until(lambda s: s["windows"] >= 1, 20):
        missing("no terminal after signing in")
    time.sleep(1)


# Each wake leaves a thread that logs for a minute (sys/sleep.rs), so `threads`
# rises to a level first.
@workload(200, settled=("procs", "windows"))
def sleep(vm, i, base):
    """asleep (S3) and awake"""
    vm.line("sleep")
    end = time.monotonic() + 30
    while vm.tell("query-status")["status"] != "suspended":
        if time.monotonic() > end:
            missing("it didn't sleep")
        time.sleep(0.05)
    time.sleep(0.2)
    vm.poll()  # what it said before it slept
    vm.tell("system_wakeup")
    said, end = [], time.monotonic() + 60
    while not any("[SLEEP] CPUs back" in l for l in said):
        said += vm.poll()
        if time.monotonic() > end:
            raise Trouble("hang: it didn't wake")
        time.sleep(0.05)
    lost = [l.split("resume ")[1] for l in said if "[HAL] resume" in l and not l.endswith(": back")]
    if lost:
        missing("after waking: " + "; ".join(lost))
    vm.next_sample()


def play_long(vm):
    vm.line("open /home/rig/long.wav")
    time.sleep(4)


# The player has the keyboard: no typing between, only Shift now and then, or
# the desktop locks after 5 minutes. (Each digit of the time is drawn, and its
# picture kept, when it first comes up at a new place: font.rs, GLYPH_CACHE_BYTES.)
@workload(300, files=lambda: {"/home/rig/long.wav": wav(900)}, once=play_long, clear=False)
def playback(vm, i, base):
    """the music player playing one long file, a second at a time"""
    if i % 60 == 0:
        vm.key("shift")
    time.sleep(1)
    if not vm.next_sample()["windows"]:
        missing("the player's window is gone")


def without_dll():
    """w2hello.exe asking for a DLL there isn't."""
    with open(REPO + "/storage/tests/w2hello.exe", "rb") as f:
        exe = f.read()
    changed = re.sub(rb"(?i)kernel32\.dll", b"kernel99.dll", exe)
    assert changed != exe
    return changed


@workload(300, files=lambda: {"/home/rig/nodll.exe": without_dll()})
def refused(vm, i, base):
    """a program whose DLL is missing, stopped at the first call to it"""
    n = vm.next_sample()["pids"]
    vm.line("run /home/rig/nodll.exe")
    if not vm.until(lambda s: s["pids"] > n, 20):
        missing("nodll.exe was never tried")


def wav(secs=30, rate=22050):
    n = secs * rate
    body = b"".join(struct.pack("<h", int(8000 * math.sin(i * 0.12))) for i in range(rate)) * secs
    return b"RIFF" + struct.pack("<I", 36 + 2 * n) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 1, rate, 2 * rate, 2, 16) + b"data" + struct.pack("<I", 2 * n) + body


@workload(300, clear=False)
def output(vm, i, base):
    """thousands of lines written in one terminal, never cleared"""
    vm.line("ls /system")
    vm.line("ls /tests")


@workload(200)
def native(vm, i, base):
    """native VEILOS apps: a console one, one with threads and cells"""
    run_program(vm, ("/tests/hello_native_c.exe", "/tests/hello_native_rs.exe", "/tests/cell_test.exe", "/tests/ring_test.exe")[i % 4])


def performance(vm):
    vm.line("mode performance")
    vm.line("open terminal")
    time.sleep(2)


# ring_test asks for a switch to Security Mode and back.
# Each copy is 4096 sectors: after about 14 the cache is full (1 GB of memory).
@workload(200, files=lambda: {"/home/rig/big.bin": os.urandom(2 << 20)}, once=lambda vm: vm.line("mode performance"))
def cache(vm, i, base):
    """2 MB files copied in Performance Mode, which keeps much more of the disk
    in memory"""
    vm.line("cp /home/rig/big.bin /home/rig/copy%d.bin" % (i % 40))
    time.sleep(1)
    vm.next_sample()


@workload(200, once=performance)
def rings(vm, i, base):
    """a native app's rings, in Performance Mode, switched out of it and back"""
    def switch():
        # The program has this terminal: the switches are typed in the other.
        vm.key("alt-tab")
        time.sleep(0.5)
        vm.line("clear")
        # Leaving Security Mode needs a proof of who it is every 10 minutes;
        # this account has no password.
        if i % 20 == 19:
            vm.line("elevate")
            time.sleep(0.5)
            vm.key("ret")
            time.sleep(0.5)
        for asked, to in (("now switch me", "security"), ("a new ring is refused", "performance")):
            if not vm.until(lambda s: any(asked in l for l in vm.said), 60):
                missing("ring_test.exe didn't say %r" % asked)
            pid = re.search(r"\[CONSOLE (\d+)\]", vm.said[-1])[1]
            vm.line("mode app %s %s" % (pid, to))
        vm.key("alt-tab")
        time.sleep(0.5)
    run_program(vm, "/tests/ring_test.exe", 60, "failures: 0", switch)


@workload(200)
def graphics(vm, i, base):
    """OpenGL and Direct3D programs on the CPU renderer"""
    run_program(vm, ("/tests/gl1.exe", "/tests/d3d1.exe", "/tests/dx1.exe", "/tests/w9gfx.exe", "/tests/d10_dx1.exe", "/tests/fx1.exe")[i % 6], 120)


@workload(207)
def groundwork(vm, i, base):
    """what browsers need: pipes and completion ports, jobs, file locks and
    watching, messages between programs, socket events, memory, file and image
    views, and the memory of programs that have ended"""
    run_program(vm, "/tests/%s.exe" % ("ipc1", "job1", "file1", "msg1", "wsev1", "mem1", "view1", "view2", "gone1")[i % 9], 120)


@workload(200)
def sandbox(vm, i, base):
    """what Chrome's sandbox needs: tokens, AppContainers, file access lists,
    jobs, threads stopped and changed"""
    run_program(vm, "/tests/%s.exe" % ("token1", "box1", "acl1", "job1", "thread1")[i % 5], 120)


@workload(200)
def controls(vm, i, base):
    """DirectInput and XInput (din1, xin1), and certificates (trust1)"""
    run_program(vm, ("/tests/din1.exe", "/tests/xin1.exe", "/tests/trust1.exe")[i % 3])


@workload(300)
def faults(vm, i, base):
    """a program that raises exceptions and handles them (w5seh)"""
    run_program(vm, "/tests/w5seh.exe")


def pdf():
    objects = [b"<</Type/Catalog/Pages 2 0 R>>", b"<</Type/Pages/Kids[3 0 R]/Count 1>>",
               b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 300]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>>>",
               b"<</Length 44>>stream\nBT /F 24 Tf 40 200 Td (Soak test page) Tj ET \nendstream", b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>"]
    out, at = b"%PDF-1.4\n", []
    for n, o in enumerate(objects, 1):
        at.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (n, o)
    x = len(out)
    return out + b"xref\n0 6\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % a for a in at) + b"trailer<</Size 6/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n" % x


def zipped():
    import io
    b = io.BytesIO()
    with zipfile.ZipFile(b, "w", zipfile.ZIP_DEFLATED) as z:
        for n in range(20):
            z.writestr("folder/file%d.txt" % n, "line %d\n" % n * 500)
    return b.getvalue()


@workload(300, files=lambda: {"/home/rig/t.wav": wav(), "/home/rig/t.pdf": pdf(), "/home/rig/t.zip": zipped()})
def viewers(vm, i, base):
    """the music player, PDF viewer, archive viewer, picture viewer and text editor"""
    window(vm, "open " + ("/home/rig/t.wav", "/home/rig/t.pdf", "/home/rig/t.zip", "/wallpapr.jpg", "/tests/unicode.txt")[i % 5])


# -----| the run |-----

def settle(vm, base, names, limit=20):
    """The sample to keep for a repetition: everything ended, and the heap
    the smallest of a few (the desktop's own frames come and go)."""
    s = vm.until(lambda s: all(s[k] <= base[k] for k in names), limit)
    late = [] if s else ["%s=%d (was %d)" % (k, vm.samples[-1][k], base[k]) for k in names if vm.samples[-1][k] > base[k]]
    best = min([s or vm.samples[-1], vm.next_sample(), vm.next_sample()], key=lambda s: s["heap"])
    return dict(best), late


def soak(args, name):
    w = WORKLOADS[name]
    rows, notes, trouble = [], [], None
    cycles = args.cycles or w["cycles"]
    vm = Vm(args, name, w["files"]())
    server = None
    if name == "network":
        server = subprocess.Popen([sys.executable, REPO + "/win32/tests/w19/w19srv.py"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        vm.start()
        vm.warm()
        if w["once"]:
            w["once"](vm)
        time.sleep(2)
        base = None
        for i in range(cycles):
            if base is None:
                base = vm.next_sample()
            t = time.monotonic()
            try:
                w["cycle"](vm, i, base)
            except RuntimeError as e:
                vm.shot("stuck%d.png" % i)
                notes.append("repetition %d: %s" % (i, e))
                if len(notes) >= 5:
                    break
            took = time.monotonic() - t
            if w["clear"]:
                vm.line("clear")  # the terminal's own lines
            if args.trace and i == cycles // 4:
                vm.line("counters trace")
                traced = time.monotonic()
            if i == cycles // 2:
                vm.shot("middle.png")
            row, late = settle(vm, base, w["settled"])
            if late and i:
                notes.append("repetition %d left %s" % (i, ", ".join(late)))
            # (A large write goes in whole before the oldest go.)
            if row["cached"] > row.get("cachemax", 2048) + 1024:
                notes.append("repetition %d: %d sectors cached, over the limit of %d" % (i, row["cached"], row["cachemax"]))
            tidy(row)
            # What a later repetition is held to: the state now.
            base = {k: max(base[k], row[k]) for k in base if k in row}
            rows.append({"cycle": i, "secs": round(took, 3)} | {k: v for k, v in row.items() if k != "wall"})
            if (i + 1) % 25 == 0:
                print("  %-10s %d/%d" % (name, i + 1, cycles), flush=True)
        vm.shot("end.png")
        if args.trace:
            # Leaked blocks have every age; these are the older half.
            sites(vm, (cycles - cycles // 4) // 3, (time.monotonic() - traced) / 2, args.boot)
    except Trouble as e:
        trouble = "after %d repetitions: %s" % (len(rows), e)
        try:
            vm.shot("trouble.png")
        except Exception:
            pass
    finally:
        vm.close()
        if server:
            server.kill()
            server.wait()
    if rows:
        save(os.path.join(args.out, name + ".csv"), rows)
    return rows, notes, trouble


def tidy(row):
    """Leave out what the kernel keeps on purpose, up to a limit: the last
    1024 ended threads' objects and the queue they are in, which doubles as it
    fills (kthread.rs, ENDED), and the block cache. The cache drops a quarter
    of its sectors at a time, and those and the nodes of its index, one for 6
    sectors, are all blocks of 512 bytes, so blocks of that size are judged by
    themselves (`half_k`), and `heap` and `blocks` are all the others. The
    third is the bitmaps of the characters drawn so far (font.rs), and the
    nodes of their index: blocks of 1024 bytes, about one for 6 characters."""
    half_k, ended = row.pop("b512", 0), row.get("ended", 0)
    index = row.get("glyphs", 0) // 6
    row["heap"] -= 512 * half_k + 64 * ended + 8 * queue_room(ended)
    row["blocks"] -= half_k + ended + row.get("glyphs", 0) + index
    row["heap"] -= row.get("glyphmem", 0) + 1024 * index
    row["b64"] = row.get("b64", 0) - ended
    row["half_k"] = half_k - row["cached"] - row["cached"] // 6
    # What the heap's blocks take with the gaps between them.
    row["held"] = row.pop("heappages") - 512 * (row["cached"] + row["cached"] // 6)


def queue_room(n):
    """A VecDeque's capacity with `n` in it. A full one of 1024 has had one
    more, for a moment."""
    return max(4, 1 << (n if n >= 1024 else max(n - 1, 0)).bit_length())


def sites(vm, least, age, boot):
    """COUNTERS SITES, with the functions' names from the kernel beside the
    boot image (or IMAGE.elf for a renamed copy)."""
    vm.line("counters sites %d %d" % (max(least, 2), age * 1000))
    found, end = [], time.monotonic() + 60
    while time.monotonic() < end:
        lines = vm.poll()
        found += [l for l in lines if "[SITE] " in l]
        if any("[SITES] " in l for l in lines):
            break
        time.sleep(0.1)
    elf = os.path.splitext(boot)[0] + ".elf"
    if not os.path.exists(elf):
        elf = os.path.join(os.path.dirname(boot), "VEIL-OS")
    for l in found:
        m = re.search(r"\[SITE\] (\d+) (\d+) \[(.*?)\]", l)
        if not m:
            continue
        at = ["0x%x" % (0xFFFFFFFF80000000 + int(a, 16) - 1) for a in m[3].split(", ") if a != "0"]
        names = subprocess.run(["addr2line", "-Cfse", elf] + at, capture_output=True, text=True).stdout.splitlines()
        where = ["%s (%s)" % (re.sub(r"::h[0-9a-f]{16}$", "", f), w) for f, w in zip(names[::2], names[1::2])]
        where = [w for w in where if not re.match(r"_?<?(alloc::(alloc|raw_vec)|__rust|_R.*___rust|<VEIL_OS::mm::allocator|x86_64::instructions::interrupts::without_interrupts::<<VEIL_OS::mm::allocator|VEIL_OS::kernel_main|_start|<VEIL_OS::task::Task>::poll)", w)]
        print("  %s blocks, %s bytes, from\n      %s" % (m[1], m[2], "\n      ".join(where)), flush=True)


def save(path, rows):
    names = list(dict.fromkeys(k for r in rows for k in r))
    with open(path, "w", newline="") as f:
        out = csv.DictWriter(f, names, restval=0)
        out.writeheader()
        out.writerows(rows)


# -----| the fit |-----

# Not judged: clocks and totals that only count up.
SKIP = {"cycle", "ms", "pids", "filepages", "cached", "cachemax", "ended", "glyphs", "glyphmem"}
# Growth a repetition below this is nothing (the unit of each).
FLOOR = {"heap": 16, "held": 2048, "frames": 0.05, "secs": 0.002, "blocks": 0.1, "half_k": 0.1}


def trend(xs, ys):
    """Theil and Sen's line: (growth per step, how much points stray from it)."""
    step = max(1, len(xs) // 150)
    slopes = [(ys[j] - ys[i]) / (xs[j] - xs[i]) for i in range(0, len(xs), step) for j in range(i + 1, len(xs), step)]
    k = statistics.median(slopes)
    c = statistics.median(y - k * x for x, y in zip(xs, ys))
    return k, statistics.median(abs(y - k * x - c) for x, y in zip(xs, ys))


def judge(rows):
    """[(name, first, last, growth per repetition, does it grow)], past the
    warm-up: the first quarter."""
    rows = rows[len(rows) // 4:]
    out = []
    if len(rows) < 10:
        return out
    xs = [r["cycle"] for r in rows]
    third = len(rows) // 3
    for name in rows[0]:
        if name in SKIP or (name[0] == "b" and name[1:].isdigit()):
            continue
        ys = [r[name] for r in rows]
        k, stray = trend(xs, ys)
        # Free memory leaks downwards.
        up = -k if name == "frames" else k
        # Real growth goes on: the last third's middle is above the middle
        # third's, and that above the first's, each by more than the noise.
        m = [statistics.median(ys[i * third:(i + 1) * third]) for i in range(3)]
        if name == "frames":
            m = [-v for v in m]
        noise = max(stray, FLOOR.get(name, 0.004) * third / 2)
        grows = up > FLOOR.get(name, 0.004) and m[1] - m[0] > noise and m[2] - m[1] > noise
        out.append((name, ys[0], ys[-1], k, grows))
    return out


def by_size(rows):
    """Which sizes of heap block grow."""
    rows = rows[len(rows) // 4:]
    xs = [r["cycle"] for r in rows]
    found = []
    for name in sorted((n for n in set().union(*rows) if n[0] == "b" and n[1:].isdigit()), key=lambda n: int(n[1:])):
        k, _ = trend(xs, [r.get(name, 0) for r in rows])
        if abs(k) >= 0.02:
            found.append("%s B: %+.2f" % (name[1:], k))
    return found


def report(name, rows, notes, trouble):
    out = ["", "%s: %s" % (name, WORKLOADS[name]["about"] if name in WORKLOADS else ""), "  %d repetitions" % len(rows)]
    grew = False
    for n, first, last, k, grows in judge(rows):
        grew |= grows
        if grows or n in ("heap", "held", "blocks", "half_k", "frames", "secs"):
            out.append("  %-9s %12s -> %-12s %+10.3f a repetition%s" % (n, first, last, k, "   GROWS" if grows else ""))
    if grew:
        out.append("  blocks a repetition, by size: " + (", ".join(by_size(rows)) or "none"))
    out += ["  " + n for n in notes[:10]]
    if len(notes) > 10:
        out.append("  ... and %d more" % (len(notes) - 10))
    if trouble:
        out.append("  FAILED " + trouble)
    print("\n".join(out), flush=True)
    return 2 if trouble else 1 if grew or notes else 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("workloads", nargs="*")
    ap.add_argument("--cycles", type=int, default=0)
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--boot", default=IMAGE)
    ap.add_argument("--out", default=os.path.join(REPO, "target/soak"))
    ap.add_argument("--list", action="store_true")
    ap.add_argument("--from", dest="again")
    ap.add_argument("--trace", action="store_true")
    args = ap.parse_args()
    if args.list:
        for n, w in WORKLOADS.items():
            print("%-10s %4d  %s" % (n, w["cycles"], w["about"]))
        return 0
    if args.again:
        with open(args.again) as f:
            rows = [{k: float(v) for k, v in r.items()} for r in csv.DictReader(f)]
        return report(os.path.splitext(os.path.basename(args.again))[0], rows, [], None)
    names = args.workloads or list(WORKLOADS)
    for n in names:
        if n not in WORKLOADS:
            ap.error("no workload %s: see --list" % n)
    if not os.path.exists(args.boot):
        ap.error("no %s: run sh tools/build.sh --bios" % args.boot)
    args.out = os.path.abspath(args.out)
    os.makedirs(args.out, exist_ok=True)
    worst = 0
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as ex:
        jobs = {ex.submit(soak, args, n): n for n in names}
        for j in concurrent.futures.as_completed(jobs):
            worst = max(worst, report(jobs[j], *j.result()))
    return worst


if __name__ == "__main__":
    sys.exit(main())
