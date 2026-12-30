"""What test_rig.py's `get-browser` targets need: a server like Brave's
releases on GitHub, small made-up packages signed with a key of this run's,
and a person who uses "Get a browser".

The packages hold one of VEILOS's test programs, a window (hang1.exe,
win32/tests/w39), under Brave's name. `get-browser-brave`
serves the real one, with Brave's own signature (tools/rig/brave), and VEILOS
checks it with the keys it's built with. Nothing here needs the internet.
"""
import base64
import hashlib
import http.server
import os
import random
import re
import socket
import ssl
import struct
import subprocess
import threading
import time
import zipfile

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
NAME = "brave-v%s-win32-x64.zip"


def openssl(*args, data=None):
    return subprocess.run(["openssl", *args], input=data, check=True, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout


# -----| signing |-----

class Signer:
    """An RSA key that signs as Brave does (OpenPGP, version 4, SHA-512)."""

    def __init__(self, home, name):
        self.key = os.path.join(home, name + ".key")
        openssl("genrsa", "-out", self.key, "2048")
        self.n = bytes.fromhex(openssl("rsa", "-in", self.key, "-noout", "-modulus").decode().strip().split("=")[1])
        number = lambda b: struct.pack(">H", int.from_bytes(b, "big").bit_length()) + b
        body = b"\x04" + struct.pack(">I", 1700000000) + b"\x01" + number(self.n) + number(b"\x01\x00\x01")
        self.fingerprint = hashlib.sha1(b"\x99" + struct.pack(">H", len(body)) + body).digest()

    def line(self):
        """As brave_keys.txt has it."""
        return "%s %s\n" % (self.fingerprint.hex().upper(), self.n.hex())

    def sign(self, data):
        fields = b"\x16\x21\x04" + self.fingerprint + b"\x05\x02" + struct.pack(">I", 1700000001)
        signed = b"\x04\x00\x01\x0a" + struct.pack(">H", len(fields)) + fields
        whole = data + signed + b"\x04\xff" + struct.pack(">I", len(signed))
        value = openssl("dgst", "-sha512", "-sign", self.key, data=whole).lstrip(b"\0")
        body = signed + b"\0\0" + hashlib.sha512(whole).digest()[:2] + struct.pack(">H", int.from_bytes(value, "big").bit_length()) + value
        text = base64.b64encode(b"\x89" + struct.pack(">H", len(body)) + body).decode()
        lines = [text[i:i + 64] for i in range(0, len(text), 64)]
        return ("-----BEGIN PGP SIGNATURE-----\n\n" + "\n".join(lines) + "\n-----END PGP SIGNATURE-----\n").encode()


# -----| the server |-----

def certificates(home):
    """An authority, and a server's certificate from it and from another."""
    p = lambda n: os.path.join(home, n)
    for ca in ("ca", "other"):
        openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2", "-subj", "/CN=VEILOS rig " + ca,
                "-addext", "keyUsage=critical,keyCertSign", "-keyout", p(ca + ".key"), "-out", p(ca + ".pem"))
        openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-subj", "/CN=10.0.2.2", "-keyout", p(ca + "-site.key"), "-out", p("csr"))
        with open(p("ext"), "w") as f:
            f.write("subjectAltName=IP:10.0.2.2\nbasicConstraints=CA:FALSE\n")
        openssl("x509", "-req", "-in", p("csr"), "-CA", p(ca + ".pem"), "-CAkey", p(ca + ".key"), "-CAcreateserial", "-days", "2", "-extfile", p("ext"), "-out", p(ca + "-site.pem"))
    openssl("x509", "-in", p("ca.pem"), "-outform", "DER", "-out", p("ca.der"))


