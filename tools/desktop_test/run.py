#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- small things everyone does on the desktop, in
QEMU: the wallpaper is there after sign-in, typing with Start open searches,
one tray panel's icon works while another is open, and programs see the disk's
real free space. Pictures of each step go in OUTDIR.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios). Needs QEMU and
mtools. Exit status 0 if everything is as expected."""
import importlib.util, os, re, subprocess, sys, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("wifi_run", REPO + "/tools/wifi_test/run.py")
wifi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wifi)
base, want, bad = wifi.base, wifi.want, wifi.bad

# The colour the whole screen was filled with, over the first picture.
FILL = bytes((20, 20, 35))
WIDTH, HEIGHT = 1024, 768
WORD = "bosspass77"
# Boxes (x, y, width, height): Search's, the second window's button on the
# taskbar, where the tray's panels are, Start's, and the Terminal's first line. Points: the tray's icons, and the
# bare desktop.
SEARCH = (220, 80, 580, 60)
START = (30, 420, 360, 280)
PROMPT = (40, 122, 40, 20)
SECOND_BUTTON = (325, 736, 60, 26)
PANEL = (704, 600, 300, 110)
NETWORK, VOLUME, AWAY = (860, 748), (897, 748), (500, 650)


class Pc(wifi.Pc):
    def screen(self, name):
        """The screen's pixels, as rows of RGB; a picture is kept too."""
        self.show(name)
        path = OUT + "/screen.ppm"
        self.tell("screendump", filename=path)
        data = open(path, "rb").read()
        os.remove(path)
        head = b"P6\n%d %d\n255\n" % (WIDTH, HEIGHT)
        assert data.startswith(head), "not a %d x %d screen" % (WIDTH, HEIGHT)
        return data[len(head):]

    def nudge(self, dx, dy):
        """Move the pointer this far, quickly, and click."""
        while dx or dy:
            x, y = max(-10, min(10, dx)), max(-10, min(10, dy))
            self.tell("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in (("x", x), ("y", y))])
            dx, dy = dx - x, dy - y
            time.sleep(0.01)
        for down in (True, False):
            self.tell("input-send-event", events=[{"type": "btn", "data": {"button": "left", "down": down}}])
            time.sleep(0.08)
        time.sleep(0.2)


def share(pixels, colour):
    """How much of the screen is exactly this colour, 0 to 1."""
    return sum(pixels[i:i + 3] == colour for i in range(0, len(pixels), 3)) / (WIDTH * HEIGHT)


def differs(a, b, x, y, w, h):
    """How much of this box is not the same in both, 0 to 1."""
    n = 0
    for row in range(y, y + h):
        for i in range((row * WIDTH + x) * 3, (row * WIDTH + x + w) * 3, 3):
            n += a[i:i + 3] != b[i:i + 3]
    return n / (w * h)


def main():
    kernel = os.path.abspath(sys.argv[1])
    os.makedirs(OUT, exist_ok=True)
    disk = OUT + "/disk.img"
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "3G"], check=True, stdout=subprocess.DEVNULL)

    # The first start: an account with a password, so the next one asks for it.
    pc = Pc(OUT, kernel, disk)
    # (Past the keyboard and the time zone; without a card, Wi-Fi isn't asked.)
    for keys in (["ret"], ["ret"], ["ret"], "boss", ["ret"], ["ret"], WORD, ["tab"], WORD, ["ret"], ["ret"], ["ret"], ["ret"]):
        for k in keys:
            pc.key(k)
        time.sleep(1)
    time.sleep(2)
    pc.show("set-up")
    log = pc.off(OUT + "/end1.png")

    pc = Pc(OUT, kernel, disk)
    pc.key("ret")
    time.sleep(1)
    pc.type(WORD)
    pc.key("ret")
    time.sleep(6)
    seen = share(pc.screen("signed-in"), FILL)
    print("  %.0f%% of the screen is the start-up fill" % (100 * seen))
    want("the wallpaper is there after sign-in", seen < 0.02)

    # Typing with Start open, over a Terminal.
    pc.key("meta_l-s")
    time.sleep(1.5)
    pc.type("terminal")
    pc.key("ret")
    time.sleep(2)
    quiet = pc.screen("terminal")
    for how in ("key", "click", "fast"):
        if how == "key":
            pc.key("meta_l")
            time.sleep(1)
        elif how == "click":
            pc.mouse(50, 748)
        else:
            # All at once: Start hasn't been drawn yet when the l comes.
            pc.tell("input-send-event", events=[{"type": "key", "data": {"down": d, "key": {"type": "qcode", "data": k}}}
                                                for k in ("meta_l", "l") for d in (True, False)])
            time.sleep(0.3)
        pc.type("logs" if how != "fast" else "ogs")
        time.sleep(1)
        now = pc.screen("start-typed-" + how)
        want("%s: Search has it" % how, differs(now, quiet, *SEARCH) > 0.5)
        pc.key("esc")
        time.sleep(1)
        now = pc.screen("start-typed-esc-" + how)
        want("%s: Start closed, nothing typed in the Terminal" % how, differs(now, quiet, *START) < 0.02 and differs(now, quiet, *PROMPT) < 0.02)
    pc.key("meta_l")
    time.sleep(1)
    pc.type("logs")
    time.sleep(0.5)
    pc.key("ret")
    time.sleep(2)
    now = pc.screen("logs")
    want("Enter opens what was found", differs(now, quiet, *SECOND_BUTTON) > 0.05)
    pc.key("alt-f4")
    time.sleep(1)

    # The tray's panels.
    pc.mouse(*AWAY)
    none = pc.screen("tray")
    pc.mouse(*NETWORK)
    network = pc.screen("network")
    want("a click opens the network panel", differs(network, none, *PANEL) > 0.5)
    pc.nudge(VOLUME[0] - NETWORK[0], 0)
    volume = pc.screen("volume")
    want("the first click on another icon opens its panel", differs(volume, none, *PANEL) > 0.5 and differs(volume, network, *PANEL) > 0.02)
    pc.nudge(0, 0)
    want("a click on its own icon closes it", differs(pc.screen("volume-again"), none, *PANEL) < 0.02)
    time.sleep(1)
    pc.nudge(0, 0)
    # Away and straight back, under a second: two presses.
    pc.nudge(-230, -30)
    pc.nudge(230, 30)
    want("closed by a click away, the next click opens it", differs(pc.screen("volume-back"), none, *PANEL) > 0.5)
    pc.key("esc")

    # The disk as programs see it.
    pc.key("meta_l")
    time.sleep(1)
    pc.type("terminal")
    time.sleep(0.5)
    pc.key("ret")
    time.sleep(2)
    pc.line("run /tests/disk1.exe")
    time.sleep(8)
    pc.show("disk1")
    log += pc.off(OUT + "/end2.png")
    report = (base.get(disk, "/disk1.txt") or b"").decode()
    print("  " + report.strip().replace("\n", "\n  "))
    want("disk1.exe passes", "disk1: pass" in report)
    told = re.search(r"free (\d+)", report)
    left = re.search(rb"([\d ]+) bytes free", base.mtools(disk, "mdir", "::/").stdout)
    if told and left:
        told, left = int(told[1]), int(left[1].replace(b" ", b""))
        print("  programs are told %d bytes free, the volume has %d" % (told, left))
    want("the free space is the volume's", bool(told and left) and abs(told - left) < 1 << 20)
    want("no panic", "KERNEL PANIC" not in log)
    os.remove(disk)
    print("%d not as expected" % len(bad))
    return bool(bad)


if __name__ == "__main__":
    OUT = wifi.OUT = os.path.abspath(sys.argv[2])
    sys.exit(main())
