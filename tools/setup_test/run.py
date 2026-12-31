#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR [WIFI.img] -- the first-time setup, and the clock
set from the internet, in QEMU. Pictures of each step go in OUTDIR.

`clock`: a made-up network with a time server, and a clock chip that is wrong.
The setup is done as somebody in London would whose PC had Windows (its chip
keeps local time). `later`: at another start the chip is years slow, and the
first time server doesn't answer; then the clock is set by hand. `wifi`, with WIFI.img: the setup's Wi-Fi step, a wrong
password, the right one, and what is kept. All at the same time.

KERNEL.img is a veilos-bios.img (tools/build.sh --release --bios), WIFI.img one
built with --features wifi-test too. Needs QEMU and mtools. Exit status 0 if
everything is as expected. About a minute."""
import calendar, concurrent.futures, importlib.util, os, socket, struct, subprocess, sys, threading, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("wifi_run", REPO + "/tools/wifi_test/run.py")
wifi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wifi)
base, want, bad = wifi.base, wifi.want, wifi.bad
# Summer time in London, and after any build this is run on.
NOW = calendar.timegm((2030, 7, 1, 12, 0, 0))
US, YOU = bytes((10, 9, 8, 1)), bytes((10, 9, 8, 2))
SERVERS = {b"\x04time\x0acloudflare\x03com\0": bytes((10, 9, 8, 11)), b"\x04time\x06google\x03com\0": bytes((10, 9, 8, 12))}
# The German layout in the keyboard step, on a screen of 1024 x 768.
GERMAN = (380, 270)
MAC = bytes((2, 0, 0, 0, 0, 1))


class Network:
    """A network of one: DHCP, DNS and two time servers, frame by frame."""

    def __init__(self, silent=()):
        self.s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.s.bind(("127.0.0.1", 0))
        other = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        other.bind(("127.0.0.1", 0))
        here, self.there = self.s.getsockname()[1], other.getsockname()
        other.close()
        self.args = ["-netdev", "socket,id=n,udp=127.0.0.1:%d,localaddr=127.0.0.1:%d" % (here, self.there[1]), "-device", "virtio-net-pci,netdev=n"]
        self.silent, self.asked, self.start = silent, [], time.time()
        threading.Thread(target=self.run, daemon=True).start()

    def now(self):
        return NOW + time.time() - self.start

    def run(self):
        while True:
            f = self.s.recv(4096)
            kind = f[12:14]
            if kind == b"\x08\x06" and f[21] == 1 and f[38:42] != YOU and f[38:41] == US[:3]:
                self.s.sendto(f[6:12] + MAC + f[12:21] + b"\x02" + MAC + f[38:42] + f[22:32], self.there)
            elif kind == b"\x08\x00" and f[23] == 17:
                udp = 14 + (f[14] & 15) * 4
                a, b, n = struct.unpack(">HHH", f[udp:udp + 6])
                self.udp(f[6:12], f[26:30], f[30:34], a, b, f[udp + 8:udp + n])

    def send(self, mac, src, dst, a, b, data):
        ip = struct.pack(">BBHHHBBH", 0x45, 0, 28 + len(data), 0, 0, 64, 17, 0) + src + dst
        c = sum(struct.unpack(">10H", ip))
        c = (c & 0xFFFF) + (c >> 16)
        ip = ip[:10] + struct.pack(">H", ~(c + (c >> 16)) & 0xFFFF) + ip[12:]
        self.s.sendto(mac + MAC + b"\x08\x00" + ip + struct.pack(">HHHH", a, b, 8 + len(data), 0) + data, self.there)

    def udp(self, mac, src, dst, a, b, d):
        if b == 67:
            kind = d[d.index(b"\x35\x01", 240) + 2]
            o = b"\x35\x01" + (b"\x02" if kind == 1 else b"\x05") + b"\x36\x04" + US + b"\x33\x04\0\0\x0e\x10\x01\x04\xff\xff\xff\0\x03\x04" + US + b"\x06\x04" + US + b"\xff"
            self.send(mac, US, b"\xff" * 4, 67, 68, b"\x02" + d[1:16] + YOU + US + d[24:236] + b"\x63\x82\x53\x63" + o)
        elif b == 53:
            name = d[12:d.index(b"\0", 12) + 1]
            ip = SERVERS.get(name.lower())
            head = d[:2] + (b"\x81\x80" if ip else b"\x81\x83") + b"\0\x01" + (b"\0\x01" if ip else b"\0\0") + b"\0\0\0\0" + d[12:12 + len(name) + 4]
            self.send(mac, dst, src, 53, a, head + (b"\xc0\x0c\0\x01\0\x01\0\0\0\x3c\0\x04" + ip if ip else b""))
        elif b == 123:
            self.asked.append(dst)
            if dst in self.silent:
                return
            t = struct.pack(">II", (int(self.now()) + 2208988800) & 0xFFFFFFFF, int(self.now() % 1 * 2**32))
            answer = lambda nonce, t: b"\x24\x02\0\xe9" + bytes(20) + nonce + t + t
            # Somebody guessing first: not what was asked.
            self.send(mac, dst, src, 123, a, answer(b"guessing", bytes(4) + t[4:]))
            self.send(mac, dst, src, 123, a, answer(d[40:48], t))


def chip(pc):
    """What the PC's clock chip says, as if UTC."""
    t = pc.tell("qom-get", path="/machine", property="rtc-time")
    return calendar.timegm((t["tm_year"] + 1900, t["tm_mon"] + 1, t["tm_mday"], t["tm_hour"], t["tm_min"], t["tm_sec"]))