class Site:
    """/releases/latest leads to the newest release's page, and a release's
    files to another address, as GitHub's do."""

    def __init__(self, home):
        certificates(home)
        self.files = {}      # name -> bytes, or a path here
        self.newest = "1.0.1"
        self.sizes = {}      # name -> the size to claim
        self.good = True     # the certificate is one to trust
        self.drop = 0        # reset the connection after this many bytes of a file
        self.rate = 0        # bytes a second
        self.asked = []
        contexts = {}
        for good, ca in ((True, "ca"), (False, "other")):
            contexts[good] = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            contexts[good].load_cert_chain(os.path.join(home, ca + "-site.pem"), os.path.join(home, ca + "-site.key"))
        me = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def setup(self):
                self.request = contexts[me.good].wrap_socket(self.request, server_side=True)
                super().setup()

            def log_message(self, *args):
                pass

            def leads_to(self, where):
                self.send_response(302)
                self.send_header("Location", where)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def answer(self, body):
                self.close_connection = True
                me.asked.append((self.command, self.path, self.headers.get("Range")))
                if self.path == "/releases/latest":
                    return self.leads_to("https://10.0.2.2:%d/releases/tag/v%s" % (me.port, me.newest))
                if self.path.startswith("/releases/download/"):
                    return self.leads_to("/files/" + self.path.rsplit("/", 1)[1])
                name = self.path[len("/files/"):]
                data = me.files.get(name)
                if data is None:
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    return self.end_headers()
                size = os.path.getsize(data) if isinstance(data, str) else len(data)
                start = 0
                if r := re.fullmatch(r"bytes=(\d+)-", self.headers.get("Range") or ""):
                    start = int(r[1])
                    self.send_response(206)
                    self.send_header("Content-Range", "bytes %d-%d/%d" % (start, size - 1, size))
                else:
                    self.send_response(200)
                self.send_header("Content-Length", str(me.sizes.get(name, size) - start))
                self.end_headers()
                if not body:
                    return
                sent = 0
                f = open(data, "rb") if isinstance(data, str) else None
                if f:
                    f.seek(start)
                while start + sent < size:
                    if me.drop and size > me.drop and sent >= me.drop:
                        self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("hh" if os.name == "nt" else "ii", 1, 0))
                        socket.socket(fileno=self.connection.detach()).close()
                        return
                    part = f.read(65536) if f else data[start + sent:start + sent + 65536]
                    self.wfile.write(part)
                    sent += len(part)
                    if me.rate and size > me.rate:
                        time.sleep(len(part) / me.rate)

            def do_GET(self):
                self.answer(True)

            def do_HEAD(self):
                self.answer(False)

        class Quiet(http.server.ThreadingHTTPServer):
            daemon_threads = True

            def handle_error(self, *args):
                pass

        server = Quiet(("127.0.0.1", 0), Handler)
        self.port = server.server_address[1]
        threading.Thread(target=server.serve_forever, daemon=True).start()

    def release(self, version, data, signer, of=None):
        """Publish `data` as this version; `of`: what the checksum is said to
        be of."""
        name = NAME % version
        self.files[name] = data
        self.files[name + ".sha256"] = b"%s  %s" % (hashlib.sha256(data).hexdigest().encode(), (of or name).encode())
        self.files[name + ".sha256.asc"] = signer.sign(self.files[name + ".sha256"])


def package(version, home, large=12 << 20):
    path = os.path.join(home, "package")
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        with open(os.path.join(REPO, "storage", "tests", "hang1.exe"), "rb") as f:
            z.writestr("brave.exe", f.read())
        z.writestr("%s/version.txt" % version, version)
        # Half of it can't be packed, so that it takes a while.
        z.writestr("%s/large.bin" % version, random.Random(version).randbytes(large) + bytes(large))
    with open(path, "rb") as f:
        return f.read()


# -----| the disk |-----

