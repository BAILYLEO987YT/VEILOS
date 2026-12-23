#!/usr/bin/env python3
"""qemu.py BOOTIMG [--secs N] [--kills N] [--only NAME]

Power cuts on the whole kernel in QEMU, with tools/fscrash judging. BOOTIMG:

    sh tools/build.sh --bios --features fs-crash-test
    target/x86_64-unknown-none/debug/veilos-bios.img

For each mode and drive (AHCI, NVMe, USB), a 1 GiB volume from tools/mkdisk.py
is worked by src/fs/crash_test.rs, and

  record  QEMU logs each write and flush the drive gets (blklogwrites); then
          `fscrash replay` cuts the power at points all through that log;
  kill    QEMU is killed (SIGKILL) at a random moment, the disk judged, and
          VEILOS started from it again, which must recover it by the journal
          alone; so N times on the same disk.
"""
import argparse, os, random, re, signal, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
FSCRASH = os.path.join(os.environ.get("CARGO_TARGET_DIR", HERE + "/target"), "release/fscrash")
DRIVES = {
    "ahci": ["-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0"],
    "nvme": ["-device", "nvme,drive=disk,serial=1"],
    "usb": ["-device", "qemu-xhci,id=x", "-device", "usb-storage,drive=disk,bus=x.0"],
}


def boot(args, disk, drive, log):
    return subprocess.Popen(
        ["qemu-system-x86_64", "-machine", "q35", "-cpu", "qemu64", "-smp", "2", "-m", "1G", "-accel", "tcg,thread=multi",
         "-display", "none", "-vga", "std", "-monitor", "none", "-serial", "file:" + log,
         "-drive", "id=boot,format=raw,if=none,snapshot=on,file=" + args.boot, "-device", "ide-hd,drive=boot,bootindex=0"]
        + disk + DRIVES[drive], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def text(log):
    try:
        return open(log, "rb").read().decode("utf-8", "replace")
    except FileNotFoundError:
        return ""


def working(vm, log, limit=150):
    """Until the churn has done some operations, or why not."""
    for _ in range(limit * 2):
        t = text(log)
        if re.search(r"\[CRASHTEST\] \d+ operations", t):
            return None
        if "KERNEL PANIC" in t or "[CRASHTEST] FAILED" in t:
            return t[-1500:]
        if vm.poll() is not None:
            return "QEMU ended"
        time.sleep(0.5)
    return "timeout; the log ends:\n" + t[-1500:]


def stop(vm):
    vm.send_signal(signal.SIGKILL)
    vm.wait()


def judge(img):
    """A copy of the disk, recovered by the driver's own code, and fsck.fat."""
    copy = img + ".judge"
    subprocess.run(["cp", "--sparse=always", img, copy], check=True)
    r = subprocess.run([FSCRASH, "recover", copy, "--quiet"], capture_output=True, text=True)
    f = subprocess.run(["fsck.fat", "-n", copy], capture_output=True, text=True)
    os.unlink(copy)
    left = [l for l in f.stdout.splitlines() if l and not re.match(r"Label in boot|  Auto-removing label|Leaving filesystem|fsck.fat 4", l)]
    if r.returncode != 0:
        return "recover: %d %s" % (r.returncode, r.stdout)
    return None if len(left) == 1 else "fsck.fat:\n" + f.stdout


def record(args, work, mode, drive):
    base, img, log = ("%s/%s-%s.%s" % (work, mode, drive, x) for x in ("base", "img", "wlog"))
    subprocess.run(["cp", "--sparse=always", "%s/%s.img" % (work, mode), base], check=True)
    subprocess.run(["cp", "--sparse=always", base, img], check=True)
    open(log, "wb").close()
    serial = img + ".serial"
    vm = boot(args, ["-blockdev", "driver=blklogwrites,node-name=disk,file.driver=file,file.filename=%s,log.driver=file,log.filename=%s" % (img, log)], drive, serial)
    why = working(vm, serial)
    if not why:
        time.sleep(args.secs)
    stop(vm)
    if why:
        return False, why
    ops = re.findall(r"\[CRASHTEST\] (\d+) operations", text(serial))[-1]
    r = subprocess.run([FSCRASH, "replay", base, log, "--points", str(args.points)], capture_output=True, text=True)
    for f in (base, img, log):
        os.unlink(f)
    return r.returncode == 0, "%s operations; %s" % (ops, (r.stdout + r.stderr).strip())


def kill(args, work, mode, drive):
    img = "%s/%s-%s.kill" % (work, mode, drive)
    subprocess.run(["cp", "--sparse=always", "%s/%s.img" % (work, mode), img], check=True)
    rng = random.Random(mode + drive)
    replayed = 0
    for n in range(args.kills + 1):
        serial = "%s.serial%d" % (img, n)
        vm = boot(args, ["-drive", "id=disk,file=%s,if=none,format=raw" % img], drive, serial)
        why = working(vm, serial)
        if not why:
            time.sleep(rng.uniform(0.1, 4))
        stop(vm)
        t = text(serial)
        if n > 0 and not why:
            replayed += "[FAT] journal:" in t
            m = re.search(r"\[FAT\] checked .*: (\d+) problem", t)
            if not m or m.group(1) != "0":
                why = "the start after kill %d: %s" % (n, m.group(0) if m else "didn't check the volume")
        why = why or judge(img)
        if why:
            return False, "kill %d: %s" % (n, why)
    os.unlink(img)
    return True, "%d kills, %d starts after one, %d of them replayed the journal, none found damage" % (args.kills + 1, args.kills, replayed)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("boot")
    ap.add_argument("--secs", type=float, default=10, help="how long to record")
    ap.add_argument("--points", type=int, default=150, help="cuts in each recording (times 3)")
    ap.add_argument("--kills", type=int, default=4)
    ap.add_argument("--only", default="", help="part of a test's name, such as kill-perf-nvme")
    ap.add_argument("--jobs", type=int, default=2)
    args = ap.parse_args()
    ok = True
    with tempfile.TemporaryDirectory(prefix="fscrash-qemu.") as work:
        for mode in ("sec", "perf"):
            open("%s/%s.cfg" % (work, mode), "w").write(mode)
            subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", "%s/%s.img" % (work, mode), "--size", "1G",
                            "--add", "%s/%s.cfg=/CRASH.CFG" % (work, mode)], check=True, stdout=subprocess.DEVNULL)
        jobs = [(k, m, d) for k in ("record", "kill") for m in ("sec", "perf") for d in DRIVES if args.only in "%s-%s-%s" % (k, m, d)]
        with ThreadPoolExecutor(args.jobs) as ex:
            for (k, m, d), (good, what) in zip(jobs, ex.map(lambda j: {"record": record, "kill": kill}[j[0]](args, work, j[1], j[2]), jobs)):
                ok &= good
                print("%-6s %-6s %-4s %s" % ("ok" if good else "FAILED", k, m + "/" + d, what), flush=True)
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
