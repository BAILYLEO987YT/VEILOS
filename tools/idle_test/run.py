#!/usr/bin/env python3
"""run.py [--out DIR] [NAME ...] -- the screen off, sleep and the lid, in QEMU.

    sh tools/build.sh --bios && python3 tools/idle_test/run.py

Gives VEILOS a made-up laptop's firmware (laptop.asl) and times of seconds
instead of minutes (/etc/sleep.cfg). Each machine on its own, a minute or two:

  idle      the screen goes off, a key only brings it back, the PC sleeps,
            locked; the charger's own times; a click that wakes does no more
  lid       closing it sleeps at once and arms its wake event; woken with the
            lid closed it sleeps again, not armed; used closed, it stays on
  choices   the lid set to lock, then to nothing; the Power page
  desktop   a PC without battery or lid: the screen off, never sleep
  busy      a program that asks holds sleep off, until it ends

Exit status: 0 all passed. Needs QEMU (no KVM) and Pillow.
"""
import argparse
import concurrent.futures
import os
import sys
import time

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(REPO, "tools/thermal_test"))
import run as thermal  # noqa: E402
soak, Failed = thermal.soak, thermal.Failed

FIRMWARE = ["-acpitable", "file=" + os.path.join(HERE, "laptop.aml"),
            "-serial", "null", "-chardev", "file,id=said,path=said.txt", "-device", "isa-debugcon,iobase=0x4E2,chardev=said"]
OPEN, PLUGGED = 1, 2
START = 20, 748  # the button, on a 1024 x 768 screen


