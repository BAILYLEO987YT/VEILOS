#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- the mouse's settings, in QEMU: change them in
Settings with the mouse, and measure how far the pointer goes and which way
the wheel scrolls; and with those kept, at a start with a USB mouse, and
signed out. Two parts at the same time, `change` and `kept`; a third word runs
only that one. Pictures go in OUTDIR.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios --features power-test,
which shows the touchpad's settings without a touchpad; what they do to
fingers is tested in tools/hosttests/tests/touchpad.rs). Needs QEMU, mtools
and Pillow. Takes about a minute. Exit status 0 if everything is as expected."""
import importlib.util, os, subprocess, sys, time

from PIL import Image, ImageChops

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("wifi_run", REPO + "/tools/wifi_test/run.py")
wifi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wifi)
base, want = wifi.base, wifi.want

KEPT, LINES = "/home/boss/personal.cfg", ["mouse_speed=10", "wheel_reversed=yes"]
# The pointer's own width.
WIDTH = 12
# On a 1024 x 768 screen, with Settings at its usual size: the first
# piece of the speed, 12 apart; the wheel's switch; two pages in its list, the second
# longer than the window; the page; and the strip of the desktop under the
# window, to measure on.
PIECE, REVERSE = (755, 216), (885, 276)
MOUSE, ACCOUNTS = (181, 257), (181, 494)
PAGE, BARE = (320, 100, 930, 680), (0, 695, 1024, 727)


class Pc(wifi.Pc):
    speed = 1.0

    def send(self, *events):
        self.tell("input-send-event", events=list(events))
        time.sleep(0.02)

    def move(self, dx, dy):
        """By so many of the mouse's own counts."""
        while dx or dy:
            x, y = max(-100, min(100, dx)), max(-100, min(100, dy))
            self.send(*({"type": "rel", "data": {"axis": a, "value": v}} for a, v in (("x", x), ("y", y))))
            dx, dy = dx - x, dy - y

    def go(self, x, y):
        self.move(-int(1100 / self.speed), -int(1100 / self.speed))
        self.move(round(x / self.speed), round(y / self.speed))
        time.sleep(0.4)

    def click(self, x, y):
        self.go(x, y)
        self.press("left")
        time.sleep(1)

    def press(self, button):
        for down in (True, False):
            self.send({"type": "btn", "data": {"button": button, "down": down}})
            time.sleep(0.1)

    def screen(self, name, box):
        time.sleep(0.5)
        self.show(name)
        return Image.open("%s/%02d-%s.png" % (wifi.OUT, wifi.Pc.pictures, name)).convert("RGB").crop(box)

    def far(self, name, counts):
        """How wide what changes is when the mouse moves so many counts to
        the right: that far, and the pointer."""
        self.go(60, 706)
        before = self.screen(name + "-from", BARE)
        self.move(counts, 0)
        box = ImageChops.difference(before, self.screen(name + "-to", BARE)).getbbox()
        return box[2] - box[0] if box else 0

    def scrolls_down(self, name, button):
        """Does the wheel turned so, from the page's top, move it?"""
        self.click(*ACCOUNTS)
        self.go(840, 300)
        before = self.screen(name + "-top", PAGE)
        self.press(button)
        self.press(button)
        after = self.screen(name + "-turned", PAGE)
        moved = ImageChops.difference(before, after).getbbox() is not None
        # Back up, the same way. (Home moves between the controls once one
        # was clicked.)
        for _ in range(2 if moved else 0):
            self.press("wheel-up" if button == "wheel-down" else "wheel-down")
        self.click(*MOUSE)
        return moved

    def settings(self):
        self.key("meta_l-s")
        time.sleep(1.5)
        self.type("touchpad")
        time.sleep(1)
        self.key("ret")
        time.sleep(2.5)


def main():
    kernel, out = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    if len(sys.argv) < 4:
        parts = [subprocess.Popen([sys.executable, __file__, kernel, out + "/" + p, p]) for p in ("change", "kept")]
        return any([p.wait() for p in parts])
    wifi.OUT = out
    os.makedirs(out, exist_ok=True)
    with open(out + "/users", "wb") as f:
        f.write(base.OLD)
    more = []
    if sys.argv[3] == "kept":
        with open(out + "/personal", "w") as f:
            f.write("VPS1\n" + "".join(l + "\n" for l in LINES))
        more = ["--add", out + "/personal=" + KEPT]
    disk = out + "/disk.img"
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--add", out + "/users=" + base.USERS, *more], check=True, stdout=subprocess.DEVNULL)
    log = (change if sys.argv[3] == "change" else kept)(kernel, disk, out)
    want("no panic", "KERNEL PANIC" not in log)
    os.remove(disk)
    print("%s: %d not as expected" % (sys.argv[3], len(wifi.bad)))
    return bool(wifi.bad)


def change(kernel, disk, out):
    pc = Pc(out, kernel, disk)
    pc.settings()
    want("as it comes: a pixel for each count", pc.far("usual", 200) == 200 + WIDTH)
    want("the wheel towards you shows what's further down", pc.scrolls_down("wheel", "wheel-down") and not pc.scrolls_down("wheel-up", "wheel-up"))

    def at(speed, times, counts=200):
        pc.click(PIECE[0] + 12 * (speed - 1), PIECE[1])
        pc.speed = times
        went = pc.far("speed-%d" % speed, counts) - WIDTH
        want("speed %d: %d counts go %d pixels (%d)" % (speed, counts, counts * times, went), abs(went - counts * times) <= 1)
    at(1, 0.25)
    at(10, 3.5)
    pc.click(*REVERSE)
    want("reversed, the wheel away from you does", pc.scrolls_down("reversed", "wheel-up") and not pc.scrolls_down("reversed-down", "wheel-down"))
    log = pc.off(out + "/end.png")
    lines = (base.get(disk, KEPT) or b"").decode().splitlines()
    want("both are kept, and nothing that's as it comes", [l for l in lines if l.startswith(("mouse", "wheel", "touchpad"))] == LINES)
    return log


def kept(kernel, disk, out):
    # QEMU gives a USB mouse everything, once there is one.
    pc = Pc(out, kernel, disk, extra=["-device", "qemu-xhci", "-device", "usb-mouse"])
    pc.speed = 3.5
    pc.settings()
    went = pc.far("usb", 200) - WIDTH
    want("kept, and a USB mouse: 200 counts go 700 pixels (%d)" % went, abs(went - 700) <= 1)
    want("and its wheel is reversed", pc.scrolls_down("usb-reversed", "wheel-up") and not pc.scrolls_down("usb-reversed-down", "wheel-down"))
    pc.key("meta_l-s")
    time.sleep(1.5)
    pc.type("sign out")
    time.sleep(1)
    pc.key("ret")
    time.sleep(4)
    pc.speed = 1.0
    went = pc.far("signed-out", 200) - WIDTH
    want("signed out: a pixel for each count again (%d)" % went, abs(went - 200) <= 1)
    return pc.off(out + "/end.png")


if __name__ == "__main__":
    sys.exit(main())
