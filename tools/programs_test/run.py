#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- install programs in QEMU (tools/rig/installers),
find them in Start and Search, and remove them from Settings: an NSIS one, an
MSI package, and one whose uninstaller is gone. Pictures of each step go in
OUTDIR.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios). Needs QEMU and
mtools. Exit status 0 if everything is as expected."""
import atexit, importlib.util, os, re, subprocess, sys, time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("wifi_run", REPO + "/tools/wifi_test/run.py")
wifi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wifi)
base, want, bad = wifi.base, wifi.want, wifi.bad

MENU = "/ProgramData/Microsoft/Windows/Start Menu/Programs"
# Settings' button to fill the screen, then the first two Remove buttons.
MAXIMISE, FIRST, SECOND = (465, 379), (940, 261), (940, 318)
INSTALLERS = REPO + "/tools/rig/installers"


class Pc(wifi.Pc):
    def line(self, text):
        for c in text:
            self.key({":": "shift-semicolon", "\\": "backslash", "-": "minus", '"': "shift-apostrophe"}.get(c) or ("shift-" + c.lower() if c.isupper() else base.KEYS.get(c, c)))
        self.key("ret")

    def search(self, text, name, enter=True):
        self.key("meta_l-s")
        time.sleep(1.2)
        self.type(text)
        time.sleep(0.8)
        self.show(name)
        self.key("ret" if enter else "esc")
        time.sleep(1.5)

    def said(self, text, what, seconds=30):
        """`text` comes in the log after what was seen there last."""
        ok = self.until(text, seconds, self.seen)
        want(what, ok)
        if ok:
            self.seen = self.log().index(text, self.seen) + len(text)
        return ok

    seen = 0


def shortcut(target):
    """A .lnk to `target`, with its path as a relative one only."""
    text = target.encode("utf-16-le")
    head = (0x4C).to_bytes(4, "little") + bytes.fromhex("0114020000000000C000000000000046")
    head += (0x88).to_bytes(4, "little") + bytes(36) + (1).to_bytes(4, "little") + bytes(12)
    return head + (len(target)).to_bytes(2, "little") + text


def main():
    kernel = os.path.abspath(sys.argv[1])
    os.makedirs(OUT, exist_ok=True)
    disk = OUT + "/disk.img"
    open(OUT + "/users", "wb").write(base.OLD)
    adds = ["--add", OUT + "/users=" + base.USERS]
    for host, guest in (("hello-nsis.exe", "/n.exe"), ("hello-1.msi", "/m.msi")):
        adds += ["--add", "%s/%s=%s" % (INSTALLERS, host, guest)]
    # A shelf of programs, and what an installer adds that isn't one.
    UP = "..\\" * 6
    links = {"Program %02d" % n: "tests\\w2hello.exe" for n in range(1, 31)}
    links.update({"Uninstall Program 01": "tests\\w2hello.exe", "Read me": "README.TXT", "Left behind": "gone\\gone.exe"})
    for name, target in links.items():
        open(OUT + "/" + name + ".lnk", "wb").write(shortcut(UP + target))
        adds += ["--add", "%s/%s.lnk=%s/Shelf/%s.lnk" % (OUT, name, MENU, name)]
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M"] + adds, check=True, stdout=subprocess.DEVNULL)

    pc = Pc(OUT, kernel, disk)
    atexit.register(pc.p.kill)
    pc.key("meta_l")
    time.sleep(1.2)
    pc.show("start")
    for _ in range(9):
        pc.key("down")
    time.sleep(0.5)
    pc.show("start-scrolled")
    pc.key("esc")
    first = re.search(r"in Start: (.*)", pc.log())
    want("Start has the programs, not the rest of their menu", first and first[1].split(", ") == ["Program %02d" % n for n in range(1, 31)])
    pc.search("terminal", "terminal")
    pc.line("run /n.exe /S")
    pc.said("[PROGRAMS] in Start: Hello NSIS, Program 01,", "an NSIS program is in Start once installed")
    pc.line("msiexec /i c:\\m.msi /qn")
    pc.said("[PROGRAMS] in Start: Hello MSI, Hello NSIS, Program 01,", "and an MSI one")
    time.sleep(2)
    pc.search("hello", "search-hello", enter=False)
    pc.search("unin", "search-uninstall", enter=False)
    pc.search("hello nsis", "search-hello-nsis")
    want("Search's first is the program", pc.until("Program Files/HelloNSIS/hello.exe", 10, pc.seen))

    # Settings, as large as the screen.
    pc.search("installed programs", "search-installed")
    pc.mouse(*MAXIMISE)
    pc.show("settings")
    pc.mouse(*SECOND)
    want("one press removes nothing", "[PROGRAMS] removing" not in pc.log())
    pc.show("sure")
    pc.mouse(*SECOND)
    pc.said("[PROGRAMS] removing Hello NSIS: /Program Files/HelloNSIS/uninstall.exe", "the second runs its uninstaller")
    time.sleep(4)
    pc.show("uninstaller")
    pc.key("ret")
    pc.said("[PROGRAMS] in Start: Hello MSI, Program 01,", "it's out of Start")
    time.sleep(2)
    pc.key("ret")
    time.sleep(2)
    pc.mouse(*FIRST)
    pc.mouse(*FIRST)
    pc.said("[PROGRAMS] removing Hello MSI: ", "msiexec for the other")
    time.sleep(4)
    pc.show("msiexec")
    pc.key("ret")
    pc.said("[PROGRAMS] in Start: Program 01,", "that one too")
    time.sleep(3)
    pc.key("ret")
    time.sleep(1)
    pc.show("none-left")

    # One that lost its uninstaller.
    pc.search("terminal", "terminal")
    pc.line("run /n.exe /S")
    pc.said("[PROGRAMS] in Start: Hello NSIS, Program 01,", "installed again")
    time.sleep(3)
    pc.line("rmdir /s /q \"c:\\Program Files\\HelloNSIS\"")
    pc.said("[PROGRAMS] in Start: Program 01,", "its folder gone, it's out of Start")
    pc.search("installed programs", "search-installed")
    time.sleep(1)
    pc.show("leftover")
    pc.mouse(*FIRST)
    pc.mouse(*FIRST)
    pc.said("[PROGRAMS] Hello NSIS has no uninstaller: its entry goes", "its entry can be taken off")
    time.sleep(1.5)
    pc.show("leftover-gone")
    log = pc.off(OUT + "/end1.png")
    want("nothing left of the MSI one", base.get(disk, MENU + "/Hello MSI.lnk") is None and base.get(disk, "/Program Files/HelloMSI/hello.exe") is None)
    want("no stale part of the screen", "[DAMAGE] STALE" not in log)
    want("no panic", "KERNEL PANIC" not in log)
    print("%d not as expected" % len(bad))
    return bool(bad)


if __name__ == "__main__":
    OUT = wifi.OUT = os.path.abspath(sys.argv[2])
    sys.exit(main())
