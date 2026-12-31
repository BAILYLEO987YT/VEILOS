#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- a home folder and what the desktop's own apps
do with it, in QEMU. Two parts at the same time; a third word runs only that
one. Pictures of each step go in OUTDIR.

  one   a PC with one account and an older VEILOS's shared desktop, whose
        files become its own; the Text Editor's Save and Open windows
  two   a PC with two, whose shared desktop stays where it is; Brave's icon in
        Start; the start-up partition isn't listed; a new account made in
        Settings, which signs in and has a desktop of its own; many windows
        on the taskbar (in the pictures)

KERNEL.img is a veilos-bios.img (tools/build.sh --release --bios). Needs QEMU,
mtools and Pillow. Takes about a minute. Exit status 0 if everything is as
expected."""
import importlib.util, os, re, subprocess, sys, time

from PIL import Image

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("wifi_run", REPO + "/tools/wifi_test/run.py")
wifi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wifi)
base, want = wifi.base, wifi.want
FOLDERS = ("Desktop", "Documents", "Downloads", "Music", "Pictures", "Videos")
# On a 1024 x 768 screen: "New account..." in Settings, Brave in Start, the
# File Manager's sidebar at "System disk" and at what would be under it, and
# the third account at the sign-in (after the guest's).
NEW, BRAVE = (844, 297), (135, 410, 190, 470)
SYSTEM, UNDER = (30, 178, 140, 192), (30, 200, 140, 226)
CARL = (377, 350)


class Pc(wifi.Pc):
    def search(self, text):
        self.key("meta_l-s")
        time.sleep(1.2)
        self.type(text)
        time.sleep(0.8)
        self.key("ret")
        time.sleep(1.8)

    def colours(self, name, *boxes):
        """The colours in parts of the screen."""
        self.show(name)
        picture = Image.open("%s/%02d-%s.png" % (wifi.OUT, wifi.Pc.pictures, name)).convert("RGB")
        return [{c for _, c in picture.crop(b).getcolors(1 << 16)} for b in boxes]


def disk_with(out, files, *more):
    disk, adds = out + "/disk.img", []
    for n, (guest, data) in enumerate(files.items()):
        with open("%s/file%d" % (out, n), "wb") as f:
            f.write(data)
        adds += ["--add", "%s/file%d=%s" % (out, n, guest)]
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", *adds, *more], check=True, stdout=subprocess.DEVNULL)
    return disk


def names(disk, folder):
    listed = base.mtools(disk, "mdir", "-b", "::" + folder).stdout.decode().splitlines()
    return {l.strip("/").rsplit("/", 1)[-1] for l in listed}


def one(kernel, out):
    boss = b"".join(l + b"\n" for l in base.OLD.splitlines() if b"user=ann" not in l)
    disk = disk_with(out, {
        base.USERS: boss,
        "/desktop/Shopping list.txt": b"milk\n",
        "/desktop/Trip/plan.txt": b"train\n",
        "/home/boss/personal.cfg": b"VPS1\nwallpaper=/desktop/Trip/sea.jpg\n",
    })
    pc = Pc(out, kernel, disk)
    pc.show("signed-in")
    pc.search("text editor")
    pc.type("hello")
    pc.key("ctrl-s")
    time.sleep(2)
    pc.show("save-as")
    pc.type("first")
    pc.key("ret")
    time.sleep(1.5)
    pc.key("alt-f4")
    time.sleep(1)
    pc.search("text editor")
    pc.key("ctrl-o")
    time.sleep(2)
    pc.show("open")
    pc.type("first.txt")
    pc.key("ret")
    time.sleep(1.5)
    # What was opened is what gets saved.
    pc.key("end")
    pc.type(" again")
    pc.key("ctrl-s")
    time.sleep(1.5)
    pc.show("opened")
    pc.key("alt-f4")
    time.sleep(1)
    # The same name for another: it asks.
    pc.search("text editor")
    pc.type("other")
    pc.key("ctrl-s")
    time.sleep(2)
    pc.type("first")
    pc.key("ret")
    time.sleep(1)
    pc.show("replace")
    pc.key("esc")
    time.sleep(0.5)
    pc.key("esc")
    time.sleep(1)
    pc.key("alt-f4")
    time.sleep(1)
    pc.key("n")
    time.sleep(1)
    pc.search("music")
    pc.key("ctrl-o")
    time.sleep(2)
    pc.show("music-open")
    pc.key("esc")
    time.sleep(1)
    log = pc.off(out + "/end.png")
    home = names(disk, "/home/boss")
    want("the home has its folders", home.issuperset(FOLDERS))
    desktop = names(disk, "/home/boss/Desktop")
    want("the shared desktop's files are boss's own", {"Shopping list.txt", "Trip"} <= desktop and not {"Shopping list.txt", "Trip"} & names(disk, "/desktop"))
    want("with what they had in them", base.get(disk, "/home/boss/Desktop/Trip/plan.txt") == b"train\n")
    want("the wallpaper is found where it went", b"wallpaper=/home/boss/Desktop/Trip/sea.jpg" in (base.get(disk, "/home/boss/personal.cfg") or b""))
    text = base.get(disk, "/home/boss/Documents/first.txt")
    want("saved, opened and saved again, and not replaced unasked (%r)" % text, text == b"hello again")
    return disk, log


def two(kernel, out):
    head = re.search(r'HEAD: &str = "([^"]*)"', open(REPO + "/src/sys/browser/release.rs").read())[1]
    disk = disk_with(out, {
        base.USERS: base.OLD,
        "/desktop/Shopping list.txt": b"milk\n",
        "/Program Files/Brave/veilos-browser.txt": (head + "\nversion=1.80.1\ninstalled=1700000000\nend\n").encode(),
    }, "--boot", kernel, "--add", REPO + "/storage/tests/w9gfx.exe=/Program Files/Brave/brave.exe")
    pc = Pc(out, kernel, disk)
    pc.key("meta_l")
    time.sleep(1.5)
    # (The stand-in's icon is red, the globe has none.)
    want("Start shows the browser's own icon", (255, 0, 0) in pc.colours("start", BRAVE)[0])
    pc.key("esc")
    pc.search("file manager")
    system, under = pc.colours("files", SYSTEM, UNDER)
    want("the start-up partition is there, and not listed", "partition 1" in pc.log() and len(system) > 20 and len(under) == 1)
    pc.key("alt-f4")
    pc.search("accounts and policies")
    pc.mouse(*NEW)
    time.sleep(1)
    pc.type("carl")
    pc.key("tab")
    pc.type("secret1")
    pc.key("tab")
    pc.type("secret2")
    pc.key("ret")
    time.sleep(1)
    pc.show("not-the-same")
    pc.key("backspace")
    pc.type("1")
    pc.key("ret")
    time.sleep(2)
    pc.show("made")
    for app in ("music", "clipboard", "logs", "task manager", "file manager"):
        pc.search(app)
    pc.show("six-windows")
    pc.search("terminal")
    pc.show("seven-windows")
    pc.search("sign out")
    time.sleep(3)
    pc.mouse(*CARL)
    time.sleep(1.5)
    pc.type("secret1")
    pc.key("ret")
    time.sleep(3)
    pc.type("secret22")
    pc.key("tab")
    pc.type("secret22")
    pc.key("ret")
    time.sleep(3)
    # Its saved keys: as they come, and on to the desktop.
    for _ in range(3):
        pc.key("ret")
        time.sleep(3)
    pc.show("carl")
    log = pc.off(out + "/end.png")
    want("an account made in Settings", b"carl" in base.names(base.get(disk, base.USERS)))
    want("the shared desktop's files are still everyone's", "Shopping list.txt" in names(disk, "/desktop") and "Shopping list.txt" not in names(disk, "/home/boss/Desktop"))
    for who in ("boss", "carl"):
        want(who + " has folders, and a way to them", names(disk, "/home/" + who).issuperset(FOLDERS) and "Shared desktop.lnk" in names(disk, "/home/%s/Desktop" % who))
    want("nobody's typed password is in the log", "secret" not in log)
    return disk, log


def main():
    kernel, out = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    if len(sys.argv) < 4:
        parts = [subprocess.Popen([sys.executable, __file__, kernel, out + "/" + p, p]) for p in ("one", "two")]
        return any([p.wait() for p in parts])
    wifi.OUT = out
    os.makedirs(out, exist_ok=True)
    disk, log = {"one": one, "two": two}[sys.argv[3]](kernel, out)
    want("no panic, and no script failed", "KERNEL PANIC" not in log and "[APPUI]" not in log)
    os.remove(disk)
    print("%s: %d not as expected" % (sys.argv[3], len(wifi.bad)))
    return bool(wifi.bad)


if __name__ == "__main__":
    sys.exit(main())
