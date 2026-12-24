#!/usr/bin/env python3
"""The installer's tests: see README.md."""
import subprocess
import sys
import time
import traceback
from concurrent.futures import ThreadPoolExecutor

from disks import *
from vm import VM, T

ENDED = ("[INSTALL] DONE", "[INSTALL] FAILED")
# Never copied to another disk (install.rs, stays_here).
STAYS = {"etc/keys/node.key", "etc/boot.state", "etc/drivers.off", "etc/recovery/1/config.vsh"}
KEPT = ("etc", "home", "var", "tmp", "net", "config.vsh")


def check(ok, what):
    if not ok:
        raise AssertionError(what)


def both(f):
    return {f"{f.__name__}-{k}": (lambda k=k: f(k)) for k in ("uefi", "bios")}


# -----| the window |-----

def window(v):
    """Open it, and pick the first disk."""
    v.search("install")
    v.key("down")


def erase(v):
    """Erase and install, on the disk picked. Where the log was before."""
    v.key("tab")
    v.key("ret")
    time.sleep(.4)
    for k in ("tab", "spc", "tab"):
        v.key(k)
    time.sleep(.2)
    n = len(v.log())
    v.key("ret")
    return n


def update(v):
    v.key("tab")
    v.key("ret")
    time.sleep(.5)
    v.key("tab")
    n = len(v.log())
    v.key("ret")
    return n


def ended(v, n, shot=None):
    v.wait(*ENDED, after=n)
    time.sleep(.8)
    if shot:
        v.shot(shot)
    return [l for l in v.log()[n:].splitlines() if l.startswith(ENDED)][-1]


def started(v, n=0):
    return "[INSTALL] starting" in v.log()[n:]


def starts_alone(name, kind, image):
    """The disk by itself: it starts, and its user can sign in."""
    disk = copy(os.path.basename(image)[:-4], name)
    with VM(name, kind, [disk]) as v:
        v.sign_in()
        v.search("terminal")
        for line in ("tz", "users", "ls /home/sam"):
            v.term(line)
        v.shot(name)
        check("/ is disk d0" in v.log(), "/ isn't the new disk")
        v.power_off()
    record = get(disk, "/etc/boot.state")
    check("starts=0" in record and "desktops=0" in record and "fail=" not in record, "a failed start is on record:\n" + record)


# -----| cases |-----

def prepare(kind):
    """ready-KIND: this build with a user, a changed setting and files.
    stick-KIND: the newer build, with another user."""
    for user, build, name in (("sam", "this", "ready"), ("kim", "newer", "stick")):
        img = copy(f"{build}-{kind}", f"{name}-{kind}")
        with VM(f"prepare-{name}-{kind}", kind, [img]) as v:
            v.first_start(user)
            if user == "sam":
                v.search("terminal")
                v.term("tz set tokyo")
                v.term("mkdir /home/sam/kept")
            v.power_off()
        if user == "sam":
            put(img, "Dear me, keep this.\n" * 500, "/home/sam/letter.txt")


def install(kind):
    """Over a disk with other systems on it; then that disk alone."""
    src, dst, small = copy(f"ready-{kind}", f"in-src-{kind}"), windows(f"installed-{kind}", kind), blank(f"in-small-{kind}", 1024)
    for p in ("etc/drivers.off", "etc/recovery/1/config.vsh"):  # the others are there already
        put(src, "veilos nosuch\n", "/" + p)
    before = outside_volume(src), md5(small)
    with VM(f"in-{kind}", kind, [src, dst, small]) as v:
        v.sign_in()
        window(v)
        v.shot(f"in-{kind}-choose")
        n = erase(v)
        end = ended(v, n, f"in-{kind}-end")
    check("DONE" in end and "on again there: nosuch" in end, end)
    check((outside_volume(src), md5(small)) == before, "another disk changed")
    a, b = tree(src, f"in-a-{kind}"), tree(dst, f"in-b-{kind}")
    check(STAYS <= set(a), f"not on the source, so nothing is tested: {STAYS - set(a)}")
    check(not STAYS & set(b), f"copied, but this PC's: {STAYS & set(b)}")
    wrong = [p for p in set(a) | set(b) if a.get(p) != b.get(p) and p not in STAYS]
    check(not wrong and "home/sam/letter.txt" in b, f"files differ: {wrong}")
    check(not damage(dst), damage(dst))
    starts_alone(f"in-alone-{kind}", kind, dst)