class Pc(thermal.Pc):
    def __init__(self, args, name, settings, firmware=True, files=None):
        self.is_laptop = firmware
        files = dict(files or {})
        files["/etc/sleep.cfg"] = ("VSL1\n" + "".join(s + "\n" for s in settings)).encode()
        soak.Vm.__init__(self, args, name, files, FIRMWARE if firmware else ())
        self.log, self.args = [], args
        self.qmp_ready()

    def state(self, bits):
        self.tell("human-monitor-command", **{"command-line": "o /b 0x2ff %d" % (0x80 | bits)})

    def up(self, bits=OPEN | PLUGGED):
        if self.is_laptop:
            self.state(bits)
        self.boot_text()
        if self.is_laptop:
            self.state(bits)
            self.wait_log("[ACPI] lid open", 60)

    def status(self):
        return self.tell("query-status")["status"]

    def wait_sleep(self, limit):
        end = time.monotonic() + limit
        while self.status() != "suspended":
            self.poll()
            if time.monotonic() > end:
                self.shot("no-sleep.png")
                raise Failed("%s: it didn't sleep in %d s" % (self.name, limit))
            time.sleep(0.05)

    def stays_up(self, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.poll()
            if self.status() == "suspended":
                raise Failed("%s: it slept" % self.name)
            time.sleep(0.2)

    def none(self, text, since=0):
        self.poll()
        if any(text in l for l in self.log[since:]):
            raise Failed("%s: %r" % (self.name, text))

    def picture(self, name):
        self.shot(name + ".png")
        return Image.open(self.path(name + ".png")).convert("RGB")

    def black(self, name, want=True):
        time.sleep(0.5)
        is_black = self.picture(name).getextrema() == ((0, 0),) * 3
        if is_black != want:
            raise Failed("%s: %s.png is %sblack" % (self.name, name, "" if is_black else "not "))

    def click(self, x, y):
        """Into the top left corner, then to (x, y), and a click. The
        pointer follows moves, not places."""
        self.point(x, y)
        self.press()

    def point(self, x, y):
        def move(dx, dy):
            self.tell("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in (("x", dx), ("y", dy))])
            time.sleep(0.02)
        for _ in range(75):
            move(-20, -20)
        while x or y:
            dx, dy = min(x, 10), min(y, 10)
            move(dx, dy)
            x, y = x - dx, y - dy
        time.sleep(0.4)

    def press(self):
        for down in (True, False):
            self.tell("input-send-event", events=[{"type": "btn", "data": {"button": "left", "down": down}}])
            time.sleep(0.15)


def idle(args):
    vm = Pc(args, "idle", ["mains.screen=15", "mains.sleep=0", "battery.screen=8", "battery.sleep=16"])
    vm.up()
    vm.wait_log("the screen is off", 60)
    vm.black("off")
    # The Windows key would open Start: it only brings the screen back.
    vm.key("meta_l")
    vm.wait_log("the screen is on again", 5)
    time.sleep(1.5)
    vm.black("on", False)
    a = vm.picture("woken")
    vm.key("meta_l")
    time.sleep(1.5)
    if a.tobytes() == vm.picture("start").tobytes():
        raise Failed("idle: the second press didn't open Start")
    vm.key("esc")
    # A click on Start: the same. The next one opens it.
    vm.point(*START)
    vm.wait_log("the screen is off", 40)
    vm.press()
    vm.wait_log("the screen is on again", 5)
    time.sleep(1.5)
    a = vm.picture("clicked")
    vm.press()
    time.sleep(1.5)
    if a.tobytes() == vm.picture("clicked-again").tobytes():
        raise Failed("idle: the second click didn't open Start")
    vm.key("esc")
    # Unplugged: the battery's times, from now.
    vm.state(OPEN)
    vm.wait_log("[ACPI] charger not plugged in", 10)
    vm.wait_log("the screen is off", 20)
    vm.wait_sleep(20)
    vm.black("asleep")
    vm.wait_told("L1P3", 5)
    vm.wake()
    vm.state(OPEN)
    vm.wait_told("L1P3W3L0", 10)
    time.sleep(2)
    vm.black("locked", False)
    # Nobody there still: it sleeps again.
    vm.wait_sleep(40)
    return vm


def lid(args):
    vm = Pc(args, "lid", ["mains.screen=0", "mains.sleep=0", "battery.screen=0", "battery.sleep=0"])
    vm.up()
    time.sleep(6)
    vm.state(PLUGGED)
    vm.wait_sleep(6)
    vm.wait_told("L1P3", 5)
    vm.poll()
    if not any("what wakes it: event 0xb, the lid" in l for l in vm.log):
        raise Failed("lid: its event isn't armed")
    # Woken by opening it: the lock screen, and it stays on.
    vm.state(OPEN | PLUGGED)
    vm.wake()
    vm.state(OPEN | PLUGGED)
    time.sleep(2)
    vm.picture("opened")
    vm.stays_up(33)
    # Closed, and woken by something else: asleep again in half a minute,
    # and this time the lid can't wake it.
    vm.state(PLUGGED)
    vm.wait_sleep(6)
    vm.wake()
    vm.state(PLUGGED)
    vm.stays_up(20)
    vm.wait_sleep(20)
    vm.wait_told("L1P3W3L0" * 2 + "P3", 5)
    # Used with its lid closed: it stays on.
    vm.wake()
    vm.state(PLUGGED)
    time.sleep(3)
    vm.key("shift")
    vm.stays_up(35)
    return vm


def choices(args):
    vm = Pc(args, "choices", ["mains.lid=lock", "battery.lid=nothing"])
    vm.up()
    time.sleep(10)
    vm.key("meta_l-s")
    time.sleep(1.5)
    vm.line("screen and sleep")
    time.sleep(4)
    vm.click(893, 76)  # its maximise button
    time.sleep(2)
    vm.picture("power-page")
    vm.key("end")
    time.sleep(1)
    vm.picture("power-page-end")
    vm.state(OPEN)
    vm.wait_log("[ACPI] charger not plugged in", 10)
    vm.state(0)
    vm.wait_log("[IDLE] lid closed: Do nothing", 5)
    vm.stays_up(3)
    vm.none("[SESSION] Screen locked")
    vm.state(OPEN | PLUGGED)
    vm.wait_log("[ACPI] charger plugged in", 10)
    vm.state(PLUGGED)
    vm.wait_log("[SESSION] Screen locked", 5)
    vm.stays_up(3)
    return vm


def desktop(args):
    vm = Pc(args, "desktop", ["mains.screen=10"], firmware=False)
    vm.up()
    vm.wait_log("the screen is off", 60)
    vm.black("off")
    vm.stays_up(20)
    vm.key("shift")
    vm.wait_log("the screen is on again", 5)
    vm.terminal()
    vm.line("sleep status")
    time.sleep(2)
    vm.picture("status")
    return vm


def busy(args):
    vm = Pc(args, "busy", ["mains.screen=0", "mains.sleep=12"])
    vm.up()
    time.sleep(8)
    vm.key("meta_l-s")
    time.sleep(1.5)
    vm.line("terminal")
    time.sleep(3)
    vm.line("run /tests/awake1.exe")
    vm.wait_log("[AWAKE]", 30)
    vm.wait_log("awake1: all passed", 120)
    vm.none("going to sleep")
    vm.wait_sleep(60)
    return vm


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--boot", default=soak.IMAGE)
    p.add_argument("--out", default=os.path.join(REPO, "target/idle"))
    p.add_argument("only", nargs="*")
    args = p.parse_args()
    tests = [t for t in (idle, lid, choices, desktop, busy) if not args.only or t.__name__ in args.only]
    bad = 0
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        for t, f in [(t, pool.submit(t, args)) for t in tests]:
            try:
                f.result().close()
                print("ok      " + t.__name__, flush=True)
            except (Failed, soak.Trouble) as e:
                bad = 1
                print("FAILED  %s: %s" % (t.__name__, e), flush=True)
    os._exit(bad)


if __name__ == "__main__":
    main()
