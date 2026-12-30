#!/usr/bin/env python3
"""run.py BUILDS SCENARIO... [--work DIR] -- online updates in QEMU, against an
HTTPS server on this machine. BUILDS is what build.sh made.

  good      servers that can't be trusted, wrong and tampered files refused;
            a download resumed after dropped connections and after a power cut;
            then the update: data kept, and still there after another restart
  panics    the new build crashes when it is tried
  dead      the new kernel dies in its first instructions
  hangs     the new kernel stops in its first instructions (and is reset)
  stalls    the new build stops once it has started (it gets five minutes)
  early     shut down before the new build proved itself: it gets another try
  copy      INSTALL from an updated system, and the copy started by itself
  dropped   the PC is reset just after the new build's desktop came up
  f8        F8 at the start that would install it, and at the new build's first
  disk      UPDATE <disk> onto a disk that was updated online before
  cuts      the power goes at random moments while the update is put in place
  signed    an installed VEILOS with no key takes the first signed release and is
            updated; from then on unsigned, altered, wrongly signed and
            expired ones are refused, and the next signed one is installed
  tests     test builds: not offered to who didn't ask, taken unsigned by who
            did, one put on top of another, and the way out to a signed release
  back      back from a test build: asked for, from the recovery screen, and by
            itself when its kernel hangs or is gone
  backcuts  the power goes at random moments while a test build is taken back
  testcopy  INSTALL from a test build, and the copy started by itself
  github    the real release, from GitHub, as an installed VEILOS gets it (needs
            the internet without a proxy between: CI has it)
  full      no room to download; and the disk filled once it was ready
  settings  test builds turned on, one got and taken back again, with Settings'
            buttons (pictures to look at)

UEFI (OVMF), emulated CPU. Needs qemu-system-x86, ovmf, mtools, dosfstools and
openssl. The PC's firmware can't reach GitHub here: only this server is tested.
"""
import argparse
import hashlib
import http.server
import json
import os
import random
import re
import shutil
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
OVMF = "/usr/share/ovmf/OVMF.fd"
OLD, NEW = ("aaaaaaa", 1700000000, "2023-11-14"), ("bbbbbbb", 1800000000, "2027-01-15")
SIGNED2 = ("eeeeeee", 1900000000, "2030-03-17")
TEST1, TEST2 = ("fffffff", 1850000000, "2028-08-16"), ("9999999", 1860000000, "2028-12-09")
PANICS, STALLS = ("ccccccc", 1800000000, "2027-01-15"), ("ddddddd", 1800000000, "2027-01-15")
KEYS = {" ": "spc", ".": "dot", "/": "slash", "-": "minus"}
ACCOUNTS = ("/etc/users2.vdb", "/etc/users2.bak", "/etc/owners.vdb", "/etc/owners.bak")
MARK = b"kept by the update test\n"


class Bad(Exception):
    pass


def sh(*a):
    r = subprocess.run(a, capture_output=True)
    if r.returncode:
        raise Bad("%s: %s" % (a[0], r.stderr.decode(errors="replace")))
    return r.stdout


# -----| the server |-----

def crl_server(files):
    """Plain HTTP, for the CA's list of revoked certificates: its port."""
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            data = files.get(self.path[1:])
            self.send_response(200 if data else 404)
            self.send_header("Content-Length", str(len(data or b"")))
            self.end_headers()
            self.wfile.write(data or b"")

        def log_message(self, *a):
            pass
    s = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return s.server_port


def certificates(d):
    """A CA the guest trusts and one it doesn't; servers for each case."""
    lists = {}
    crl = "URI:http://10.0.2.2:%d/" % crl_server(lists)
    os.makedirs(d, exist_ok=True)
    p = lambda n: os.path.join(d, n)
    for ca, alg in (("ca", ["ec", "-pkeyopt", "ec_paramgen_curve:P-384"]), ("other", ["rsa:2048"])):
        sh("openssl", "req", "-x509", "-newkey", *alg, "-nodes", "-keyout", p(ca + ".key"), "-out", p(ca + ".pem"), "-days", "3650",
           "-subj", "/CN=VEILOS update test " + ca, "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign,cRLSign")
    sh("openssl", "x509", "-in", p("ca.pem"), "-outform", "DER", "-out", p("ca.der"))
    # Only `openssl ca` takes dates (before OpenSSL 3.4), and makes lists.
    with open(p("ca.cnf"), "w") as f:
        f.write("[ca]\ndefault_ca=c\n[c]\nnew_certs_dir=%s\ndatabase=%s\nrand_serial=yes\ndefault_md=sha256\npolicy=y\nunique_subject=no\n"
                "crlnumber=%s\ncrl_extensions=e\n[y]\ncommonName=supplied\n[e]\nauthorityKeyIdentifier=keyid:always\n" % (d, p("index"), p("crlnumber")))
    open(p("index"), "w").close()
    open(p("crlnumber"), "w").write("01\n")
    ca_tool = ("openssl", "ca", "-batch", "-notext", "-config", p("ca.cnf"), "-cert", p("ca.pem"), "-keyfile", p("ca.key"))
    # "ok" is on nobody's list, "ok-rsa" names no list, "no-answer" one that
    # isn't there.
    for name, ca, alt, dates, alg in (
            ("revoked", "ca", "IP:10.0.2.2", [], ["rsa:2048"]),
            ("no-answer", "ca", "IP:10.0.2.2", [], ["rsa:2048"]),
            ("ok", "ca", "IP:10.0.2.2", [], ["ec", "-pkeyopt", "ec_paramgen_curve:P-256"]),
            ("ok-rsa", "ca", "IP:10.0.2.2", [], ["rsa:3072"]),
            ("untrusted", "other", "IP:10.0.2.2", [], ["rsa:2048"]),
            ("wrong-name", "ca", "DNS:github.com", [], ["rsa:2048"]),
            ("expired", "ca", "IP:10.0.2.2", ["-startdate", "20200101000000Z", "-enddate", "20210101000000Z"], ["rsa:2048"])):
        sh("openssl", "req", "-newkey", *alg, "-nodes", "-keyout", p(name + ".key"), "-out", p("csr"), "-subj", "/CN=10.0.2.2")
        with open(p("ext"), "w") as f:
            f.write("subjectAltName=%s\nbasicConstraints=CA:FALSE\n" % alt)
            if name in ("ok", "revoked", "no-answer"):
                f.write("crlDistributionPoints=%s%s\n" % (crl, "gone.crl" if name == "no-answer" else "ca.crl"))
        if dates:
            sh(*ca_tool, "-in", p("csr"), "-out", p("crt"), "-extfile", p("ext"), *dates)
        else:
            sh("openssl", "x509", "-req", "-in", p("csr"), "-CA", p(ca + ".pem"), "-CAkey", p(ca + ".key"), "-out", p("crt"), "-extfile", p("ext"), "-days", "300")
        with open(p(name + ".pem"), "wb") as f:
            f.write(open(p("crt"), "rb").read() + open(p(ca + ".pem"), "rb").read())
    sh(*ca_tool, "-revoke", p("revoked.pem"))
    sh(*ca_tool, "-gencrl", "-crldays", "30", "-out", p("crl.pem"))
    lists["ca.crl"] = sh("openssl", "crl", "-in", p("crl.pem"), "-outform", "DER")


