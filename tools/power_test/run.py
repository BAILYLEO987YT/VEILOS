#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- the power modes and the power meter, in QEMU,
with the made-up Intel processor of a `power-test` build (src/arch/cpupower.rs,
meter.rs), whose hints are logged instead of given. Pictures go in OUTDIR.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios --features power-test).
Needs QEMU and mtools. Exit status 0 if everything is as expected. What no
emulator can show is whether a real processor uses less power."""
import importlib.util, os, re, subprocess, sys, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("wifi_run", REPO + "/tools/wifi_test/run.py")
wifi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wifi)
base, want = wifi.base, wifi.want
# Where the tray shows the battery on a 1024 x 768 screen.
BATTERY = (876, 748)
KEPT = "/etc/power.cfg"


def hint(low, top, preference):
    """An IA32_HWP_REQUEST."""
    return "%#x" % (low | top << 8 | preference << 24)


def main():
    kernel, out = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    os.makedirs(out, exist_ok=True)
    wifi.OUT = out
    disk = out + "/disk.img"
    with open(out + "/users", "wb") as f:
        f.write(base.OLD)
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--add", out + "/users=" + base.USERS], check=True, stdout=subprocess.DEVNULL)

    pc = wifi.Pc(out, kernel, disk)
    log = pc.log()
    for cpu in (0, 1):
        want("CPU %d starts balanced" % cpu, "[HINT] CPU %d %s\n" % (cpu, hint(1, 40, 0x80)) in log)
    want("Balanced without a file", "[POWER] mode Balanced" in log)

    def search(what):
        pc.key("meta_l-s")
        time.sleep(1.5)
        pc.type(what)
        time.sleep(1.5)
        pc.key("ret")
        time.sleep(2.5)

    search("terminal")
    time.sleep(6)
    pc.line("cpu")
    time.sleep(1)
    pc.show("cpu")
    want("unplugged: Balanced turns sparing", pc.until("[HINT] CPU 1 " + hint(1, 40, 0xC0), 100) and "[POWER] on battery, Balanced" in pc.log())
    for mode, front in (("performance", hint(1, 40, 0)), ("efficient", hint(1, 34, 0xC0))):
        at = len(pc.log())
        pc.line("cpu mode " + mode)
        want(mode + ": both CPUs told", all(pc.until("[HINT] CPU %d %s\n" % (c, front), 5, at) for c in (0, 1)))
    # What keeps it busy. With nothing going on the desktop's scripts are
    # all but still (they once worked every live value out at each pass:
    # 15% here, 1% without).
    pc.line("cpu why")
    want("CPU WHY answers", pc.until("[WHY] SATA", 100))
    want("the disk's link let rest and put back", pc.until("[WHY] SATA links allowed to rest", 5) and "didn't wake" not in pc.log() and "[AHCI] WARN" not in pc.log())
    found = re.search(r"\[WHY\] +([\d.]+)%  VSH and windows", pc.log())
    want("the desktop's scripts rest", bool(found) and float(found[1]) < 6)
    time.sleep(1)
    pc.show("modes")
    # The battery's label in the tray, then Performance in its flyout.
    pc.mouse(*BATTERY)
    pc.show("flyout")
    at = len(pc.log())
    pc.mouse(1024 - 8 - 320 + 265, 728 - 8 - 194 + 162)
    want("Performance, from the flyout", pc.until("[HINT] CPU 0 " + hint(1, 40, 0), 5, at))
    pc.show("flyout-performance")
    pc.key("esc")
    search("power mode")
    pc.mouse(468, 380)  # Settings' maximise button
    pc.show("settings")
    log = pc.off(out + "/end.png")
    want("no fault", not re.search("PANIC|EXCEPTION", log))
    want("the mode is kept", base.get(disk, KEPT) == b"VPW1\nmode=Performance\n")

    pc = wifi.Pc(out, kernel, disk)
    want("and used at the next start", "[POWER] mode Performance" in pc.log() and pc.until("[HINT] CPU 1 " + hint(1, 40, 0), 5))
    pc.off(out + "/end2.png")
    sys.exit(1 if wifi.bad else 0)


main()