def disk(home, site, key=None, role="Admin"):
    """What the disk has besides storage/: [HOST=GUEST]."""
    def put(name, text, to):
        with open(os.path.join(home, name), "w", newline="\n") as f:
            f.write(text)
        return "%s=%s" % (os.path.join(home, name), to)
    adds = [put("browser.conf", "server=https://10.0.2.2:%d/releases/\nca=/etc/browser-ca.der\n%s" % (site.port, "key=/etc/browser-key.txt\n" if key else ""), "/etc/browser.conf"),
            put("users2.vdb", "# VEILOS users v2 - do not edit by hand\n@setup=done\nuser=rig\trole=%s\tuid=1000\thome=/home/rig\tflags=eak\tsteps=\n" % role, "/etc/users2.vdb"),
            # (The browser isn't asked about: test_rig.py's -online targets are for that.)
            put("online.txt", "unasked 1000\n", "/etc/online.txt"),
            "%s=/etc/browser-ca.der" % os.path.join(home, "ca.der")]
    if key:
        adds.append(put("browser-key.txt", key.line(), "/etc/browser-key.txt"))
    return adds


# -----| a person |-----

class Person:
    def __init__(self, hands, stuck):
        self.hands, self.stuck = hands, stuck

    def desktop(self):
        self.hands.wait(r"gui_refresh_task started", 180)
        time.sleep(10)
        rows = self.hands.picture("desktop")
        self.width, self.height = len(rows[0]), len(rows)
        # Start's tile for it: the menu ends above the taskbar, its last row
        # of apps is 95 above that, and each row is 82 high.
        with open(os.path.join(REPO, "storage", "SHELL.VSH"), encoding="utf-8") as f:
            shell = f.read()
        apps = re.search(r"var START_APPS: list = \[(.*?)\n\];", shell, re.S).group(1)
        apps = re.findall(r'^ *\{ app: "(\w+)"', apps, re.M)
        columns = int(re.search(r"var START_COLUMNS: int = (\d+)", shell).group(1))
        row, column = divmod(apps.index("browser"), columns)
        below = (len(apps) - 1) // columns - row
        self.entry = (68 + 96 * column, self.height - 173 - 82 * below)

    def start_entry(self):
        """The Start menu's tile for the browser (storage/SHELL.VSH), the menu open."""
        self.hands.click(*self.entry)

    def dialog(self):
        """The browser's dialog, once there is a browser: a right click."""
        self.hands.key("meta_l")
        time.sleep(2)
        self.hands.click(*self.entry, "right")
        time.sleep(2)

    def reset(self):
        self.hands.reset()

    def terminal(self):
        self.hands.key("meta_l-s")
        time.sleep(2)
        self.hands.type("terminal\n")
        time.sleep(3)

    def say(self, what):
        self.hands.type("browser " + what + "\n")

    def press(self, which):
        """The dialog's button: 0 the left one, 1 the right (gui/browser_dialog.rs)."""
        x, y = (self.width - 480) // 2, (self.height - 250) // 3
        self.hands.click(x + 480 - (2 - which) * 142 + 65, y + 250 - 38 + 13)

    def ended(self, seconds=60):
        """How much of the disk is free once what's going on has ended."""
        return int(self.hands.wait(r"^\[BROWSER\] done, (\d+) bytes free", seconds).group(1))

    def fails(self, why, free, seconds=60):
        """GET fails, says why, and leaves nothing."""
        self.say("get")
        self.hands.wait(why, seconds)
        left = self.ended()
        if left != free:
            raise self.stuck("%s: %d bytes were free before it, and %d after" % (why, free, left))


# -----| the targets |-----

INSTALLED = r"^\[BROWSER\] Brave %s is installed\. Open it from Start\."


