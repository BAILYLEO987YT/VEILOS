#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- pair, connect and forget headphones from the
taskbar's panel and Settings in QEMU, with a made-up USB adapter and devices
(adapter.py), and look at what VEILOS did and kept. Pictures of each step go
in OUTDIR.

KERNEL.img is a veilos-bios.img (tools/build.sh --release --bios). Needs QEMU
with usb-redir, and mtools. Takes about four minutes. Exit status 0 if
everything is as expected."""
import importlib.util, os, subprocess, sys, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from adapter import Adapter, Device

spec = importlib.util.spec_from_file_location("wifi_run", REPO + "/tools/wifi_test/run.py")
wifi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wifi)
base, want = wifi.base, wifi.want

KEYS, OLD_KEYS = "/etc/keys/bluetooth.keys", "/etc/bluetooth.keys"
# The panel's buttons, from the bottom up: a row is 52 high.
X, BOTTOM, ROW = 949, 687, 52
NO, YES = (487, 227), (617, 227)
SETTINGS = 640  # with nothing paired or found
SETTINGS_YES = (801, 158)


def start(out, kernel, disk, devices):
    adapter = Adapter(out + "/usb", devices, search=12)
    adapter.start()
    pc = wifi.Pc(out, kernel, disk, extra=["-device", "qemu-xhci", "-chardev", "socket,id=bt,path=%s/usb" % out, "-device", "usb-redir,chardev=bt"])
    return pc, adapter


def until(what, seconds=20):
    end = time.monotonic() + seconds
    while not what():
        if time.monotonic() > end:
            return False
        time.sleep(0.2)
    return True


def near(k, n):
    """Pair, for the k-th of the n devices found."""
    return X, BOTTOM - 4 - ROW * (n - 1 - k)


def paired(k, m, n=0):
    """Connect or Disconnect, for the k-th of m paired ones."""
    return X, BOTTOM - ROW * n - 55 - ROW * (m - 1 - k)


def panel(pc):
    """Bluetooth's panel, by its icon: further left while there are
    notifications to count, whose bell is in the accent colour."""
    pc.key("esc")
    picture = wifi.OUT + "/tray.ppm"
    pc.tell("screendump", filename=picture)
    time.sleep(0.3)
    data = open(picture, "rb").read()[-1024 * 768 * 3:]
    dots = (data[(y * 1024 + x) * 3:][:3] for y in range(738, 758) for x in range(876, 896))
    bell = any(b > 180 and b - r > 80 for r, _, b in dots)
    pc.mouse(811 if bell else 861, 748)
    time.sleep(0.6)


def scripts(disk, ways):
    """Make the user's own scripts say yes to a pairing code by themselves:
    when it's asked about, when the pointer passes over the button, or from
    a restyled Settings."""
    shell = base.get(disk, "/SHELL.VSH")
    for way, at, more in (
        ("event", b"on_event bluetooth_changed {\n    BT = bluetooth();\n", b'    if (BT[code] != "") { bluetooth_do("yes", ""); }\n'),
        ("pointer", b"var CodeYes: element.button = {\n    ...QuestionGo,\n", b'    on_hover_enter: { bluetooth_do("yes", ""); },\n'),
    ):
        assert shell.count(at) == 1, at
        if way in ways:
            shell = shell.replace(at, at + more)
    base.put(disk, "/SHELL.VSH", shell)
    if "settings" in ways:
        for folder in ("/home", "/home/boss", "/home/boss/apps"):
            base.mtools(disk, "mmd", "-D", "s", "::" + folder)
        base.put(disk, "/home/boss/apps/org.veilos.settings.vsh",
                 b'on_event lists_changed {\n    if (page == "bluetooth" and now[bt_code] != "") { emit("bluetooth", { what: "yes", address: "" }); }\n}\n')


def only_a_click(out, kernel, disk, devices, tv, ways=("event", "pointer", "settings")):
    """No script answers a pairing code for the user."""
    base.put(disk, KEYS, None)
    tv.dropped()
    tv.key = None
    scripts(disk, ways)
    pc, a = start(out, kernel, disk, devices)
    panel(pc)
    pc.show("nothing-paired")
    pc.mouse(X, SETTINGS)
    time.sleep(3)
    panel(pc)
    pc.mouse(X, BOTTOM)
    want("Search, with scripts that answer", until(lambda: a.said("search"), 5))
    time.sleep(1.5)
    pc.mouse(*near(1, 2))
    want("a code is asked about", pc.until("confirmation asked (compare codes)"))
    time.sleep(1.5)
    pc.mouse(*YES, click=False)
    time.sleep(1.5)
    pc.show("code-not-clicked")
    log = pc.log()
    want("nothing answered it", "[BT] answered the code" not in log and tv.key is None)
    said = 'bluetooth_do("yes"): only from what a click runs'
    if "event" in ways:
        want("the shell's event was refused", any("run event" in l and said in l for l in log.splitlines()))
    if "pointer" in ways:
        want("the pointer passing over was refused", any("handler" in l and said in l for l in log.splitlines()))
    if "settings" in ways:
        want("Settings' script was refused", "[SETTINGS] bluetooth: only from what a click runs" in log)
    pc.mouse(*(SETTINGS_YES if "settings" in ways else YES))
    want("a click answers it", pc.until("[BT] answered the code: yes", 5) and until(lambda: tv.stream == "streaming"))
    return pc.off(out + "/end3.png")


def main():
    kernel, out = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    os.makedirs(out, exist_ok=True)
    wifi.OUT = out
    disk = out + "/disk.img"
    open(out + "/users", "wb").write(base.OLD)
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--add", out + "/users=" + base.USERS], check=True, stdout=subprocess.DEVNULL)
    phones = Device("Kitchen Headphones", "00:1A:7D:00:00:01", 0x240418)
    tv = Device("Living Room TV", "00:1A:7D:00:00:02", 0x08043C, code=271828, says_name=False)
    phone = Device("Someone's phone", "00:1A:7D:00:00:03", 0x5A020C, code=111111)
    devices = [phones, tv, phone]

    pc, a = start(out, kernel, disk, devices)
    panel(pc)
    pc.mouse(X, BOTTOM)
    want("Search looks for devices", until(lambda: a.said("search"), 5))
    time.sleep(1.5)
    pc.show("found")
    pc.mouse(*near(0, 2))
    want("pairing ends the search", until(lambda: a.said("search cancelled"), 8) and not a.said("search ended"))
    want("headphones pair, and play", until(lambda: phones.stream == "streaming") and phones.key is not None)
    time.sleep(1)
    pc.show("playing")

    pc.mouse(X, BOTTOM - ROW)  # Search again
    until(lambda: a.log[-1][1] == "search", 5)
    pc.show("searching")
    sent, t = phones.packets, time.monotonic()
    want("a search ends by itself", until(lambda: a.said("search ended"), 15))
    rate = (phones.packets - sent) * 4 * 128 / (time.monotonic() - t)
    want("sound goes on while searching (%d of 48000 a second)" % rate, rate > 43000)

    time.sleep(1.5)
    pc.mouse(*near(0, 1))
    want("a TV's code is asked about", pc.until("confirmation asked (compare codes)"))
    time.sleep(0.8)
    pc.show("code")
    pc.mouse(*NO)
    want("the wrong code: not paired", until(lambda: a.said("refused Living Room TV"), 5) and tv.key is None)
    want("and said so", pc.until("said: Living Room TV wasn't paired", 5))
    want("the headphones play on", phones.stream == "streaming")
    panel(pc)
    pc.show("refused")
    at = len(pc.log())
    pc.mouse(*near(0, 1))
    want("asked again", pc.until("confirmation asked (compare codes)", 20, at))
    time.sleep(0.8)
    pc.mouse(*YES)
    want("the right code: paired, and it plays instead", until(lambda: tv.stream == "streaming") and phones.handle is None)

    panel(pc)
    phones.on = False
    pc.mouse(*paired(0, 2))
    want("headphones that are off: said so", pc.until("said: Kitchen Headphones didn't answer", 30))
    want("what played plays on", tv.stream == "streaming")
    time.sleep(0.8)
    pc.show("off")
    phones.on = True
    pc.mouse(*paired(0, 2))
    want("connected once they're on", until(lambda: phones.stream == "streaming") and tv.handle is None)
    time.sleep(1)
    pc.mouse(*paired(0, 2))
    want("Disconnect", until(lambda: phones.handle is None, 8))
    time.sleep(1)

    pc.mouse(X, 536)  # Settings
    time.sleep(3)
    pc.show("settings")
    pc.mouse(819, 196)  # Forget, the first
    want("Forget", pc.until("[BT] forgot Kitchen Headphones", 5))
    time.sleep(1)
    pc.show("forgotten")
    want("every packet was right", phones.bad == 0 and tv.bad == 0)
    log = pc.off(out + "/end1.png")
    kept = base.get(disk, KEYS) or b""
    want("only the TV's key is kept", kept.count(b"\n") == 1 and b"%s 4 Living Room TV" % tv.key.hex().encode() in kept)

    # The next start, with the keys where builds before 2026-12-30 had them.
    base.put(disk, KEYS, None)
    base.put(disk, OLD_KEYS, kept)
    tv.dropped()
    pc, a = start(out, kernel, disk, devices)
    want("the keys from an older build are read", pc.until("[BT] 1 paired device(s)", 15))
    panel(pc)
    pc.mouse(*paired(0, 1))
    want("connected without pairing again", until(lambda: tv.stream == "streaming") and not a.said("paired"))
    time.sleep(1)
    pc.mouse(*paired(0, 1))
    until(lambda: tv.handle is None, 8)
    time.sleep(1)
    tv.key = None
    pc.mouse(*paired(0, 1))
    want("a device that forgot this PC: said so", pc.until("said: Living Room TV no longer knows this PC", 15))
    time.sleep(0.8)
    pc.show("no-longer-known")
    log += pc.off(out + "/end2.png")
    want("the keys were moved", base.get(disk, KEYS) == kept and base.get(disk, OLD_KEYS) is None)
    want("nothing went wrong in the shell", "KERNEL PANIC" not in log and "[SHELL] error" not in log and "VSH ERROR" not in log)
    only_a_click(out, kernel, disk, devices, tv)
    print("%d failed" % len(wifi.bad) if wifi.bad else "all as expected")
    return 1 if wifi.bad else 0


if __name__ == "__main__":
    sys.exit(main())
