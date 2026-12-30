#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- join Wi-Fi networks from the desktop in QEMU,
with the made-up card of a `wifi-test` build (src/drivers/net/wifi_test.rs),
and look at what VEILOS did and kept. Pictures of each step go in OUTDIR.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios --features wifi-test).
Needs QEMU and mtools. Exit status 0 if everything is as expected."""
import hashlib, importlib.util, os, subprocess, sys, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("accounts_run", REPO + "/tools/accounts_test/run.py")
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)

SAVED = "/etc/keys/wifi.cfg"
WORD = "correct horse"
bad = []


def want(what, ok):
    print("%-58s %s" % (what, "ok" if ok else "FAILED"), flush=True)
    if not ok:
        bad.append(what)


class Pc(base.Pc):
    pictures = 0

    def show(self, name):
        Pc.pictures += 1
        self.tell("screendump", filename="%s/%02d-%s.png" % (OUT, Pc.pictures, name), format="png")
        time.sleep(0.3)

    def type(self, text):
        for c in text:
            self.key(base.KEYS.get(c, c))

    def until(self, text, seconds=25, after=0):
        end = time.monotonic() + seconds
        while text not in self.log()[after:]:
            if time.monotonic() > end:
                return False
            time.sleep(0.3)
        return True

    def panel(self):
        """The network flyout, through Search."""
        self.key("meta_l-s")
        time.sleep(1.5)
        self.type("wifi")
        time.sleep(1)
        self.show("search")
        self.key("ret")
        time.sleep(1)

    def mouse(self, x, y):
        """Into the top left corner, then to (x, y), and a click."""
        def move(dx, dy):
            self.tell("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in (("x", dx), ("y", dy))])
            time.sleep(0.02)
        for _ in range(75):
            move(-20, -20)
        while x or y:
            sx, sy = min(x, 10), min(y, 10)
            move(sx, sy)
            x, y = x - sx, y - sy
        time.sleep(0.4)
        for down in (True, False):
            self.tell("input-send-event", events=[{"type": "btn", "data": {"button": "left", "down": down}}])
            time.sleep(0.15)
        time.sleep(0.6)


def line(ssid, word=WORD):
    key = hashlib.pbkdf2_hmac("sha1", word.encode(), ssid, 4096, 32).hex() if word else "open"
    return ("net=%s %s\n" % (ssid.hex(), key)).encode()


def main():
    global OUT
    kernel, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    os.makedirs(OUT, exist_ok=True)
    disk = OUT + "/disk.img"
    open(OUT + "/users", "wb").write(base.OLD)
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--add", OUT + "/users=" + base.USERS], check=True, stdout=subprocess.DEVNULL)

    pc = Pc(OUT, kernel, disk)
    time.sleep(6)
    pc.show("hint")
    pc.panel()
    pc.show("looking")
    time.sleep(6)
    pc.show("list")
    # The first row, Home network: a wrong password, then the right one.
    pc.key("down")
    pc.key("ret")
    time.sleep(0.6)
    pc.show("picked")
    want("secure input on for the password", pc.until("[SECURE] on", 3))
    pc.type("wrong word")
    pc.show("typed")
    pc.key("ret")
    time.sleep(0.4)
    pc.show("joining")
    want("a wrong password is said to be one", pc.until("That password didn't work for Home network"))
    time.sleep(1)
    pc.show("wrong")
    for _ in "wrong word":
        pc.key("backspace")
    pc.type(WORD)
    pc.key("ret")
    want("joined with the right one", pc.until("test card: on Home network"))
    time.sleep(1.5)
    want("secure input off after it", pc.log().rfind("[SECURE] off") > pc.log().rfind("[SECURE] on:"))
    pc.show("connected")
    want("the password isn't in the log", WORD not in pc.log())
    pc.key("esc")
    log = pc.off(OUT + "/end1.png")
    want("the key kept, not the password", base.get(disk, SAVED) == b"VWIFI1\n" + line(b"Home network"))

    # The next start, with Settings' way to the flyout. Joined by itself. Then forgotten, with the mouse.
    pc = Pc(OUT, kernel, disk)
    want("joined by itself at the next start", pc.until("test card: on Home network", 20))
    pc.panel()
    time.sleep(1)
    pc.show("next-start")
    x, y = 1024 - 8 - 360, ROW_TOP
    pc.mouse(x + 100, y + 16)
    pc.show("on-picked")
    # Disconnect, Forget and Back: 6 under where the controls start.
    # Under the band's: 5 GHz by itself, the faster of its two.
    want("on 5 GHz by itself, though 2.4 is louder", pc.log().count("on Home network, channel 100") == 1)
    pc.mouse(x + 14 + 2 * 113 + 50, y + 24 + 20 + 14)
    want("on 2.4 GHz once that is chosen", pc.until("on Home network, channel 6", 10))
    time.sleep(1.5)
    pc.show("on-2.4")
    pc.key("esc")
    log += pc.off(OUT + "/end2.png")
    want("the band is kept", base.get(disk, SAVED) == b"VWIFI1\n" + line(b"Home network") + b"band=%s 2.4\n" % b"Home network".hex().encode())

    # And counts at the next start.
    pc = Pc(OUT, kernel, disk)
    want("the band counts at the next start", pc.until("on Home network, channel 6", 20))
    pc.panel()
    time.sleep(1)
    pc.mouse(x + 100, y + 16)
    at = len(pc.log())
    pc.mouse(x + 14 + 50, y + 24 + 20 + 14)
    want("automatic again: back to the faster one", pc.until("on Home network, channel 100", 10, at))
    time.sleep(1.5)
    pc.mouse(x + 14 + 112 + 50, y + 24 + 58 + 6 + 14)
    want("forgetting it leaves it", pc.until("test card: off the network", 10))
    time.sleep(1.5)
    pc.show("forgotten")
    # An open one, not to be joined by itself.
    pc.mouse(x + 100, y + 36 + 16)
    pc.show("open-picked")
    pc.mouse(x + 14 + 8, y + 24 + 12)
    pc.show("open-unticked")
    pc.key("ret")
    want("an open network joined", pc.until("test card: on Cafe (free)", 10))
    time.sleep(1.5)
    pc.show("open-on")
    pc.key("esc")
    pc.key("meta_l-s")
    time.sleep(1.5)
    pc.type("about")
    time.sleep(1)
    pc.key("ret")
    time.sleep(2)
    pc.show("settings-system")
    pc.off(OUT + "/end3.png")
    want("nothing kept", base.get(disk, SAVED) == b"VWIFI1\n")
    want("no panic", "KERNEL PANIC" not in log + pc.log())
    os.remove(disk)
    print("%d not as expected" % len(bad))
    return bool(bad)


# The first row of the list, at 1024 x 768: the flyout is 432 high, 8 above
# the taskbar, and its list starts 140 down.
ROW_TOP = 768 - 40 - 8 - 432 + 140

if __name__ == "__main__":
    sys.exit(main())