class Server:
    """/latest/NAME redirects to /files/NAME, as GitHub does to another host."""

    def __init__(self, certs):
        self.files, self.cert = {}, "ok"
        self.drop_every = 0  # cut the connection after this many bytes of a body
        self.rate = 0        # bytes a second
        self.plain = False   # redirect to http
        self.log = []
        contexts = {}
        for n in ("ok", "ok-rsa", "untrusted", "wrong-name", "expired", "revoked", "no-answer"):
            c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            c.load_cert_chain(os.path.join(certs, n + ".pem"), os.path.join(certs, n + ".key"))
            contexts[n] = c
        me = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def setup(self):
                self.request = contexts[me.cert].wrap_socket(self.request, server_side=True)
                super().setup()

            def log_message(self, *a):
                pass

            def do_GET(self):
                me.log.append((self.path, self.headers.get("Range")))
                self.close_connection = True
                if self.path.startswith("/latest/"):
                    to = "/files/" + self.path[8:]
                    self.send_response(302)
                    self.send_header("Location", ("http://10.0.2.2:%d" % me.port if me.plain else "") + to)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                data = me.files.get(self.path[7:])
                if data is None:
                    self.send_error(404)
                    return
                start = 0
                if r := re.fullmatch(r"bytes=(\d+)-", self.headers.get("Range") or ""):
                    start = int(r[1])
                    self.send_response(206)
                    self.send_header("Content-Range", "bytes %d-%d/%d" % (start, len(data) - 1, len(data)))
                else:
                    self.send_response(200)
                self.send_header("Content-Length", str(len(data) - start))
                self.end_headers()
                sent = 0
                while start + sent < len(data):
                    if me.drop_every and sent >= me.drop_every:
                        self.connection.unwrap = None
                        self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                        socket.socket(fileno=self.connection.detach()).close()
                        return
                    part = data[start + sent:start + sent + 65536]
                    self.wfile.write(part)
                    sent += len(part)
                    if me.rate:
                        time.sleep(len(part) / me.rate)

        class Http(http.server.ThreadingHTTPServer):
            daemon_threads = True

            def handle_error(self, *a):
                pass

        self.http = Http(("127.0.0.1", 0), Handler)
        self.port = self.http.server_port
        threading.Thread(target=self.http.serve_forever, daemon=True).start()


# -----| the disk |-----

class Disk:
    def __init__(self, path):
        self.path = path
        with open(path, "rb") as f:
            f.seek(1024)
            table = f.read(128 * 128)
        parts = [struct.unpack_from("<QQ", table, i * 128 + 32) for i in range(128) if any(table[i * 128:i * 128 + 16])]
        self.at = max(parts)[0] * 512

    def image(self):
        return "%s@@%d" % (self.path, self.at)

    def read(self, name):
        r = subprocess.run(["mtype", "-i", self.image(), "::" + name], capture_output=True)
        return r.stdout if r.returncode == 0 else None

    def names(self, folder):
        r = subprocess.run(["mdir", "-b", "-i", self.image(), "::" + folder], capture_output=True, text=True)
        return {re.sub(r".*/", "", l.strip().rstrip("/")) for l in r.stdout.splitlines()} - {""}

    def fsck(self):
        part = self.path + ".part"
        with open(self.path, "rb") as f, open(part, "wb") as o:
            f.seek(self.at)
            shutil.copyfileobj(f, o, 1 << 22)
        r = subprocess.run(["fsck.fat", "-n", part], capture_output=True, text=True)
        os.remove(part)
        return [l for l in r.stdout.splitlines() if not l.startswith((part, "fsck.fat", "Free cluster summary", "Dirty bit is set.", " Automatically removing dirty bit."))]


# -----| the PC |-----

