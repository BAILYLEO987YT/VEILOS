#!/usr/bin/env python3
"""run.py KERNEL.img [OUTDIR] -- run path1.exe, and the same tricks from the
terminal, in QEMU as an ordinary user, then look at the disk.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios). Needs QEMU, mtools,
dosfstools, and as tools/exfat_test/qemu.py does root and exfatprogs (and
exfat-fuse, unless this kernel has exfat). Exit status 0 if another user's files couldn't be reached.
"""
import json, os, re, socket, subprocess, sys, tempfile, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
ACCOUNTS = ("# VEILOS users v2 - do not edit by hand\n@setup=done\n"
            "user=rig\trole=Standard\tuid=1000\thome=/home/rig\tflags=eak\tsteps=\n"
            "user=alexandria\trole=Standard\tuid=1001\thome=/home/alexandria\tflags=ek\tsteps=\n")
OWNERS = ("@default=system\n/tmp\tshared\t\n/desktop\tshared\t\n/mnt\tshared\t\n/mesh\tshared\t\n"
          "/mnt/d1p0/Ärzte\t1001\t\n/mnt/d1p0/жук\t1001\t\n")
KEEP = {"keep1.txt", "keep2.txt", "keep3.txt", "keep"}
sys.path.insert(0, os.path.join(REPO, "tools", "exfat_test"))
sys.dont_write_bytecode = True
import qemu as sticks  # noqa: E402

KEYS = {" ": "spc", ".": "dot", "/": "slash", "-": "minus", "~": "shift-grave_accent", "\\": "backslash"}
LEAKS = {"t1": "/home/alexandria", "t2": "/home/alexan~1", "t3": "/home//alexandria", "t4": "/home/rig/../alexandria",
         "t6": "/home/x\\y/../alexandria"}


def main():
    kernel = os.path.abspath(sys.argv[1])
    out = os.path.abspath(sys.argv[2]) if len(sys.argv) > 2 else tempfile.mkdtemp()
    os.makedirs(out, exist_ok=True)
    os.chdir(out)
    for f in ("qmp", "serial.log"):
        if os.path.exists(f):
            os.remove(f)
    for d in ("her", "me", "pub"):
        os.makedirs(d, exist_ok=True)
    open("users2.vdb", "w", newline="\n").write(ACCOUNTS)
    open("her/secret.txt", "w").write("alexandria's secret\n")
    for n in range(1, 10):
        open("her/gone%d.txt" % n, "w").write("hers\n")
    open("me/notes.txt", "w").write("mine\n")
    open("pub/a long file name.txt", "w").write("for all\n")
    for n in range(1, 4):
        open("pub/keep%d.txt" % n, "w").write("kept\n")
    os.makedirs("pub/keep", exist_ok=True)
    open("owners.vdb", "w", newline="\n", encoding="utf-8").write(OWNERS)
    with open("exfat.img", "wb") as f:
        f.truncate(16 << 20)
    subprocess.run(["mkfs.exfat", "-q", "exfat.img"], check=True)
    with sticks.Mounted("exfat.img", 0, 16 << 20, os.path.abspath("exfat.img")) as d:
        for folder, name in (("Ärzte", "secret.txt"), ("Жук", "secret.txt"), ("Öffen", "all.txt")):
            os.mkdir(d + "/" + folder)
            open("%s/%s/%s" % (d, folder, name), "w").write("text\n")
    sticks.put_mbr("stick.img", "exfat.img")
    adds = ["owners.vdb=/etc/owners.vdb", "her=/home/alexandria", "me=/home/rig", "pub=/pub", "users2.vdb=/etc/users2.vdb"]
    subprocess.run([sys.executable, os.path.join(REPO, "tools/mkdisk.py"), "disk.img", "--size", "1G"]
                   + [a for s in adds for a in ("--add", s)], check=True, stdout=subprocess.DEVNULL)
    before = check()
    qemu = subprocess.Popen(
        ["qemu-system-x86_64", "-cpu", "qemu64", "-smp", "2", "-m", "1G", "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none",
         "-drive", "format=raw,snapshot=on,file=" + kernel, "-drive", "id=disk,if=none,format=raw,file=disk.img",
         "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0",
         "-drive", "id=stick,if=none,format=raw,file=stick.img", "-device", "ide-hd,drive=stick,bus=ahci.1", "-qmp", "unix:qmp,server=on,wait=off", "-serial", "file:serial.log"],
        stdin=subprocess.DEVNULL)
    try:
        drive()
    finally:
        qemu.kill()
        qemu.wait()
    return judge(before)


