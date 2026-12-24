#!/usr/bin/env python3
"""run.py BOOTIMG [CASE...] [--work DIR] [--also "PROGRAM ARGS"]... [--secs N]

rev1 on VEILOS in QEMU against revsrv.py here, compared with expected.txt.
BOOTIMG is target/x86_64-unknown-none/debug/veilos-uefi.img, from
`tools/build.sh --uefi`; storage/ supplies the DLLs and programs. --also types
another command after it (its output is on the pictures).

UEFI, emulated CPU. Needs qemu-system-x86, ovmf, mtools, openssl, faketime."""
import argparse, json, os, re, shutil, socket, struct, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(HERE + "/../../..")
sys.path.insert(0, HERE)
sys.dont_write_bytecode = True
import revsrv

KEYS = {" ": "spc", ".": "dot", "/": "slash", "-": "minus", "\\": "backslash", ":": "shift-semicolon", "_": "shift-minus", ">": "shift-dot"}


class Pc:
    def __init__(self, work, disk):
        self.sock, self.log = work + "/qmp", work + "/serial.log"
        self.work = work
        self.p = subprocess.Popen(
            ["qemu-system-x86_64", "-cpu", "qemu64", "-smp", "4", "-m", "1G", "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none",
             "-drive", "if=pflash,format=raw,readonly=on,file=/usr/share/ovmf/OVMF.fd", "-drive", "id=disk,if=none,format=raw,file=" + disk,
             "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0,bootindex=0", "-netdev", "user,id=n", "-device", "virtio-net-pci,netdev=n,romfile=",
             "-qmp", "unix:%s,server=on,wait=off" % self.sock, "-serial", "file:" + self.log], stdin=subprocess.DEVNULL)
        self.f = None

    def text(self):
        return open(self.log, errors="replace").read() if os.path.exists(self.log) else ""

    def wait(self, what, seconds):
        end = time.monotonic() + seconds
        while not re.search(what, self.text()):
            if "KERNEL PANIC" in self.text() or time.monotonic() > end or self.p.poll() is not None:
                sys.exit("no %r: see %s" % (what, self.log))
            time.sleep(0.3)

    def tell(self, execute, **arguments):
        if not self.f:
            self.s = socket.socket(socket.AF_UNIX)
            self.s.connect(self.sock)
            self.f = self.s.makefile()
            self.f.readline()
            self.tell("qmp_capabilities")
        self.s.sendall(json.dumps({"execute": execute, "arguments": arguments}).encode())
        while "event" in (a := json.loads(self.f.readline())):
            pass
        assert "error" not in a, a

    def key(self, keys):
        self.tell("send-key", keys=[{"type": "qcode", "data": k} for k in keys.split("-")], **{"hold-time": 40})
        time.sleep(0.12)

    def line(self, text):
        for c in text:
            self.key("shift-" + c.lower() if c.isupper() else KEYS.get(c, c))
        self.key("ret")

    def picture(self, name):
        self.tell("screendump", filename="%s/%s.png" % (self.work, name), format="png")
        time.sleep(0.5)


def volume(disk):
    """Where the VEILOS volume starts: the last GPT partition."""
    with open(disk, "rb") as f:
        f.seek(1024)
        t = f.read(128 * 128)
    return max(struct.unpack_from("<Q", t, i * 128 + 32)[0] for i in range(128) if any(t[i * 128:i * 128 + 16])) * 512


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("boot")
    ap.add_argument("case", nargs="*")
    ap.add_argument("--work", default="/tmp/rev1")
    ap.add_argument("--also", action="append", default=[])
    ap.add_argument("--until", help="also wait for this (a regular expression) on the serial log")
    ap.add_argument("--secs", type=int, default=600)
    a = ap.parse_args()
    shutil.rmtree(a.work, ignore_errors=True)
    os.makedirs(a.work)
    ca, servers = revsrv.start(a.work + "/ca")
    disk = a.work + "/disk.img"
    with open(a.work + "/users2.vdb", "w", newline="\n") as f:
        f.write("# VEILOS users v2 - do not edit by hand\n@setup=done\nuser=rig\trole=Admin\tuid=1000\thome=/home/rig\tflags=eak\tsteps=\n")
    open(a.work + "/note.txt", "w").write("rig\n")
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--boot", a.boot, "--add", a.work + "/ca/ca.der=/system/certs/rev-ca.der",
                    "--add", a.work + "/users2.vdb=/etc/users2.vdb", "--add", a.work + "/note.txt=/home/rig/note.txt"], check=True, stdout=subprocess.DEVNULL)
    at = volume(disk)
    pc = Pc(a.work, disk)

    def out():
        r = subprocess.run(["mtype", "-i", "%s@@%d" % (disk, at), "::/home/rig/rev1.out"], capture_output=True)
        return r.stdout.decode(errors="replace").replace("\r", "")
    try:
        pc.wait("gui_refresh_task started", 150)
        time.sleep(12)
        pc.key("meta_l-s")
        time.sleep(2)
        pc.line("terminal")
        time.sleep(4)
        pc.line("run /tests/rev1.exe 10.0.2.2 C:\\home\\rig\\rev1.out " + " ".join(a.case))
        end = time.monotonic() + a.secs
        silent = False
        while not re.search("^done$", out(), re.M) and time.monotonic() < end and "KERNEL PANIC" not in pc.text():
            # While it waits for the server that never answers, the desktop
            # must still work: open the start menu, and close it.
            if not silent and "silent cached-only" in out() and "silent chain:" not in out():
                silent = True
                pc.picture("before-menu")
                pc.key("meta_l-s")
                time.sleep(2)
                pc.picture("menu-during-fetch")
                pc.key("esc")
            time.sleep(2)
        pc.picture("rev1")
        if a.until:
            pc.wait(a.until, a.secs)
        for i, c in enumerate(a.also):
            pc.line(c)
            time.sleep(25)
            pc.picture("also%d" % i)
    finally:
        got = out()
        pc.p.kill()
        pc.p.wait()
        for p in servers:
            p.kill()
    open(a.work + "/got.txt", "w").write(got)
    expected = open(HERE + "/expected.txt").read().splitlines() if os.path.exists(HERE + "/expected.txt") else []
    if a.case:
        expected = [l for l in expected if l.split(" ")[0] in (*a.case, "done")]
    lines = got.splitlines()
    wrong = [(e, g) for e, g in zip(expected, lines) if e != g]
    for e, g in wrong:
        print("expected: %s\n     got: %s" % (e, g))
    ok = not wrong and len(expected) == len(lines) and expected != []
    print("%s: %d lines, %d expected, %d differ; %d requests to the CA; %s" % ("ok" if ok else "FAILED", len(lines), len(expected), len(wrong), len(ca.log), a.work + "/got.txt"))
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