class Pc:
    def __init__(self, t, name, *more):
        self.t, self.log = t, os.path.join(t.work, name + ".log")
        self.sock = os.path.join(t.work, "qmp")
        for f in (self.sock, self.log):
            if os.path.exists(f):
                os.remove(f)
        self.p = subprocess.Popen(
            ["qemu-system-x86_64", "-cpu", "qemu64", "-smp", "2", "-m", "1G", "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none",
             "-drive", "if=pflash,format=raw,readonly=on,file=" + OVMF, "-drive", "id=disk,if=none,format=raw,file=" + t.disk.path,
             "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0,bootindex=0", "-netdev", "user,id=n", "-device", "virtio-net-pci,netdev=n,romfile=",
             "-qmp", "unix:%s,server=on,wait=off" % self.sock, "-serial", "file:" + self.log, *more], stdin=subprocess.DEVNULL)
        self.f = None

    def text(self):
        return open(self.log, errors="replace").read() if os.path.exists(self.log) else ""

    def wait(self, what, seconds=150, after=0, ok_panic=False):
        """Until `what` (a regular expression) is in the log after `after`:
        where it ends."""
        end = time.monotonic() + seconds
        while True:
            t = self.text()
            if m := re.search(what, t[after:]):
                return after + m.end()
            if "KERNEL PANIC" in t[after:] and not ok_panic:
                raise Bad("a panic instead of %r: %s" % (what, self.log))
            if time.monotonic() > end:
                raise Bad("no %r in %d s: %s" % (what, seconds, self.log))
            time.sleep(0.2)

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

    def move(self, dx, dy):
        """The PS/2 mouse, in steps small enough that none is cut short."""
        while dx or dy:
            sx, sy = max(-20, min(20, dx)), max(-20, min(20, dy))
            self.tell("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in (("x", sx), ("y", sy))])
            dx, dy = dx - sx, dy - sy
            time.sleep(0.05)
        time.sleep(0.3)

    def press(self):
        for down in (True, False):
            self.tell("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": "left"}}])
            time.sleep(0.3)

    def picture(self, name):
        self.tell("screendump", filename=os.path.join(self.t.work, name + ".png"), format="png")

    def desktop(self, after=0):
        """Wait for the desktop (the account signs itself in)."""
        at = self.wait("gui_refresh_task started", after=after)
        time.sleep(12)
        return at

    def terminal(self):
        self.key("meta_l-s")
        time.sleep(2)
        self.line("terminal")
        time.sleep(4)

    def update(self, what, expect, seconds=120):
        """UPDATE `what`, and wait for what it says."""
        after = len(self.text())
        self.line("update " + what)
        return self.wait(expect, seconds, after)

    def cut(self):
        self.p.kill()
        self.p.wait()


# -----| scenarios |-----