def get_and_update(person, site, signer, home):
    """Everything that can go wrong, then a browser, then a newer one."""
    p, hands = person, person.hands
    p.desktop()
    # Start, its second entry: the dialog, which looks by itself.
    hands.key("meta_l")
    time.sleep(2)
    hands.picture("start")
    p.start_entry()
    hands.wait(r"^\[BROWSER\] the newest is 1\.0\.1, installed is none", 60)
    free = p.ended()
    time.sleep(1)
    hands.picture("offer")
    p.press(0)  # Not now
    p.terminal()

    # A server that isn't to be trusted; a release without a Windows package.
    site.good = False
    p.say("check")
    hands.wait(r"isn't from an authority VEILOS trusts", 60)
    p.ended()
    site.good = True
    name = NAME % "1.0.1"
    whole = dict(site.files)
    del site.files[name + ".sha256.asc"]
    p.fails(r"Not installed: .*404", free)
    # A checksum signed by someone else, one changed after it was signed, and
    # one that's signed but another version's.
    other = Signer(home, "someone")
    site.files.update(whole)
    site.files[name + ".sha256.asc"] = other.sign(whole[name + ".sha256"])
    p.fails(r"Not installed: it's signed with a key this VEILOS doesn't know", free)
    site.files.update(whole)
    site.files[name + ".sha256"] = b"0" + whole[name + ".sha256"][1:] if whole[name + ".sha256"][:1] != b"0" else b"1" + whole[name + ".sha256"][1:]
    p.fails(r"Not installed: its signature isn't Brave's", free)
    site.release("1.0.1", whole[name], signer, of=NAME % "1.0.0")
    p.fails(r"Not installed: Brave's signature is for another version", free)
    # The package itself: a byte changed on the way.
    site.files.update(whole)
    site.files[name] = whole[name][:5000] + bytes([whole[name][5000] ^ 1]) + whole[name][5001:]
    p.fails(r"Not installed: the download isn't what Brave signed", free)
    # Signed, but no browser; and one that would write outside its folder.
    for what, entry in ((r"the package has no brave\.exe", "readme.txt"), (r"the package has a file that can't be put anywhere", "../../notepad.exe")):
        path = os.path.join(home, "odd")
        with zipfile.ZipFile(path, "w") as z:
            z.writestr(entry, b"x" * 70000)
        with open(path, "rb") as f:
            site.release("1.0.1", f.read(), signer)
        p.say("check")
        p.ended()
        p.fails("Not installed: " + what, free)
    # No room for it.
    site.files.update(whole)
    site.sizes[name] = 1 << 30
    p.say("check")
    p.ended()
    p.fails(r"Not installed: the disk is too full\. Brave needs about .* and .* is free", free)
    site.sizes.clear()
    p.say("check")
    p.ended()
    # The server goes quiet for good; then stopped by the user.
    site.drop = 1 << 20
    site.rate = 2 << 20
    p.say("get")
    hands.wait(r"^\[BROWSER\] the connection dropped at", 60)
    hands.wait(r"^\[BROWSER\] the connection dropped at", 60)
    p.say("cancel")
    hands.wait(r"Stopped\. Nothing was installed, and the download was deleted", 60)
    if (left := p.ended()) != free:
        raise p.stuck("stopped: %d bytes were free before it, and %d after" % (free, left))

    # And now it goes well, though the connection drops now and then.
    site.drop, site.rate = 5 << 20, 0
    p.say("get")
    hands.wait(INSTALLED % r"1\.0\.1", 120)
    p.ended()
    site.drop = 0
    if not any(r and "download" not in path for _, path, r in site.asked):
        raise p.stuck("no download went on from where it stopped")
    # It opens from Start.
    hands.key("meta_l")
    time.sleep(2)
    hands.picture("installed")
    p.start_entry()
    hands.wait(r"\[LOADER\] >>> LOADING EXECUTABLE: /Program Files/Brave/brave\.exe", 30)
    time.sleep(3)
    hands.picture("open")

    # A newer one, while it runs: it waits.
    site.release("1.0.2", package("1.0.2", home), signer)
    site.newest = "1.0.2"
    p.dialog()
    p.press(1)  # Look for updates
    hands.wait(r"^\[BROWSER\] the newest is 1\.0\.2, installed is 1\.0\.1", 60)
    p.ended()
    time.sleep(1)
    hands.picture("update")
    p.press(1)  # Update
    hands.wait(r"Brave 1\.0\.2 is ready\. It's installed once Brave is closed", 120)
    p.ended()
    hands.picture("ready")
    p.press(0)
    time.sleep(1)
    hands.key("alt-f4")
    hands.wait(INSTALLED % r"1\.0\.2", 60)
    after = p.ended()

    # An older one is never offered.
    site.newest = "1.0.1"
    p.dialog()
    p.press(1)
    hands.wait(r"This is the newest version", 60)
    p.ended()

    # The power goes while the next is being unpacked.
    site.release("1.0.3", package("1.0.3", home, 60 << 20), signer)
    site.newest = "1.0.3"
    p.press(1)
    hands.wait(r"^\[BROWSER\] the newest is 1\.0\.3", 60)
    p.ended()
    time.sleep(1)
    p.press(1)
    hands.wait(r"^\[BROWSER\] Unpacking", 120)
    p.reset()
    hands.wait(r"^\[BROWSER\] Brave 1\.0\.2 is installed$", 180)
    p.desktop()
    # What was left of it goes, once the desktop has been up for a minute.
    if (left := p.ended(120)) < after - (1 << 20):
        raise p.stuck("after a power cut: %d bytes were free before it, and %d after" % (after, left))
    # It says there's a newer one, by itself: it knows from before.
    hands.wait(r"^\[BROWSER\] Brave 1\.0\.3 is out, and 1\.0\.2 is installed", 60)
    p.terminal()
    # Links in other programs open in it, and nothing does without it.
    link = "/tests/link1.exe -open https://example.com/?a=%3A%2F\n"
    hands.type(link)
    hands.wait(r"\[LOADER\] >>> LOADING EXECUTABLE: /Program Files/Brave/brave\.exe", 30)
    time.sleep(3)
    hands.picture("link")
    hands.key("alt-f4")
    time.sleep(2)
    p.say("remove")
    hands.wait(r"^\[BROWSER\] Brave was removed", 60)
    if (left := p.ended()) < free - (1 << 20):
        raise p.stuck("removed: %d bytes were free before it was got, and %d after" % (free, left))
    hands.type(link)
    hands.wait(r"link1: not opened, error 1155", 30)


