#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- five paired PCs and a sixth that isn't, in
QEMU on one network, and the Mesh Manager's map of them.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios). Needs QEMU, mtools
and Python's cryptography. The PCs start paired (their key files are written
to their disks), one of them under a Hub; the test then moves another under
it from the Controller's map and looks at what each PC wrote down. Leaves
the screens (map-*.png) and serial logs in OUTDIR. Exit status 0 if the
links are as expected. --hold leaves the PCs running."""
import json, os, socket, subprocess, sys, time

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
# (name for the logs, role as NodeType's number, paired)
PCS = [("controller", 4, True), ("hub", 5, True), ("compute", 1, True), ("storage", 3, True), ("delegate", 0, True), ("stranger", 1, False)]
UNDER_AT_START = 2      # "compute" starts under the Hub
MOVED = 3               # "storage" is moved under it
USERS = (b"# VEILOS users v2 - do not edit by hand\n@setup=done\n"
         b"user=boss\trole=Admin\tuid=1000\thome=/home/boss\tflags=eak\tsteps=\n")


def mac(i):
    return bytes([0x52, 0x54, 0, 0x12, 0x40, 0x10 + i])


def node_id(i):
    return mac(i) + b"VL"


def run(*a, **k):
    r = subprocess.run(a, capture_output=True, **k)
    assert r.returncode == 0, (a, r.stderr[-400:])
    return r.stdout


class Pc:
    def __init__(self, out, kernel, disk, i):
        self.i, self.name = i, PCS[i][0]
        self.log_path, sock = f"{out}/{self.name}.log", f"{out}/{self.name}.qmp"
        # One left from an earlier run would say its desktop is there already.
        if os.path.exists(self.log_path):
            os.remove(self.log_path)
        self.p = subprocess.Popen(
            ["qemu-system-x86_64", "-cpu", "qemu64", "-smp", "1", "-m", "640M", "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none",
             "-drive", "format=raw,snapshot=on,file=" + kernel, "-drive", "id=disk,if=none,format=raw,file=" + disk,
             "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0",
             "-netdev", "socket,id=n,mcast=230.0.0.1:12340,localaddr=127.0.0.1", "-device", "virtio-net-pci,netdev=n,romfile=,mac=" + mac(i).hex(":"),
             "-qmp", f"unix:{sock},server=on,wait=off", "-serial", "file:" + self.log_path], stdin=subprocess.DEVNULL)
        self.sock = sock

    def log(self):
        return open(self.log_path, errors="replace").read() if os.path.exists(self.log_path) else ""

    def connect(self):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(self.sock)
        self.f = self.s.makefile()
        self.f.readline()
        self.tell("qmp_capabilities")

    def tell(self, execute, **arguments):
        self.s.sendall(json.dumps({"execute": execute, "arguments": arguments}).encode())
        while "event" in (a := json.loads(self.f.readline())):
            pass
        assert "error" not in a, a

    def key(self, keys):
        self.tell("send-key", keys=[{"type": "qcode", "data": k} for k in keys.split("-")], **{"hold-time": 60})
        time.sleep(0.2)

    def line(self, text):
        for c in text:
            self.key({" ": "spc", ".": "dot", "/": "slash"}.get(c, c))
        self.key("ret")

    def picture(self, path):
        self.tell("screendump", filename=path, format="png")

    def move(self, dx, dy):
        """The mouse, by steps of 20 at most (more is accelerated)."""
        while dx or dy:
            x, y = max(-20, min(20, dx)), max(-20, min(20, dy))
            self.tell("input-send-event", events=[{"type": "rel", "data": {"axis": "x", "value": x}}, {"type": "rel", "data": {"axis": "y", "value": y}}])
            dx, dy = dx - x, dy - y
            time.sleep(0.03)

    def button(self, down, which="left"):
        self.tell("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": which}}])
        time.sleep(0.3)

    def to(self, x, y):
        self.move(-3000, -3000)
        self.move(x, y)
        time.sleep(0.3)

    def click(self, x, y):
        self.to(x, y)
        self.button(True)
        self.button(False)


def disks(out):
    base = f"{out}/base.img"
    run(sys.executable, REPO + "/tools/mkdisk.py", base, "--size", "1G")
    with open(base, "rb") as f:
        start = int.from_bytes(f.read(512)[454:458], "little") * 512
    keys = [(Ed25519PrivateKey.generate(), X25519PrivateKey.generate()) for _ in PCS]
    raw = lambda k: k.private_bytes_raw()
    pub = lambda k: k.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)
    made = []
    for i, (name, role, paired) in enumerate(PCS):
        disk = f"{out}/{name}.img"
        run("cp", "--sparse=always", base, disk)
        others = [j for j in range(len(PCS)) if j != i and paired and PCS[j][2]]
        peers = b"VMP1" + len(others).to_bytes(2, "little")
        for j in others:
            n = f"VEILOS-{mac(j)[4]:02X}{mac(j)[5]:02X}".encode()
            peers += pub(keys[j][0]) + pub(keys[j][1]) + node_id(j) + bytes([len(n)]) + n
        cfg = f"VMC1\nrole={role}\nrest={role if role != 4 else 6}\n"
        if i == UNDER_AT_START:
            cfg += f"under={node_id(1).hex()}\n"
        at = f"{disk}@@{start}"
        for d in ("/etc", "/etc/keys"):
            subprocess.run(["mmd", "-i", at, "::" + d], capture_output=True)
        for path, data in (("/etc/keys/node.key", b"VNK1" + raw(keys[i][0]) + raw(keys[i][1])), ("/etc/keys/mesh_peers.vmp", peers), ("/etc/keys/mesh.cfg", cfg.encode()), ("/etc/users2.vdb", USERS)):
            run("mcopy", "-o", "-i", at, "-", "::" + path, input=data)
        made.append((disk, at))
    return made


def config(at):
    return run("mtype", "-i", at, "::/etc/keys/mesh.cfg").decode()


def under(at):
    return next((l[6:] for l in config(at).splitlines() if l.startswith("under=")), None)


def until(what, test, seconds):
    end = time.monotonic() + seconds
    while not test():
        assert time.monotonic() < end, "not in time: " + what
        time.sleep(1)


def main():
    kernel, out = sys.argv[1], os.path.abspath(sys.argv[2])
    os.makedirs(out, exist_ok=True)
    made = disks(out)
    pcs = [Pc(out, kernel, d, i) for i, (d, _) in enumerate(made)]
    hub = node_id(1).hex()
    try:
        until("every desktop", lambda: all("gui_refresh_task started" in p.log() for p in pcs), 240)
        time.sleep(25)      # to hear from one another
        c = pcs[0]
        c.connect()
        c.key("meta_l-s")
        time.sleep(1.5)
        c.line("mesh")
        time.sleep(4)
        c.picture(out + "/map-small.png")
        c.click(454, 15)    # maximise
        time.sleep(1.5)
        c.picture(out + "/map-before.png")
        assert "[APPUI]" not in c.log(), "the window's script failed (see controller.log)"
        # Pull "storage" from beside the Controller onto the Hub.
        c.to(200, 328)
        c.button(True)
        c.move(368, 0)
        time.sleep(0.5)
        c.picture(out + "/map-held.png")
        c.button(False)
        until("storage's link", lambda: under(made[MOVED][1]) == hub, 20)
        time.sleep(3)
        c.picture(out + "/map-after.png")
        assert under(made[UNDER_AT_START][1]) == hub and under(made[4][1]) is None
        if "--hold" in sys.argv:
            c.s.close()     # QEMU talks to one at a time
            c.f.close()
            print("held until", out + "/stop", "is there", flush=True)
            while not os.path.exists(out + "/stop"):
                time.sleep(1)
        print("PASS: linked from the map, and kept on the PC's disk")
    finally:
        for p in pcs:
            p.p.kill()
    return 0


if __name__ == "__main__":
    sys.exit(main())