class Test:
    def __init__(self, builds, work, certs):
        self.builds, self.work = builds, work
        shutil.rmtree(work, ignore_errors=True)
        os.makedirs(work)
        self.server = Server(certs)
        self.storage = {"old": os.path.join(REPO, "storage"), "new": os.path.join(work, "storage")}
        new = self.storage["new"]
        shutil.copytree(self.storage["old"], new)
        # What the new build changes: a file added, one replaced, many large
        # ones (a byte past a font's end changes nothing it shows), and a
        # setting that only a system without it gets.
        os.makedirs(new + "/system/update-test")
        open(new + "/system/update-test/added.txt", "wb").write(b"new\n")
        open(new + "/LARGE.TXT", "ab").write(b"the new build's\n")
        for folder, _, names in os.walk(new + "/FONTS"):
            for n in names:
                open(os.path.join(folder, n), "ab").write(b"\0")
        os.makedirs(new + "/etc", exist_ok=True)
        open(new + "/etc/update-test.txt", "wb").write(b"the build's\n")
        open(new + "/config.vsh", "ab").write(b"\n// the new build's\n")
        # A package must never bring accounts, whatever it holds.
        for n in ACCOUNTS:
            open(new + n, "wb").write(b"from the package\n")
        conf = os.path.join(work, "update.conf")
        open(conf, "w").write("server=https://10.0.2.2:%d/latest/\nca=/etc/update-ca.der\n" % self.server.port)
        users = os.path.join(work, "users2.vdb")
        open(users, "w", newline="\n").write("# VEILOS users v2 - do not edit by hand\n@setup=done\nuser=rig\trole=Admin\tuid=1000\thome=/home/rig\tflags=eak\tsteps=\n")
        mine = os.path.join(work, "mine.txt")
        open(mine, "wb").write(MARK)
        self.adds = [mine + "=/home/rig/mine.txt", mine + "=/etc/update-test.txt", conf + "=/etc/update.conf",
                     os.path.join(certs, "ca.der") + "=/etc/update-ca.der", users + "=/etc/users2.vdb"]

    def install(self, size="512M", adds=(), build="old"):
        path = os.path.join(self.work, "disk.img")
        subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", path, "--size", size, "--boot", os.path.join(self.builds, build, "veilos-uefi.img")]
                       + [a for s in (*self.adds, *adds) for a in ("--add", s)], check=True, stdout=subprocess.DEVNULL)
        self.disk = Disk(path)
        self.base_fsck = self.disk.fsck()

    def release(self, who=NEW, build="new", kernel=None, test=False):
        """Put it on the server; a `test` build in test/, beside the release."""
        out = os.path.join(self.work, "release")
        shutil.rmtree(out, ignore_errors=True)
        b = os.path.join(self.builds, build)
        subprocess.run([sys.executable, REPO + "/tools/mkupdate.py", out, "--kernel", kernel or b + "/VEIL-OS.boot", "--loader", b + "/loader.efi", "--commit", who[0],
                        "--built", str(who[1]), "--date", who[2], "--storage", self.storage["new"]]
                       + ["--test"] * test, check=True)
        if test:
            self.server.files.update({"test/" + n: open(os.path.join(out, n), "rb").read() for n in os.listdir(out)})
            return
        self.server.files = {n: open(os.path.join(out, n), "rb").read() for n in os.listdir(out)}
        self.package = "VEILOS-update-%s.zip" % who[0]

    # Keys: build.sh's root key, and release keys made here.
    def key(self, name, root=None, days=365):
        """A release key `name`, approved by `root` (else the test's)."""
        k = lambda n: os.path.join(self.work, name + n)
        tool = [sys.executable, REPO + "/tools/release_key.py"]
        if root:
            sh(*tool, "root", k(".root.pem"), "--root-key", k(".root"))
            pem, pub = k(".root.pem"), k(".root")
        else:
            pem, pub = os.path.join(self.builds, "keys/root.pem"), os.path.join(self.builds, "keys/root.txt")
        sh(*tool, "release", pem, k(".pem"), "--days=%d" % days, "--approval", k(".approval"), "--root-key", pub)

    def sign(self, key, manifest):
        """`manifest`'s signature, as CI makes it."""
        path = os.path.join(self.work, "sign", "VEILOS-update.txt")
        os.makedirs(os.path.dirname(path), exist_ok=True)
        open(path, "wb").write(manifest)
        k = os.path.join(self.work, key)
        subprocess.run([sys.executable, REPO + "/tools/release_key.py", "sign", path, "--approval", k + ".approval"], check=True,
                       stdout=subprocess.DEVNULL, env={**os.environ, "VEILOS_RELEASE_KEY": open(k + ".pem").read()})
        return open(path[:-4] + ".sig", "rb").read()

    def judge(self, new, slot=NEW[0], kept=None):
        """Is the disk wholly the new system, or wholly the old one, the
        people's files as they were and nothing left over? `kept`: what a
        test build keeps, in /var/update and /boot."""
        bad, d = [], self.disk
        have = self.storage["new" if new else "old"]
        for folder, _, names in os.walk(self.storage["new"]):
            for n in names:
                rel = os.path.relpath(os.path.join(folder, n), self.storage["new"])
                if "/" + rel in ACCOUNTS:
                    if b"from the package" in (d.read("/" + rel) or b""):
                        bad.append("the package's /%s was installed" % rel)
                    continue
                keep = rel.startswith(("etc", "config.vsh"))
                want = os.path.join(self.storage["old"] if keep else have, rel)
                want = open(want, "rb").read() if os.path.exists(want) else None
                if keep and rel != "config.vsh":
                    want = MARK
                if d.read("/" + rel) != want:
                    bad.append("/%s isn't the %s build's" % (rel, "new" if new else "old"))
        if b"user=rig" not in (d.read("/etc/users2.vdb") or b""):
            bad.append("the accounts are gone")
        if d.read("/home/rig/mine.txt") != MARK:
            bad.append("/home/rig/mine.txt changed")
        left = {re.sub(r"^previous\.[01]$", "previous", n) for n in d.names("/var/update")} - {"state.0", "state.1", "shipped"}
        if left != (kept[0] if kept else set()):
            bad.append("left in /var/update: %s" % left)
        slots = d.names("/boot")
        if slots != ({slot} if new else set()) | (kept[1] if kept else set()):
            bad.append("/boot has %s" % (slots or "nothing"))
        bad += ["fsck.fat: " + l for l in d.fsck() if l not in self.base_fsck]
        if bad:
            raise Bad("; ".join(bad[:6]))

    def ready(self, pc):
        """From a terminal: find it, get it, ask for it."""
        pc.update("check", "is available")
        pc.update("download", r"\[UPDATE\] VEILOS \w+ \(.*\) is ready", 300)
        pc.update("apply", "is installed when VEILOS next starts", 30)

    def restart(self, pc):
        after = len(pc.text())
        pc.line("reboot")
        return after

    # ---

    def good(self):
        s = self.server
        self.install()
        self.release()
        right = dict(s.files)
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        for cert, says in (("untrusted", "isn't from an authority"), ("wrong-name", "is for another server"), ("expired", "isn't valid at this PC's date"),
                           ("revoked", "has been revoked"), ("no-answer", "couldn't be found out")):
            s.cert = cert
            pc.update("check", "Failed: no safe connection.*" + says)
            print("  refused:", cert)
        s.cert, s.plain = "ok-rsa", True
        pc.update("check", "Failed: not an https address")
        s.plain = False
        print("  refused: a redirect to http")
        pc.update("check", "is available")
        print("  accepted: a certificate that names no list")
        s.cert = "ok"
        text = s.files["VEILOS-update.txt"]
        s.files["VEILOS-update.txt"] = text.replace(b"built=%d" % NEW[1], b"built=1600000000")
        pc.update("check", "is up to date")
        print("  not offered: an older build")
        s.files["VEILOS-update.txt"] = text
        pc.update("check", "is available")
        zip_ = bytearray(right[self.package])
        zip_[len(zip_) // 2] ^= 1
        s.files[self.package] = bytes(zip_)
        pc.update("download", "Failed: .*SHA-256 is wrong", 300)
        print("  refused: a tampered file (or a wrong hash: the two are the same to VEILOS)")
        s.files[self.package] = right[self.package][:-1000]
        pc.update("download", "Failed: the server's file is shorter", 300)
        print("  refused: a short file")
        # What came of the short file is a good beginning: thrown away here.
        pc.update("cancel", "thrown away", 60)
        s.files[self.package] = right[self.package]
        size = len(right[self.package])
        s.log.clear()
        s.drop_every, s.rate = size // 4, 4 << 20
        after = len(pc.text())
        pc.line("update download")
        pc.wait("connection dropped at [3-9]", 200, after)
        print("  dropped connections, resumed:", [r for p, r in s.log if p.startswith("/files/") and p.endswith(".zip")])
        time.sleep(1)
        pc.cut()
        s.drop_every = s.rate = 0
        s.log.clear()
        pc = Pc(self, "2")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        ranges = [r for p, r in s.log if p.startswith("/files/") and p.endswith(".zip")]
        if not ranges[0]:
            raise Bad("the download began again after the power cut")
        print("  resumed after a power cut:", ranges)
        after = self.restart(pc)
        after = pc.wait("restarting into bbbbbbb", 200, after)
        after = pc.wait("this is bbbbbbb from /boot/bbbbbbb", 200, after)
        pc.wait("VEILOS was updated from aaaaaaa to bbbbbbb", 200, after)
        time.sleep(5)
        pc.picture("updated")
        pc.terminal()
        after = self.restart(pc)
        after = pc.wait("/boot/bbbbbbb on disk .* holds the running kernel", 200, after)
        pc.desktop(after)
        pc.terminal()
        pc.update("check", "is up to date: bbbbbbb")
        pc.cut()
        self.judge(True)

    def signed(self):
        s, text, sig = self.server, "VEILOS-update.txt", "VEILOS-update.sig"
        self.key("right")
        self.key("stranger", root=True)
        self.key("expired", days=-1)
        # What is installed today: no key, so it can't tell, and takes it.
        self.install()
        self.release(NEW, "signed")
        s.files[sig] = self.sign("right", s.files[text])
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        after = pc.wait("VEILOS was updated from aaaaaaa to bbbbbbb", 400, self.restart(pc))
        time.sleep(5)
        print("  taken by a VEILOS from before signing: the first signed release")
        # From here on it has a key.
        self.release(SIGNED2, "signed2")
        right = s.files[text]
        good = self.sign("right", right)
        pc.terminal()
        cases = [("not signed", right, None, "Failed: the release isn't signed, and this VEILOS only takes signed ones"),
                 ("altered after signing", right.replace(b"date=2030", b"date=2031"), good, "Failed: .*it was changed after it was signed"),
                 ("signed with a stranger's key", right, self.sign("stranger", right), "Failed: .*didn't approve"),
                 ("signed with an expired key", right, self.sign("expired", right), "Failed: .*has expired"),
                 ("an earlier release's signature", right, self.sign("right", right.replace(b"eeeeeee", b"bbbbbbb")), "Failed: .*it was changed after it was signed")]
        for name, t, g, says in cases:
            s.files[text] = t
            s.files.pop(sig, None)
            if g:
                s.files[sig] = g
            pc.update("check", says)
            print("  refused:", name)
        s.files[text], s.files[sig] = right, good
        s.cert = "revoked"
        pc.update("check", "Failed: no safe connection.*has been revoked")
        print("  refused: a revoked certificate, signed or not")
        s.cert = "no-answer"
        pc.update("check", "eeeeeee .* is available")
        print("  accepted: signed, though nobody says whether the certificate was revoked")
        s.cert = "ok"
        zip_ = s.files[self.package]
        bad = bytearray(zip_)
        bad[len(bad) // 2] ^= 1
        s.files[self.package] = bytes(bad)
        pc.update("download", "Failed: .*SHA-256 is wrong", 300)
        print("  refused: a signed release's package, altered")
        s.files[self.package] = zip_
        self.ready(pc)
        after = pc.wait("VEILOS was updated from bbbbbbb to eeeeeee", 400, self.restart(pc))
        time.sleep(5)
        pc.picture("updated")
        pc.cut()
        self.judge(True, SIGNED2[0])

    def signed_release(self, who, build):
        """Beside whatever test build there is."""
        tests = {n: b for n, b in self.server.files.items() if n.startswith("test/")}
        self.release(who, build)
        self.server.files["VEILOS-update.sig"] = self.sign("right", self.server.files["VEILOS-update.txt"])
        self.server.files.update(tests)

    def on_test(self):
        """A signed VEILOS (bbbbbbb) that has gone to the first test build:
        its PC, at the desktop."""
        self.key("right")
        self.install(build="signed")
        self.release(TEST1, "test", test=True)
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        pc.update("test on", "Test builds are on")
        self.ready(pc)
        after = pc.wait("VEILOS was updated from bbbbbbb to fffffff", 400, self.restart(pc))
        pc.wait("you can go back to bbbbbbb", 10, after)
        time.sleep(5)
        return pc

    KEPT = {"previous", "old", "plan"}

    def tests(self):
        s, text = self.server, "VEILOS-update.txt"
        self.key("right")
        self.install(build="signed")
        self.release(TEST1, "test", test=True)
        test = dict(s.files)
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        s.log.clear()
        pc.update("check", r"\[UPDATE\] Failed: ")
        if any("/test/" in p for p, _ in s.log):
            raise Bad("it asked for test builds")
        s.files[text] = test["test/" + text]
        s.files["VEILOS-update.sig"] = self.sign("right", s.files[text])
        pc.update("check", "Failed: what is there is a test build, not a release")
        print("  not asked for: not offered, not even signed and in the release's place")
        pc.update("test on", "Test builds are on")
        s.files["test/" + text] = test["test/" + text].replace(b"channel=test\n", b"")
        pc.update("check", "Failed: what is there isn't a test build")
        del s.files["test/" + text]
        pc.update("check", "Failed: there is no test build to get just now")
        s.files["test/" + text] = test["test/" + text]
        s.cert = "no-answer"
        pc.update("check", "Failed: no safe connection.*couldn't be found out")
        s.cert = "ok"
        print("  refused: a release as a test build, and a server nobody vouches for")
        self.ready(pc)
        after = pc.wait("VEILOS was updated from bbbbbbb to fffffff", 400, self.restart(pc))
        time.sleep(5)
        pc.picture("on-test")
        pc.terminal()
        pc.update("check", "is up to date: fffffff")
        # The next test build, over it: one step back, not two.
        self.release(TEST2, "test2", test=True)
        self.ready(pc)
        after = self.restart(pc)
        pc.wait("VEILOS was updated from fffffff to 9999999", 400, after)
        time.sleep(5)
        pc.terminal()
        # And out of it, to a release that is older but signed.
        self.signed_release(NEW, "signed")
        pc.update("test off", "Test builds are off")
        sig = s.files.pop("VEILOS-update.sig")
        pc.update("check", "Failed: the release isn't signed")
        s.files["VEILOS-update.sig"] = sig
        pc.update("check", r"bbbbbbb .* is available: .*, which is newer")
        pc.cut()
        self.judge(True, TEST2[0], ({"previous", "2"}, {TEST1[0]}))
        print("  a second test build: the first is kept, and what was before it is gone")
        pc = Pc(self, "2")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        pc.wait("VEILOS was updated from 9999999 to bbbbbbb", 400, self.restart(pc))
        time.sleep(5)
        pc.cut()
        self.judge(True)

    def back(self):
        pc = self.on_test()
        pc.cut()
        self.judge(True, TEST1[0], (self.KEPT, set()))
        ready = os.path.join(self.work, "on-test.img")
        shutil.copyfile(self.disk.path, ready)
        kernel = "::/boot/fffffff/kernel-x86_64"

        def ended(pc, why, after=0):
            pc.wait("VEILOS went back from .*fffffff to bbbbbbb.*" + why, 400, after, ok_panic=True)
            pc.wait("build bbbbbbb: .* failures in a row: 0 starting, 0 after sign-in", 60, after)
            pc.wait("gui_refresh_task started", 200, after)
            time.sleep(12)
            pc.picture("back")
            pc.cut()
            self.judge(False)
        # Asked for; and first taken back, and it lasts more than one start.
        pc = Pc(self, "2")
        pc.desktop()
        pc.wait("a good start", 60)
        pc.terminal()
        pc.update("back", "goes back to bbbbbbb when it next starts")
        pc.update("cancel", "stays as it is")
        after = pc.wait("this is a test build; VEILOS bbbbbbb is kept", 200, self.restart(pc))
        pc.desktop(after)
        pc.terminal()
        pc.update("back", "goes back to bbbbbbb when it next starts")
        ended(pc, "as you asked", self.restart(pc))
        print("  asked for: back, and nothing left of it")
        # The recovery screen.
        shutil.copyfile(ready, self.disk.path)
        pc = Pc(self, "3")
        pc.wait("SSE enabled", 120)
        pc.key("f8")
        pc.wait("recovery screen: Key", 60)
        time.sleep(2)
        pc.key("9")
        time.sleep(1)
        pc.picture("recovery")
        after = len(pc.text())
        pc.key("ret")
        ended(pc, "as you asked", after)
        print("  from the recovery screen: back")
        # A kernel that hangs before it can say anything.
        shutil.copyfile(ready, self.disk.path)
        sh("mcopy", "-o", "-i", self.disk.image(), self.broken_kernel(b"\xeb\xfe", "test"), kernel)
        pc = Pc(self, "4")
        for _ in range(3):
            time.sleep(40)
            if "went back" in pc.text():
                raise Bad("it was given up too early")
            pc.tell("system_reset")
        ended(pc, "didn't get to a working desktop")
        print("  hung three times: back by itself")
        # And one that isn't there.
        shutil.copyfile(ready, self.disk.path)
        sh("mdel", "-i", self.disk.image(), kernel)
        ended(Pc(self, "5"), "couldn't load it")
        print("  its kernel gone: back at once")

    def backcuts(self, count=8):
        pc = self.on_test()
        pc.terminal()
        pc.update("back", "goes back to bbbbbbb when it next starts")
        after = self.restart(pc)
        pc.wait("SSE enabled", 200, after)
        pc.cut()
        ready = os.path.join(self.work, "ready.img")
        shutil.copyfile(self.disk.path, ready)
        cut = {"before": 0, "after": 0}
        for i in range(count):
            shutil.copyfile(ready, self.disk.path)
            for n in range(1 + i % 3):
                pc = Pc(self, "cut%d.%d" % (i, n))
                pc.wait("holds the running kernel", 200)
                time.sleep(random.uniform(0, 2.5))
                done = "went back from" in pc.text()
                pc.cut()
                cut["after" if done else "before"] += 1
                if done:
                    # Any more would be starts of the old build that failed,
                    # and the recovery screen's business.
                    break
            pc = Pc(self, "end%d" % i)
            pc.desktop()
            if "bbbbbbb: the last start" not in pc.text():
                raise Bad("another build runs: " + pc.log)
            pc.cut()
            self.judge(False)
        print("  every one ended whole; cut before and after it said so:", cut)

    def testcopy(self):
        self.on_test().cut()
        self.copied("fffffff", TEST1[0])

    def github(self):
        """No server of ours: /etc/update.conf is left out."""
        self.adds = [a for a in self.adds if "update.conf" not in a and "update-ca" not in a]
        self.install("1G")
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        at = pc.update("check", r"\[UPDATE\] VEILOS \w+ \(.*\) is available|\[UPDATE\] Failed: .*", 180)
        said = pc.text()[:at].splitlines()[-1]
        print("  GitHub's release:", said)
        if "Failed" in said:
            raise Bad(said)
        commit = re.search(r"VEILOS (\w+) \(", said)[1]
        at = pc.update("download", r"\[UPDATE\] VEILOS \w+ \(.*\) is ready|\[UPDATE\] Failed: .*", 600)
        if "Failed" in pc.text()[:at].splitlines()[-1]:
            raise Bad(pc.text()[:at].splitlines()[-1])
        pc.update("apply", "is installed when VEILOS next starts", 30)
        after = self.restart(pc)
        pc.wait("VEILOS was updated from aaaaaaa to " + commit, 500, after)
        time.sleep(5)
        pc.picture("updated")
        pc.cut()
        if self.disk.names("/boot") != {commit}:
            raise Bad("/boot has %s" % self.disk.names("/boot"))

    def fails(self, pc, after, why):
        """The new build has had its try: the old one is back, and isn't
        blamed for it (sys/recovery)."""
        after = self.is_back(pc, after, why)
        pc.picture("back")
        pc.cut()
        self.judge(False)

    def is_back(self, pc, after, why):
        after = pc.wait("VEILOS \\w+ wasn't installed: .*" + why, 400, after, ok_panic=True)
        pc.wait("build aaaaaaa: .* failures in a row: 0 starting, 0 after sign-in", 60, after)
        pc.wait("gui_refresh_task started", 200, after)
        time.sleep(12)
        if "recovery screen" in pc.text():
            raise Bad("the recovery screen came up: " + pc.log)
        return after

    def panics(self):
        self.install()
        self.release(PANICS, "panics")
        pc = Pc(self, "1")
        pc.desktop()
        # Three times: more than it takes to bring up the recovery screen.
        why = "didn't get to a working desktop"
        for _ in range(2):
            pc.terminal()
            self.ready(pc)
            self.is_back(pc, self.restart(pc), why)
        pc.terminal()
        self.ready(pc)
        self.fails(pc, self.restart(pc), why)

    def dropped(self):
        """The new build's desktop comes up, and the PC is reset at once."""
        self.install()
        self.release()
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        after = pc.wait("this is bbbbbbb from /boot/bbbbbbb", 200, self.restart(pc))
        pc.wait("gui_refresh_task started", 200, after)
        time.sleep(6)
        pc.tell("system_reset")
        self.fails(pc, after, "didn't get to a working desktop")

    def f8(self):
        """F8 at the start that would install it: the recovery screen, with
        nothing installed yet."""
        self.install()
        self.release()
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        after = pc.wait("SSE enabled", 120, self.restart(pc))
        pc.key("f8")
        pc.wait("F8 was pressed: installed at the next start instead", 60, after)
        pc.wait("recovery screen: Key", 30, after)
        time.sleep(2)
        pc.picture("recovery")
        pc.tell("system_reset")
        # And in the new build's own first start: turned off at the screen.
        after = pc.wait("this is bbbbbbb from /boot/bbbbbbb", 300, after)
        pc.key("f8")
        pc.wait("it gets another try", 60, after)
        pc.wait("recovery screen: Key", 100, after)
        time.sleep(2)
        pc.cut()
        pc = Pc(self, "2")
        pc.wait("VEILOS was updated from aaaaaaa to bbbbbbb", 400)
        time.sleep(5)
        pc.cut()
        self.judge(True)

    def disk(self):
        """UPDATE <disk>, onto a disk that was updated online before."""
        self.updated().cut()
        target, source = self.disk.path, os.path.join(self.work, "source.img")
        subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", source, "--size", "512M", "--boot", os.path.join(self.builds, "old/veilos-uefi.img"),
                        "--add", os.path.join(self.work, "users2.vdb") + "=/etc/users2.vdb"], check=True, stdout=subprocess.DEVNULL)
        self.disk = Disk(source)
        pc = Pc(self, "2", "-drive", "id=two,if=none,format=raw,file=" + target, "-device", "ide-hd,drive=two,bus=ahci.1")
        pc.desktop()
        pc.terminal()
        pc.line("update d1")
        pc.wait(r"\[INSTALL\] DONE: The VEILOS on", 400)
        pc.cut()
        self.disk = Disk(target)
        pc = Pc(self, "3")
        pc.wait("disk d0 partition 0 holds the running kernel")
        pc.wait("build aaaaaaa: .* failures in a row: 0 starting, 0 after sign-in")
        pc.desktop()
        pc.terminal()
        pc.update("check", "is available")
        pc.cut()
        self.storage["new"] = self.storage["old"]
        self.judge(False)

    def stalls(self):
        self.install()
        self.release(STALLS, "stalls")
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        after = pc.wait("no sign-in screen after 300 s", 500, self.restart(pc))
        self.fails(pc, after, "didn't get to a working desktop")

    def updated(self):
        """An installation that has been updated, with its PC's desktop up."""
        self.install()
        self.release()
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        after = pc.wait("VEILOS was updated from aaaaaaa to bbbbbbb", 400, self.restart(pc))
        time.sleep(5)
        return pc

    def copy(self):
        self.updated().cut()
        self.copied("bbbbbbb", NEW[0])

    def copied(self, name, slot):
        second = os.path.join(self.work, "second.img")
        with open(second, "wb") as f:
            f.truncate(3 << 30)
        pc = Pc(self, "2", "-drive", "id=two,if=none,format=raw,file=" + second, "-device", "ide-hd,drive=two,bus=ahci.1")
        pc.desktop()
        pc.terminal()
        pc.line("install d1 erase")
        pc.wait(r"\[INSTALL\] DONE", 400)
        pc.cut()
        self.disk = Disk(second)
        pc = Pc(self, "3")
        pc.wait("/boot/%s on disk .* holds the running kernel" % name)
        pc.desktop()
        pc.cut()
        self.base_fsck = self.disk.fsck()
        self.judge(True, slot)

    def early(self):
        self.install()
        self.release()
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        after = pc.wait("this is bbbbbbb from /boot/bbbbbbb", 200, self.restart(pc))
        pc.wait("gui_refresh_task started", 200, after)
        time.sleep(2)
        pc.tell("system_powerdown")
        pc.wait("it gets another try", 60, after)
        if "was updated" in pc.text():
            raise Bad("it had proved itself already")
        time.sleep(5)
        pc.cut()
        pc = Pc(self, "2")
        pc.wait("VEILOS was updated from aaaaaaa to bbbbbbb", 300)
        time.sleep(5)
        pc.cut()
        self.judge(True)

    def broken_kernel(self, code, build="new"):
        """The new kernel, its first instructions replaced."""
        k = bytearray(open(self.builds + "/%s/VEIL-OS.boot" % build, "rb").read())
        entry, phoff = struct.unpack_from("<QQ", k, 24)
        size, count = struct.unpack_from("<HH", k, 54)
        for i in range(count):
            kind, _, off, va, _, filesz = struct.unpack_from("<IIQQQQ", k, phoff + i * size)
            if kind == 1 and va <= entry < va + filesz:
                k[off + entry - va:off + entry - va + len(code)] = code
        path = os.path.join(self.work, "broken")
        open(path, "wb").write(k)
        return path

    def dead(self):
        self.install()
        self.release(kernel=self.broken_kernel(b"\x0f\x0b"))  # ud2, with no IDT: a triple fault
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        self.fails(pc, self.restart(pc), "didn't get to a working desktop")

    def hangs(self):
        self.install()
        self.release(kernel=self.broken_kernel(b"\xeb\xfe"))  # jmp $
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        after = pc.wait("restarting into bbbbbbb", 200, self.restart(pc))
        time.sleep(40)
        if "wasn't installed" in pc.text()[after:]:
            raise Bad("it didn't hang")
        pc.tell("system_reset")
        self.fails(pc, after, "didn't get to a working desktop")

    def cuts(self, count=12):
        self.install()
        self.release()
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        after = self.restart(pc)
        pc.wait("Scheduled: aaaaaaa -> bbbbbbb", 200, after)
        pc.cut()
        ready = os.path.join(self.work, "ready.img")
        shutil.copyfile(self.disk.path, ready)
        ends = {"new": 0, "old": 0}
        for i in range(count):
            shutil.copyfile(ready, self.disk.path)
            ended = None  # said how it ended before the last cut: "new" or "old"
            # When to cut: a line to wait for, and at most how long after it.
            going, tried = r"(Scheduled|Applying|Trial): aaaaaaa -> bbbbbbb", r"Trial: aaaaaaa -> bbbbbbb; this is "
            plan = [[(going, 5)], [(going, 5), (going, 5)], [(tried + "bbbbbbb", 15), (tried + "aaaaaaa", 3)], [(going, 40)]][i % 4]
            for n, (line, most) in enumerate(plan):
                pc = Pc(self, "cut%d.%d" % (i, n))
                pc.wait(line, 200)
                wait = random.uniform(0, most)
                time.sleep(wait)
                state = re.findall(r"\[UPDATE\] .*", pc.text())[-1]
                pc.cut()
                print("  cut %d: %.1f s after %s (last: %s)" % (i, wait, line, state.strip()))
                ended = "new" if "was updated" in state else "old" if "wasn't installed" in state else None
                if ended:
                    break
            pc = Pc(self, "end%d" % i)
            if ended:
                # It says so only once: which kernel runs must agree.
                pc.wait("/boot/bbbbbbb on disk .* holds the running kernel" if ended == "new" else "disk d0 partition 0 holds the running kernel", 200)
                new = ended == "new"
            else:
                at = pc.wait("VEILOS was updated from|VEILOS \\w+ wasn't installed", 400)
                new = "was updated" in pc.text()[at - 60:at]
            pc.wait("gui_refresh_task started")
            time.sleep(8)
            pc.cut()
            self.judge(new)
            ends["new" if new else "old"] += 1
        print("  every one ended whole:", ends)

    def full(self):
        filler = os.path.join(self.work, "filler")
        with open(filler, "wb") as f:
            f.truncate(380 << 20)
        self.install(adds=[filler + "=/home/rig/filler"])
        self.release()
        pc = Pc(self, "1")
        pc.desktop()
        pc.terminal()
        pc.update("check", "is available")
        pc.update("download", "Failed: the disk is too full")
        pc.cut()
        self.judge(False)
        print("  too full to download: refused, nothing changed")
        # Ready, then the disk fills up before the restart.
        self.install()
        pc = Pc(self, "2")
        pc.desktop()
        pc.terminal()
        self.ready(pc)
        pc.tell("system_powerdown")
        pc.wait("shutdown requested", 60)
        time.sleep(5)
        pc.cut()
        free = int(re.sub(r"\D", "", re.search(r"([\d ]+) bytes free", sh("mdir", "-i", self.disk.image(), "::/").decode())[1]))
        with open(filler, "wb") as f:
            f.truncate(free - (1 << 20))
        sh("mcopy", "-i", self.disk.image(), filler, "::/home/rig/filler")
        pc = Pc(self, "3")
        self.fails(pc, 0, "the disk is too full")
        print("  full when it was to be installed: the old system goes on")

    def settings(self, update=(284, 194), test=(960, 242), back=(900, 306)):
        """Test builds turned on, one got, and the way back asked for, all with
        Settings' buttons (at these places)."""
        self.key("right")
        self.install(build="signed")
        self.release(TEST1, "test", test=True)

        def opened(name):
            pc = Pc(self, name)
            pc.desktop()
            pc.key("meta_l-s")
            time.sleep(2)
            pc.line("updates")
            time.sleep(4)
            pc.picture("settings" + name)
            at = [512, 384]  # the pointer starts in the middle

            def click(to, says, picture):
                after = len(pc.text())
                pc.move(to[0] - at[0], to[1] - at[1])
                at[:] = to
                pc.press()
                if says:
                    pc.wait(says, 200, after)
                time.sleep(3)
                pc.picture(picture)
            # Maximized (and the next time by itself): what the page says
            # takes a line or two there.
            if name == "1":
                click((980, 16), None, "maximized")
            return pc, click
        pc, click = opened("1")
        click(test, "Test builds are on", "on")
        click(update, "is available", "check")
        click(update, "is ready. Nothing", "download")
        click(update, "is installed when VEILOS next starts", "install")
        pc.cut()
        pc = Pc(self, "2")
        pc.wait("VEILOS was updated from bbbbbbb to fffffff", 400)
        time.sleep(5)
        pc.cut()
        pc, click = opened("3")
        click(back, "goes back to bbbbbbb when it next starts", "back")
        pc.cut()
        pc = Pc(self, "4")
        pc.wait("VEILOS went back from fffffff to bbbbbbb.*as you asked", 200)
        pc.desktop()
        pc.cut()
        self.judge(False)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("builds")
    ap.add_argument("scenario", nargs="+")
    ap.add_argument("--work", default="update-test")
    a = ap.parse_args()
    certs = os.path.join(os.path.abspath(a.work), "certs-" + a.scenario[0])
    shutil.rmtree(certs, ignore_errors=True)
    certificates(certs)
    failed = 0
    for name in a.scenario:
        print("== " + name, flush=True)
        t = Test(os.path.abspath(a.builds), os.path.join(os.path.abspath(a.work), name), certs)
        began = time.monotonic()
        try:
            getattr(t, name)()
            print("%s: pass (%d s)" % (name, time.monotonic() - began), flush=True)
        except Bad as e:
            failed += 1
            print("%s: FAILED: %s" % (name, e), flush=True)
        finally:
            subprocess.run(["pkill", "-9", "-f", os.path.join(t.work, "qmp")])
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
