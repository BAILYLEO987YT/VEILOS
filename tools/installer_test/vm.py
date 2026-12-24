"""A VEILOS VM driven over QMP: keys, the mouse, screenshots, the serial log."""
import json
import os
import shutil
import socket
import subprocess
import time

from PIL import Image

T = os.environ.get("VEILOS_TEST_DIR") or exit("set VEILOS_TEST_DIR (README.md)")
KEYS = {" ": ("spc",), ".": ("dot",), "/": ("slash",), "-": ("minus",), "\n": ("ret",), ":": ("shift", "semicolon"), "_": ("shift", "minus")}
OVMF = "/usr/share/OVMF/OVMF_%s_4M.fd"
PASSWORD = "hunter22x"


class VM:
    """`disks`: image paths, or whole -drive specs for ones with a fault or a
    speed limit. They are SATA disks d0, d1, ... `extra`: more QEMU arguments."""

    def __init__(self, name, kind, disks, extra=()):
        self.name = name
        self.serial, self.err = f"{T}/{name}.serial", f"{T}/{name}.err"
        qmp = f"{T}/{name}.qmp"
        for f in (self.serial, qmp):
            if os.path.exists(f):
                os.remove(f)
        a = ["qemu-system-x86_64", "-machine", "q35", "-cpu", "qemu64", "-smp", "4", "-m", "1G", "-accel", "tcg,thread=multi",
             "-device", "qemu-xhci,id=xh", "-device", "ahci,id=ahci", "-display", "none", "-net", "none",
             "-serial", "file:" + self.serial, "-qmp", f"unix:{qmp},server,nowait"]
        if kind == "uefi":
            shutil.copy(OVMF % "VARS", f"{T}/{name}.vars")
            a += ["-drive", f"if=pflash,format=raw,readonly=on,file={OVMF % 'CODE'}", "-drive", f"if=pflash,format=raw,file={T}/{name}.vars",
                  "-vga", "none", "-device", "bochs-display"]
        else:
            a += ["-vga", "std"]
        for i, d in enumerate(disks):
            spec = d if "=" in d else f"file={d},format=raw"
            a += ["-drive", f"id=k{i},if=none,{spec}", "-device", f"ide-hd,drive=k{i},bus=ahci.{i},bootindex={i}"]
        self.p = subprocess.Popen(a + list(extra), stderr=open(self.err, "w"))
        for _ in range(100):
            try:
                self.c = socket.socket(socket.AF_UNIX)
                self.c.connect(qmp)
                break
            except OSError:
                time.sleep(.1)
        self.f = self.c.makefile("rw")
        self.f.readline()
        self.cmd("qmp_capabilities")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.p.poll() is None:
            self.p.terminate()
        self.p.wait(20)
        try:
            self.f.close()
        except OSError:
            pass  # QEMU went first.
        self.c.close()

    def cmd(self, name, **args):
        self.f.write(json.dumps({"execute": name, "arguments": args}) + "\n")
        self.f.flush()
        while True:
            r = json.loads(self.f.readline())
            if "return" in r:
                return r["return"]
            if "error" in r:
                raise RuntimeError(r["error"])

    def log(self):
        try:
            return open(self.serial, errors="replace").read()
        except FileNotFoundError:
            return ""

    def wait(self, *texts, t=60, after=0):
        """Until one of `texts` is in the serial log past `after`."""
        end = time.time() + t
        while time.time() < end:
            log = self.log()[after:]
            if any(x in log for x in texts):
                return
            if "KERNEL PANIC" in log:
                raise RuntimeError("kernel panic\n" + log[-1500:])
            if self.p.poll() is not None:
                raise RuntimeError(f"QEMU exited ({self.p.returncode}): " + open(self.err).read())
            time.sleep(.2)
        raise TimeoutError(f"no {texts} in {t} s\n" + self.log()[-800:])

    def key(self, *k):
        self.cmd("send-key", keys=[{"type": "qcode", "data": x} for x in k], **{"hold-time": 60})
        time.sleep(.12)

    def type(self, text):
        for c in text:
            self.key(*KEYS.get(c, ("shift", c.lower()) if c.isupper() else (c,)))

    def shot(self, name):
        ppm = f"{T}/{self.name}.ppm"
        self.cmd("screendump", filename=ppm)
        Image.open(ppm).save(f"{T}/{name}.png")
        os.remove(ppm)

    def click(self, x, y):
        """The PS/2 mouse, by small steps from the top left corner."""
        def move(dx, dy):
            self.cmd("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in (("x", dx), ("y", dy))])
            time.sleep(.012)
        for _ in range(14):
            move(-100, -100)
        cx = cy = 0
        while cx < x or cy < y:
            dx, dy = min(20, x - cx), min(20, y - cy)
            move(dx, dy)
            cx, cy = cx + dx, cy + dy
        time.sleep(.2)
        for down in (True, False):
            self.cmd("input-send-event", events=[{"type": "btn", "data": {"button": "left", "down": down}}])
            time.sleep(.15)
        time.sleep(.4)

    # -----| VEILOS |-----

    def first_start(self, user):
        self.wait("gui_refresh_task started", t=120)
        time.sleep(3)
        self.key("ret")
        time.sleep(1)
        for text in (user, "Me"):
            self.type(text + "\n")
        time.sleep(1)
        for _ in range(2):
            self.type(PASSWORD + "\n")
        for pause in (2.5, 1.5, 2.5, 3):  # saved keys, guest, all set, the desktop
            time.sleep(pause)
            self.key("ret")
        time.sleep(3)

    def sign_in(self):
        self.wait("gui_refresh_task started", t=120)
        time.sleep(3)
        self.key("ret")
        time.sleep(1)
        self.type(PASSWORD + "\n")
        self.wait("signed in", t=20)
        time.sleep(3)

    def search(self, what):
        self.key("meta_l", "s")
        time.sleep(1)
        self.type(what)
        time.sleep(1)
        self.key("ret")
        time.sleep(1.8)

    def term(self, line):
        self.type(line + "\n")
        time.sleep(1.2)

    def power_off(self):
        self.cmd("system_powerdown")
        self.p.wait(30)
