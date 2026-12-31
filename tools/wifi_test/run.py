#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- join Wi-Fi networks from the desktop in QEMU,
with the made-up card of a `wifi-test` build (src/drivers/net/wifi_test.rs),
and look at what VEILOS did and kept. Pictures of each step go in OUTDIR.

Three parts at the same time: `panel` (a wrong password, a network kept, its
band, an open one), `other` (WPA3, a hidden network, sleep) and `early` (sleep
before a network was joined). A third word runs only that one.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios --features wifi-test).
Needs QEMU and mtools. Exit status 0 if everything is as expected."""
import atexit, hashlib, importlib.util, os, subprocess, sys, time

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

    def __init__(self, *a, **kw):
        super().__init__(*a, **kw)
        atexit.register(self.p.kill)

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

    def mouse(self, x, y, click=True):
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
        for down in (True, False) if click else ():
            self.tell("input-send-event", events=[{"type": "btn", "data": {"button": "left", "down": down}}])
            time.sleep(0.15)
        time.sleep(0.6)


def line(ssid, word=WORD):
    key = hashlib.pbkdf2_hmac("sha1", word.encode(), ssid, 4096, 32).hex() if word else "open"
    return ("net=%s %s\n" % (ssid.hex(), key)).encode()


def saved_password(ssid):
    return ("sae=%s %s\n" % (ssid.hex(), WORD.encode().hex())).encode()


def main():
    global OUT
    kernel, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    if len(sys.argv) < 4:
        parts = [subprocess.Popen([sys.executable, __file__, kernel, OUT + "/" + p, p]) for p in ("panel", "other", "early")]
        return any([p.wait() for p in parts])
    os.makedirs(OUT, exist_ok=True)
    disk = OUT + "/disk.img"
    open(OUT + "/users", "wb").write(base.OLD)
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--add", OUT + "/users=" + base.USERS], check=True, stdout=subprocess.DEVNULL)
    {"panel": panel, "other": other, "early": early}[sys.argv[3]](kernel, disk)
    os.remove(disk)
    print("%d not as expected" % len(bad))
    return bool(bad)


def sleep(pc):
    """By Start's button, and awake again."""
    pc.key("meta_l")
    time.sleep(1.5)
    pc.mouse(*SLEEP)
    end = time.monotonic() + 40
    while pc.tell("query-status")["status"] != "suspended":
        if time.monotonic() > end:
            want("asleep", False)
            break
        time.sleep(0.1)
    time.sleep(1)
    pc.tell("system_wakeup")


def early(kernel, disk):
    # The one network kept never answers, so it's still being tried for.
    open(OUT + "/kept", "wb").write(b"VWIFI1\n" + line(b"Silent"))
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--add", OUT + "/users=" + base.USERS, "--add", OUT + "/kept=" + SAVED], check=True, stdout=subprocess.DEVNULL)
    pc = Pc(OUT, kernel, disk)
    said = "[WIFI] join: the AP didn't answer"
    want("a kept network is tried at the start", pc.until(said, 40))
    at = len(pc.log())
    sleep(pc)
    want("early: awake", pc.until("[SLEEP] awake after", 40, at))
    at = pc.log().rfind("[SLEEP] awake after")
    want("early: still wanted after the sleep", pc.until("the sleep came before a network was joined", 20, at))
    want("early: and tried again", pc.until(said, 30, at))
    log = pc.off(OUT + "/end-early.png")
    want("no panic", "KERNEL PANIC" not in log + pc.log())


def other(kernel, disk):
    pc = Pc(OUT, kernel, disk)
    pc.panel()
    time.sleep(6)
    # The third row, New router: it takes only WPA3.
    for _ in range(3):
        pc.key("down")
    pc.key("ret")
    time.sleep(0.6)
    pc.type("wrong word")
    pc.show("wpa3-typed")
    pc.key("ret")
    want("WPA3: a wrong password is said to be one", pc.until("That password didn't work for New router"))
    time.sleep(1)
    for _ in "wrong word":
        pc.key("backspace")
    pc.type(WORD)
    pc.key("ret")
    want("WPA3: joined with the right one", pc.until("test card: on New router"))
    time.sleep(1.5)
    pc.show("wpa3-connected")
    # The last row: a network that doesn't say its name.
    for _ in range(12):
        pc.key("down")
    pc.show("hidden-row")
    pc.key("ret")
    time.sleep(0.6)
    pc.type("quiet place")
    pc.show("hidden-name")
    pc.key("ret")
    pc.type(WORD)
    pc.show("hidden-typed")
    pc.key("ret")
    want("hidden: another name isn't it", pc.until("No hidden network called quiet place here", 40))
    time.sleep(1)
    pc.show("hidden-wrong-name")
    pc.key("up")
    for _ in "quiet place":
        pc.key("backspace")
    pc.key("shift-q")
    pc.type("uiet place")
    at = len(pc.log())
    pc.key("ret")
    pc.key("ret")
    want("hidden: joined by its name", pc.until("test card: on Quiet place", 25, at))
    time.sleep(1.5)
    pc.show("hidden-connected")
    want("secure input off after it", pc.log().rfind("[SECURE] off") > pc.log().rfind("[SECURE] on:"))
    pc.key("esc")
    # Asleep and awake again.
    at = len(pc.log())
    sleep(pc)
    want("on the network again after sleep", pc.until("on the network again", 40, at) and "test card: on Quiet place" in pc.log()[at:])
    time.sleep(1)
    log = pc.off(OUT + "/end1.png")
    kept = b"VWIFI1\n" + line(b"Quiet place") + saved_password(b"New router") + b"hidden=%s\n" % b"Quiet place".hex().encode()
    want("both kept, the last joined first", base.get(disk, SAVED) == kept)

    pc = Pc(OUT, kernel, disk)
    # Visible ones go first: it is heard for sure.
    want("WPA3: joined by itself at the next start", pc.until("test card: on New router", 20))
    pc.panel()
    time.sleep(1)
    pc.show("next-start")
    x, y = 1024 - 8 - 360, ROW_TOP
    pc.mouse(x + 100, y + 16)
    pc.show("wpa3-on-picked")
    pc.mouse(x + 14 + 112 + 50, y + 24 + 6 + 14)
    want("forgetting it leaves it", pc.until("test card: off the network", 10))
    time.sleep(1)
    log += pc.off(OUT + "/end2.png")

    pc = Pc(OUT, kernel, disk)
    want("hidden: joined by itself at the next start", pc.until("test card: on Quiet place", 30))
    want("those secured in another way weren't asked", "asked number 13" in pc.log() and "asked number 12" not in pc.log())
    log += pc.off(OUT + "/end3.png")
    want("the password isn't in the log", WORD not in log)
    want("no panic", "KERNEL PANIC" not in log)


def panel(kernel, disk):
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


# The first row of the list, at 1024 x 768: the flyout is 432 high, 8 above
# the taskbar, and its list starts 140 down.
ROW_TOP = 768 - 40 - 8 - 432 + 140
# Start's Sleep.
SLEEP = 132, 680

if __name__ == "__main__":
    sys.exit(main())
