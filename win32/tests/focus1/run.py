#!/usr/bin/env python3
"""run.py KERNEL.img [OUTDIR] -- type to focus1.exe's windows in QEMU, and
see which of them got each letter.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios). Needs QEMU, mtools
and dosfstools. Exit status 0 if a window that isn't shown never had the
keyboard, and one that's then shown did.
"""
import json, os, re, socket, subprocess, sys, tempfile, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
ACCOUNTS = ("# VEILOS users v2 - do not edit by hand\n@setup=done\n"
            "user=rig\trole=Standard\tuid=1000\thome=/home/rig\tflags=eak\tsteps=\n")
KEYS = {" ": "spc", ".": "dot", "/": "slash"}


def log():
    return open("serial.log", errors="replace").read() if os.path.exists("serial.log") else ""


def wait(sign, seconds):
    end = time.monotonic() + seconds
    while sign not in log():
        if time.monotonic() > end or "KERNEL PANIC" in log():
            sys.exit("no sign of '%s': see %s" % (sign, os.path.abspath("serial.log")))
        time.sleep(0.3)


def drive():
    wait("gui_refresh_task started", 300)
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
        time.sleep(0.15)

    def line(text):
        for c in text:
            key(KEYS.get(c, c))
        key("ret")

    tell("qmp_capabilities")
    key("meta_l-s")
    time.sleep(2)
    line("terminal")
    time.sleep(4)
    line("run /tests/focus1.exe")
    wait("focus1: second hidden", 60)
    time.sleep(2)
    key("a")
    time.sleep(1)
    tell("screendump", filename="hidden.png", format="png")
    wait("focus1: second shown", 60)
    time.sleep(1)
    key("b")
    time.sleep(1)
    tell("screendump", filename="shown.png", format="png")
    key("z")
    time.sleep(2)
    key("y")
    time.sleep(2)
    tell("screendump", filename="ended.png", format="png")


def main():
    kernel = os.path.abspath(sys.argv[1])
    out = os.path.abspath(sys.argv[2]) if len(sys.argv) > 2 else tempfile.mkdtemp()
    os.makedirs(out, exist_ok=True)
    os.chdir(out)
    for f in ("qmp", "serial.log"):
        if os.path.exists(f):
            os.remove(f)
    open("users2.vdb", "w", newline="\n").write(ACCOUNTS)
    subprocess.run([sys.executable, os.path.join(REPO, "tools/mkdisk.py"), "disk.img", "--size", "1G", "--add", "users2.vdb=/etc/users2.vdb",
                    "--add", os.path.join(REPO, "storage/tests/focus1.exe") + "=/tests/focus1.exe"], check=True, stdout=subprocess.DEVNULL)
    qemu = subprocess.Popen(
        ["qemu-system-x86_64", "-cpu", "qemu64", "-smp", "2", "-m", "1G", "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none",
         "-drive", "format=raw,snapshot=on,file=" + kernel, "-drive", "id=disk,if=none,format=raw,file=disk.img",
         "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0", "-qmp", "unix:qmp,server=on,wait=off", "-serial", "file:serial.log"],
        stdin=subprocess.DEVNULL)
    try:
        drive()
    finally:
        qemu.kill()
        qemu.wait()
    typed = re.findall(r"focus1: (\w+) typed (\w)", log())
    # The first is shown and has the keyboard; then the second is; and once
    # that has ended (z), the first has it again.
    want = [("first", "a"), ("second", "b"), ("second", "z"), ("first", "y")]
    print("\n".join("%s got %s" % t for t in typed))
    print("focus1: pass" if typed == want else "focus1: FAILED, it should be: " + ", ".join("%s got %s" % t for t in want))
    return typed != want


sys.exit(main())
