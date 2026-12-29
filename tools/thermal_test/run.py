#!/usr/bin/env python3
"""run.py [--out DIR] -- heat, fans and the firmware's sleep steps, in QEMU.

    sh tools/build.sh --bios && python3 tools/thermal_test/run.py

Gives VEILOS made-up firmware (zone.asl): a thermal zone whose temperature
this sets, two fans and the methods run around sleep, which say on a debug
port what they are told. Three machines at once, about four minutes:

  heat    fans on and off as the firmware asks, through a sleep; a warning;
          the PC turned off over the limit; the next start says why
  stuck   a zone that always reads over its limit doesn't turn the PC off
  plain   QEMU's own firmware, with none of this: it sleeps and wakes

Exit status: 0 all passed. Needs QEMU (no KVM).
"""
import argparse
import concurrent.futures
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(REPO, "tools/soak"))
import soak  # noqa: E402

FIRMWARE = ["-acpitable", "file=" + os.path.join(HERE, "zone.aml"),
            "-serial", "null",  # COM2: the temperature, in its scratch register
            "-chardev", "file,id=said,path=said.txt", "-device", "isa-debugcon,iobase=0x4E2,chardev=said"]


class Failed(Exception):
    pass


class Pc(soak.Vm):
    def __init__(self, args, name, firmware=True):
        super().__init__(args, name, {}, FIRMWARE if firmware else ())
        self.log, self.args = [], args
        self.qmp_ready()

    def qmp_ready(self):
        self.sock, end = None, time.monotonic() + 20
        while True:
            try:
                return self.tell("query-status")
            except OSError:
                self.sock = None
                if time.monotonic() > end:
                    raise
                time.sleep(0.1)

    def poll(self):
        try:
            new = super().poll()
        except soak.Trouble as e:
            if "QEMU ended" not in str(e):
                raise
            # Turned off, as it may: the last it said.
            with open(self.serial, errors="replace") as f:
                new = f.read()[-2000:].split("\n")
        self.log += new
        return new

    def degrees(self, t):
        self.tell("human-monitor-command", **{"command-line": "o /b 0x2ff %d" % t})

    def told(self):
        """What the firmware was told so far."""
        with open(self.path("said.txt"), "rb") as f:
            return f.read().decode("latin-1")

    def boot_text(self):
        self.wait_log("gui_refresh_task started", 240)

    def wait_log(self, text, limit):
        end, at = time.monotonic() + limit, 0
        while time.monotonic() < end:
            self.poll()
            while at < len(self.log):
                if text in self.log[at]:
                    del self.log[:at + 1]
                    return
                at += 1
            time.sleep(0.1)
        raise Failed("%s: no %r in %d s" % (self.name, text, limit))

    def wait_told(self, text, limit):
        end = time.monotonic() + limit
        while self.told() != text:
            self.poll()
            if time.monotonic() > end:
                raise Failed("%s: the firmware was told %r, not %r" % (self.name, self.told(), text))
            time.sleep(0.1)

    def sleep(self):
        self.line("sleep")
        end = time.monotonic() + 40
        while self.tell("query-status")["status"] != "suspended":
            if time.monotonic() > end:
                raise Failed("%s: it didn't sleep" % self.name)
            time.sleep(0.05)
        time.sleep(1)

    def wake(self):
        self.tell("system_wakeup")
        self.wait_log("[SLEEP] CPUs back: 0x3 of 0x3", 60)

    def ended(self, limit):
        end = time.monotonic() + limit
        while self.qemu.poll() is None:
            if time.monotonic() > end:
                raise Failed("%s: it stayed on" % self.name)
            time.sleep(0.1)


def heat(args):
    vm = Pc(args, "heat")
    vm.degrees(40)
    vm.boot_text()
    vm.degrees(40)
    vm.wait_log("[ACPI] thermal zone \\_TZ_.THRM", 60)
    time.sleep(8)
    vm.wait_told("", 1)
    vm.terminal()
    vm.line("temps save")
    time.sleep(6)
    vm.shot("temps.png")
    # Over the second fan's limit (it is on already), then the first's.
    vm.degrees(60)
    time.sleep(12)
    vm.wait_told("", 1)
    vm.degrees(75)
    vm.wait_told("F", 20)
    vm.sleep()
    vm.wait_told("FP3", 5)
    # The serial chip lost it with the power.
    vm.degrees(75)
    vm.wake()
    vm.degrees(75)
    vm.wait_told("FP3W3", 10)
    time.sleep(8)
    vm.wait_told("FP3W3", 1)
    vm.degrees(50)
    vm.wait_told("FP3W3f", 20)
    vm.degrees(95)
    vm.wait_log("[HEAT] PC's sensor THRM at 95 C: hot", 20)
    time.sleep(1)
    vm.shot("warning.png")
    vm.degrees(110)
    vm.wait_log("over its limit. Turning the PC off in 10 s", 40)
    time.sleep(1)
    vm.shot("off.png")
    # Cooler in time: it stays on. Then not, with unsaved work in the way.
    vm.degrees(50)
    vm.wait_log("[HEAT] it cooled: staying on", 30)
    vm.line("open /home/rig/warm/1.txt")
    time.sleep(4)
    vm.line("unsaved")
    vm.degrees(110)
    vm.wait_log("over its limit. Turning the PC off in 10 s", 40)
    vm.wait_log("[HEAT] programs are holding it up: turning off now", 40)
    vm.ended(60)
    # Again: it says why.
    vm.boot(args)
    vm.qmp_ready()
    vm.degrees(40)
    vm.boot_text()
    vm.wait_log("[HEAT] turned off last time: The PC's sensor THRM reached 110 C", 60)
    time.sleep(12)
    vm.shot("why.png")
    return vm


def stuck(args):
    vm = Pc(args, "stuck")
    vm.degrees(127)
    vm.wait_log("[ACPI] thermal zone", 240)
    end = time.monotonic() + 75
    while time.monotonic() < end:
        vm.degrees(127)
        time.sleep(1)
        vm.poll()
    if any("Turning the PC off" in l for l in vm.log) or vm.qemu.poll() is not None:
        raise Failed("stuck: it turned off")
    if not any("at 127 C: hot" in l for l in vm.log):
        raise Failed("stuck: it didn't warn")
    return vm


def plain(args):
    vm = Pc(args, "plain", firmware=False)
    vm.start()
    for _ in range(2):
        vm.sleep()
        vm.wake()
        vm.next_sample()
        time.sleep(3)
    vm.line("temps")
    time.sleep(2)
    vm.shot("temps.png")
    return vm


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--boot", default=soak.IMAGE)
    p.add_argument("--out", default=os.path.join(REPO, "target/thermal"))
    p.add_argument("only", nargs="*", help="heat, stuck, plain")
    args = p.parse_args()
    tests = [t for t in (heat, stuck, plain) if not args.only or t.__name__ in args.only]
    bad = 0
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        for t, f in [(t, pool.submit(t, args)) for t in tests]:
            try:
                f.result().close()
                print("ok      " + t.__name__)
            except (Failed, soak.Trouble) as e:
                bad = 1
                print("FAILED  %s: %s" % (t.__name__, e))
    os._exit(bad)


if __name__ == "__main__":
    main()