def may_not(person, site, signer, home):
    """An ordinary user is told to ask an administrator, and can't do it."""
    p, hands = person, person.hands
    p.desktop()
    hands.key("meta_l")
    time.sleep(2)
    p.start_entry()
    time.sleep(2)
    hands.picture("refused")
    p.press(1)
    p.press(0)
    p.terminal()
    for what in ("check", "get", "remove"):
        p.say(what)
    time.sleep(3)
    hands.picture("terminal")
    if site.asked or re.search(r"^\[BROWSER\] (Asking|Downloading|Removing)", hands.log(), re.M):
        raise p.stuck("an ordinary user got it to do something")


def offline(person, site, signer, home):
    p, hands = person, person.hands
    p.desktop()
    hands.key("meta_l")
    time.sleep(2)
    p.start_entry()
    hands.wait(r"^\[BROWSER\] VEILOS isn't connected to a network", 60)
    p.ended()
    time.sleep(1)
    hands.picture("offline")


def the_real_one(person, site, signer, home):
    """Brave's own package and signature; it opens, and its processes are
    held as they are when the rig starts it."""
    p, hands = person, person.hands
    p.desktop()
    p.terminal()
    p.say("check")
    hands.wait(r"^\[BROWSER\] the newest is 1\.101\.68, installed is none", 60)
    p.ended()
    p.say("get")
    hands.wait(r"^\[BROWSER\] the signature is Brave's", 60)
    hands.wait(r"^\[BROWSER\] Checking", 900)
    hands.wait(r"^\[BROWSER\] the package's SHA-256 is right", 300)
    hands.wait(INSTALLED % r"1\.101\.68", 900)
    p.ended(120)
    p.say("open")
    hands.wait(r"\[MODULES\] chrome\.dll at ", 200)
    time.sleep(90)
    hands.picture("brave")