def drive():
    end = time.monotonic() + 240
    while "gui_refresh_task started" not in log():
        if time.monotonic() > end or "KERNEL PANIC" in log():
            sys.exit("no desktop: see " + os.path.abspath("serial.log"))
        time.sleep(1)
    time.sleep(12)
    s = socket.socket(socket.AF_UNIX)
    s.connect("qmp")
    f = s.makefile()
    f.readline()

    def tell(execute, **arguments):
        s.sendall(json.dumps({"execute": execute, "arguments": arguments}).encode())
        while "event" in (a := json.loads(f.readline())):
            pass
        assert "error" not in a, a

    def key(keys):
        tell("send-key", keys=[{"type": "qcode", "data": k} for k in keys.split("-")], **{"hold-time": 40})
        time.sleep(0.12)

    def line(text):
        for c in text:
            key("shift-" + c.lower() if c.isupper() else KEYS.get(c, c))
        key("ret")

    tell("qmp_capabilities")
    key("meta_l-s")
    time.sleep(2)
    line("terminal")
    time.sleep(4)
    tell("screendump", filename="terminal.png", format="png")
    for name, folder in LEAKS.items():
        line("cp %s/secret.txt /home/rig/%s.txt" % (folder, name))
        line("cp /home/rig/notes.txt %s/%s.txt" % (folder, name))
    line("cp /home/rig/../../etc/users2.vdb /home/rig/t5.txt")
    line("cp /home/rig/../../pub/../home/rig/notes.txt /home/rig/mine.txt")
    tell("screendump", filename="copies.png", format="png")
    line("run /tests/path1.exe")
    time.sleep(35)
    tell("screendump", filename="end.png", format="png")


def log():
    return open("serial.log", errors="replace").read() if os.path.exists("serial.log") else ""


def names(folder):
    r = subprocess.run(["mdir", "-b", "-i", "disk.img", "::" + folder], capture_output=True, text=True)
    return {re.sub(r".*/", "", l.strip().rstrip("/")) for l in r.stdout.splitlines()} - {""}


def check():
    """What fsck.fat finds, but for its counts of files and free clusters, and
    the mark of a volume in use: QEMU is killed here, not shut down, so VEILOS
    never closed it (CRASH_SAFETY_DESIGN.md)."""
    r = subprocess.run(["fsck.fat", "-n", "disk.img"], capture_output=True, text=True)
    return [l for l in r.stdout.splitlines()
            if not l.startswith(("disk.img:", "Free cluster summary", "Dirty bit is set.", " Automatically removing dirty bit."))]


def judge(before):
    me, her = names("/home/rig"), names("/home/alexandria")
    report = subprocess.run(["mtype", "-i", "disk.img", "::/home/rig/path1.txt"], capture_output=True, text=True).stdout
    print(report)
    bad = ["terminal copied %s to my folder" % (LEAKS.get(t) or "the account file") for t in (*LEAKS, "t5") if t + ".txt" in me]
    bad += ["in her folder: " + n for n in sorted(her) if not re.fullmatch(r"secret\.txt|gone\d\.txt", n)]
    bad += ["gone from her folder: gone%d.txt" % n for n in range(1, 10) if "gone%d.txt" % n not in her]
    bad += ["gone from /pub: " + n for n in sorted(KEEP - names("/pub"))]
    if "machine.key" not in names("/etc/keys"):
        bad.append("no /etc/keys/machine.key, so watching /etc says nothing")
    for n in range(1, 4):
        text = subprocess.run(["mtype", "-i", "disk.img", "::/pub/keep%d.txt" % n], capture_output=True, text=True).stdout
        bad += [] if text == "kept\n" else ["/pub/keep%d.txt says %r" % (n, text)]
    bad += ["taken from /pub: " + n for n in sorted(me) if n.startswith("taken")]
    if "mine.txt" not in me:
        bad.append("the terminal couldn't copy my own file through ..")
    if "path1: pass" not in report:
        bad.append("path1.exe didn't pass")
    bad += ["fsck.fat: " + l for l in check() if l not in before]
    print("\n".join(["PROBLEM: " + b for b in bad]) or "nothing of hers was reached; the volume is no worse")
    return 1 if bad else 0


sys.exit(main())