def text(disk, path):
    return (base.get(disk, path) or b"").decode(errors="replace")


def made(name):
    folder = OUT + "/" + name
    os.makedirs(folder, exist_ok=True)
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", folder + "/disk.img", "--size", "3G"], check=True, stdout=subprocess.DEVNULL)
    return folder, folder + "/disk.img"


def press(pc, *keys):
    for k in keys:
        pc.key(k)
    time.sleep(1)


def account(pc):
    """The steps after the time zone, with no password."""
    pc.type("ann")
    press(pc, "ret", "ret")
    press(pc, "ret")
    for _ in range(4):
        press(pc, "ret")
    time.sleep(3)


def find(pc, what):
    """Open something through Search."""
    pc.key("meta_l-s")
    time.sleep(1.5)
    pc.type(what)
    time.sleep(1)
    pc.key("ret")
    time.sleep(3)


def rtc(t):
    return ["-rtc", "base=" + time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t))]


def clock():
    folder, disk = made("clock")
    n = Network()
    pc = wifi.Pc(folder, KERNEL, disk, extra=n.args + rtc(NOW + 3600 + 40))
    want("the clock is set before anyone signs in", pc.until("[TIME] set from the internet", 30))
    want("  and the chip with it", abs(chip(pc) - n.now()) <= 2)
    pc.show("welcome")
    press(pc, "ret")
    pc.show("keyboard")
    press(pc, "down")
    pc.key("shift-2")
    pc.show("keyboard-uk")
    press(pc, "ret")
    pc.show("zone")
    want("no Wi-Fi step without a card", "[WIFI]" not in pc.log())
    pc.type("sydney")
    pc.show("zone-sydney")
    for _ in "sydney":
        pc.key("backspace")
    pc.type("london")
    pc.show("zone-london")
    press(pc, "ret")
    want("the chip is found to keep local time", pc.until("the clock chip keeps local time", 5))
    want("  and has London's time", abs(chip(pc) - n.now() - 3600) <= 2)
    account(pc)
    pc.show("desktop")
    pc.off(folder + "/end.png")
    kept = text(disk, "/etc/timezone.cfg")
    want("time zone kept", "zone=GMT Standard Time\nrtc=local\nauto=on\nset=yes" in kept)
    want("keyboard kept", "layouts=uk" in text(disk, "/etc/keyboard.cfg"))


def later():
    folder, disk = made("later")
    base.mtools(disk, "mmd", "::/etc")
    # boss signs in by itself.
    base.put(disk, base.USERS, base.OLD)
    base.put(disk, "/etc/timezone.cfg", b"VTZ1\nzone=GMT Standard Time\nrtc=local\nauto=on\nset=yes\n")
    n = Network(silent=[bytes((10, 9, 8, 11))])
    pc = wifi.Pc(folder, KERNEL, disk, extra=n.args + rtc(calendar.timegm((2001, 1, 1, 0, 0, 0))))
    want("a silent server: the other is asked", pc.until("[TIME] set from the internet", 30) and n.asked[-1] == bytes((10, 9, 8, 12)))
    want("a chip years slow is put right", abs(chip(pc) - n.now() - 3600) <= 2)
    time.sleep(20)
    want("it isn't asked again today", len(n.asked) == 2)
    find(pc, "time zone")
    pc.show("settings-time")
    find(pc, "terminal")
    for c in "date set 2031-01-02 10:00":
        pc.key({":": "shift-semicolon", "-": "minus"}.get(c) or base.KEYS.get(c, c))
    press(pc, "ret")
    pc.show("set-by-hand")
    want("the clock can be set by hand", 0 <= chip(pc) - calendar.timegm((2031, 1, 2, 10, 0, 0)) < 10)
    find(pc, "time zone")
    pc.show("settings-time-by-hand")
    pc.off(folder + "/end.png")
    want("  and then no longer sets itself", "auto=off" in text(disk, "/etc/timezone.cfg"))


def wireless():
    folder, disk = made("wifi")
    pc = wifi.Pc(folder, WIFI, disk)
    press(pc, "ret")
    pc.mouse(*GERMAN)
    pc.show("keyboard-clicked")
    press(pc, "ret")
    time.sleep(5)
    pc.show("networks")
    press(pc, "down", "ret")
    pc.show("network-picked")
    press(pc, "ret")
    pc.show("no-password")
    pc.type("wrong horse")
    press(pc, "ret")
    time.sleep(6)
    pc.show("wrong-password")
    for _ in "wrong horse":
        pc.key("backspace")
    pc.type(wifi.WORD)
    press(pc, "ret")
    time.sleep(6)
    pc.show("connected")
    press(pc, "ret")
    pc.show("zone-after-wifi")
    press(pc, "ret")
    account(pc)
    pc.show("desktop-after-wifi")
    pc.off(folder + "/end.png")
    want("the network is kept", base.get(disk, wifi.SAVED) is not None)
    want("  and the layout clicked, with a zone that goes with it",
         "layouts=de" in text(disk, "/etc/keyboard.cfg") and "zone=W. Europe" in text(disk, "/etc/timezone.cfg"))
    want("  and the account made", b"ann" in base.names(base.get(disk, base.USERS)))


if __name__ == "__main__":
    KERNEL, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    WIFI = os.path.abspath(sys.argv[3]) if len(sys.argv) > 3 else None
    os.makedirs(OUT, exist_ok=True)
    wifi.OUT = OUT
    with concurrent.futures.ThreadPoolExecutor() as pool:
        for r in [pool.submit(f) for f in [clock, later] + [wireless] * bool(WIFI)]:
            r.result()
    sys.exit(bool(bad))