def updated(kind):
    """The installed disk, from the newer build, whose kernel is bigger."""
    other = "bios" if kind == "uefi" else "uefi"
    src, dst = copy(f"stick-{kind}", f"up-src-{kind}"), copy(f"installed-{kind}", f"up-{kind}")
    refused = [copy(f"ready-{other}", f"up-other-{kind}"), copy(f"ready-{kind}", f"up-tight-{kind}")]
    sums, before, boot = [md5(r) for r in refused], tree(dst, f"up-a-{kind}"), parts(dst)[-2]
    with VM(f"up-{kind}", kind, [src, dst] + refused) as v:
        v.sign_in()
        window(v)
        n = update(v)
        end = ended(v, n, f"up-{kind}-end")
        check("DONE" in end, end)
        n = len(v.log())
        v.search("terminal")
        for d in ("d2", "d3"):  # the other boot kind; no room for the kernel
            v.term("update " + d)
        v.shot(f"up-{kind}-refused")
        check(not started(v, n), "an update that can't work was started")
    check([md5(r) for r in refused] == sums, "a refused disk changed")
    after, new = tree(dst, f"up-b-{kind}"), tree(src, f"up-c-{kind}")
    lost = [p for p, h in before.items() if p.split("/")[0].lower() in KEPT and after.get(p) != h]
    check(not lost, f"the users' files changed: {lost}")
    check(not STAYS & (set(after) - set(before)), "the stick's own files were added")
    system = lambda t: {p: h for p, h in t.items() if p.lower().startswith("system/")}
    check(system(after) == system(new), "/system isn't the new build's")
    check(parts(dst)[-2][1] > boot[1], "the boot partition didn't grow")
    check(not damage(dst), damage(dst))
    starts_alone(f"up-alone-{kind}", kind, dst)


def protected():
    dst = windows("protected", "uefi")
    before = md5(dst)
    with VM("protected", "uefi", [copy("ready-uefi", "protected-src"), faulty("protected", dst)]) as v:
        v.sign_in()
        window(v)
        end = ended(v, erase(v), "protected-end")
    check("FAILED" in end and "Nothing on D1 was changed" in end, end)
    check(md5(dst) == before, "the disk changed")


def badsector():
    dst = windows("badsector", "bios")
    with VM("badsector", "bios", [copy("ready-bios", "badsector-src"), faulty("badsector", dst, 580000)]) as v:
        v.sign_in()
        window(v)
        end = ended(v, erase(v), "badsector-end")
    check("FAILED" in end and "D1 has been erased" in end, end)
    check(no_table(dst), "a partition table is left")


def badupdate():
    """An update that fails half way, then the same again without the fault."""
    src, dst = copy("stick-bios", "badupdate-src"), copy("installed-bios", "badupdate")
    before = tree(dst, "badupdate-a")
    for disk, want in ((faulty("badupdate", dst, parts(dst)[-1][0] + 125000), "FAILED"), (dst, "DONE")):
        with VM("badupdate", "bios", [src, disk]) as v:
            v.sign_in()
            window(v)
            end = ended(v, update(v), "badupdate-" + want)
        check(want in end, end)
    after = tree(dst, "badupdate-b")
    check(all(after.get(p) == h for p, h in before.items() if p.split("/")[0].lower() in KEPT), "users' files changed")
    check(not damage(dst), damage(dst))


def cancel():
    """Enter held from starting it doesn't cancel; Cancel does. Then again,
    with the window closed."""
    dst = blank("cancel", 4096)
    with VM("cancel", "uefi", [copy("ready-uefi", "cancel-src"), slow(dst)]) as v:
        v.sign_in()
        window(v)
        n = erase(v)
        time.sleep(3)
        v.key("ret")
        time.sleep(.6)
        check("FAILED" not in v.log()[n:], "Enter cancelled it")
        v.key("tab")
        v.key("ret")
        end = ended(v, n)
        check("Cancelled" in end and no_table(dst), end)
        v.key("tab")
        v.key("ret")
        time.sleep(1)
        v.key("down")
        n = erase(v)
        time.sleep(2)
        v.key("alt", "f4")
        end = ended(v, n, "cancel-notification")
        check("DONE" in end, end)


def unplug():
    dst = blank("unplug", 4096)
    usb = ["-drive", f"id=uk,if=none,{slow(dst)}", "-device", "usb-storage,id=us,drive=uk,bus=xh.0"]
    with VM("unplug", "uefi", [copy("ready-uefi", "unplug-src")], usb) as v:
        v.sign_in()
        window(v)
        n = erase(v)
        v.wait("made a", after=n)
        time.sleep(2)
        v.cmd("device_del", id="us")
        end = ended(v, n, "unplug-end")
        check("FAILED" in end and "unplugged" in end, end)


def exfat():
    """A stick with no partition table: named, and refused while in use."""
    dst = blank("exfat", 4096)
    sh("mkfs.exfat", dst)
    with VM("exfat", "bios", [copy("ready-bios", "exfat-src"), dst]) as v:
        v.sign_in()
        v.search("terminal")
        v.term("volume /mnt/d1p0 write on")
        check("writing turned on" in v.log(), "writing wasn't turned on")
        v.term("install d1 erase")
        window(v)
        v.shot("exfat")
        erase(v)
        time.sleep(1)
        check(not started(v), "a disk in use was erased")


def same():
    """The installed disk beside the one it came from: neither is erased."""
    with VM("same", "uefi", [copy("ready-uefi", "same-src"), copy("installed-uefi", "same")]) as v:
        v.sign_in()
        check("the same kernel is also on d1" in v.log(), "not the same build: run `install` first")
        v.search("terminal")
        for d in ("d0", "d1"):
            v.term(f"install {d} erase")
        v.shot("same")
        check(not started(v), "a disk VEILOS may be running from was erased")


def guest():
    dst = blank("guest", 4096)
    with VM("guest", "uefi", [copy("ready-uefi", "guest-src"), dst]) as v:
        v.wait("gui_refresh_task started", t=120)
        time.sleep(3)
        v.key("right")
        v.key("ret")
        time.sleep(1)
        v.key("ret")
        v.wait("signed in", t=20)
        time.sleep(12)
        window(v)
        v.shot("guest")
        erase(v)
        v.search("terminal")
        v.term("install d1 erase")
        check(not started(v), "a guest installed VEILOS")


def nvme():
    """Performance Mode, onto an NVMe disk with hardly any room."""
    dst = blank("nvme", 2200)
    dev = ["-drive", f"id=nv,if=none,file={dst},format=raw", "-device", "nvme,drive=nv,serial=n1,bootindex=9"]
    with VM("nvme", "uefi", [copy("ready-uefi", "nvme-src")], dev) as v:
        v.sign_in()
        v.search("terminal")
        v.term("mode performance")
        window(v)
        end = ended(v, erase(v), "nvme-end")
        check("DONE" in end, end)
    check(not damage(dst), damage(dst))
    with VM("nvme-alone", "uefi", [], dev) as v:
        v.sign_in()
        check("/ is disk nvme0" in v.log(), "/ isn't the new disk")


def restart():
    """Asked for half way (Start, twice), it waits for the end."""
    dst = blank("restart", 4096)
    with VM("restart", "bios", [copy("ready-bios", "restart-src"), slow(dst)], ["-no-reboot"]) as v:
        v.sign_in()
        window(v)
        n = erase(v)
        time.sleep(3)
        v.key("meta_l")
        time.sleep(.8)
        v.click(52, 675)
        v.click(52, 675)
        time.sleep(1)
        v.shot("restart")
        check("[SESSION] Restart" in v.log(), "Restart wasn't asked for: has the Start menu moved?")
        check(not any(e in v.log()[n:] for e in ENDED), "it ended too soon to tell")
        v.p.wait(60)
        check("[INSTALL] DONE" in v.log()[n:], "it restarted before the end")
    check(not damage(dst), damage(dst))


def sleep():
    dst = blank("sleep", 4096)
    with VM("sleep", "bios", [copy("ready-bios", "sleep-src"), slow(dst)]) as v:
        v.sign_in()
        window(v)
        n = erase(v)
        time.sleep(2.5)
        v.key("meta_l")
        time.sleep(.8)
        v.click(45, 643)
        v.shot("sleep")
        end = ended(v, n)
        check("DONE" in end and "[SLEEP] going to sleep" not in v.log(), end)
    check(not damage(dst), damage(dst))


def mouse():
    """The window with the mouse alone, and Restart now."""
    dst = blank("mouse", 4096)
    with VM("mouse", "uefi", [copy("ready-uefi", "mouse-src"), dst], ["-no-reboot"]) as v:
        v.sign_in()
        v.search("install")
        v.click(740, 120)
        v.click(925, 335)   # Erase and install...
        v.click(925, 335)   # Erase and install, not ticked yet
        check(not started(v), "it started without the tick")
        v.click(540, 293)
        v.shot("mouse")
        v.click(925, 335)
        end = ended(v, 0)
        check("DONE" in end, end)
        try:
            v.click(955, 335)
        except (OSError, ValueError):
            pass  # Restarted (QEMU gone) before the button was let go.
        v.p.wait(30)
        check("[SESSION] Restart" in v.log(), "Restart now didn't restart")


# `installed-KIND` comes from install; the second list needs it.
FIRST = {**both(install), "protected": protected, "badsector": badsector, "cancel": cancel, "unplug": unplug, "exfat": exfat,
         "guest": guest, "nvme": nvme, "restart": restart, "sleep": sleep, "mouse": mouse}
THEN = {**{f"update-{k}": (lambda k=k: updated(k)) for k in ("uefi", "bios")}, "badupdate": badupdate, "same": same}


def run(cases):
    def one(item):
        t = time.time()
        try:
            item[1]()
            result = "PASS"
        except Exception as e:
            result = "FAIL " + (str(e) if isinstance(e, AssertionError) else traceback.format_exc()[-1500:])
        print(f"{item[0]:<16} {time.time() - t:4.0f} s  {result}", flush=True)
        return result == "PASS"
    with ThreadPoolExecutor(2) as pool:
        return all(list(pool.map(one, cases.items())))


def main():
    names = sys.argv[1:]
    if names == ["-l"]:
        print(*FIRST, *THEN)
        return 0
    if names == ["prepare"]:
        return not run(both(prepare))
    unknown = [n for n in names if not any(c.split("-")[0] == n or c == n for c in {**FIRST, **THEN})]
    if unknown:
        sys.exit(f"no such case: {unknown} (-l lists them)")
    wanted = lambda cases: {c: f for c, f in cases.items() if not names or c in names or c.split("-")[0] in names}
    first = run(wanted(FIRST))
    return not (run(wanted(THEN)) and first)


sys.exit(main())
