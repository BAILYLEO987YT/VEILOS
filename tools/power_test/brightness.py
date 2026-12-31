#!/usr/bin/env python3
"""brightness.py KERNEL.img OUTDIR [PLAIN.img] -- the brightness kept over a
restart, in QEMU, with the made-up backlight of a `power-test` build
(src/gfx/backlight.rs), lit fully at every start as firmware leaves a real
one. PLAIN.img, a build without it, checks the dimmed picture instead.
Pictures go in OUTDIR.

The images are veilos-bios.img (tools/build.sh --bios [--features power-test]).
Needs QEMU, mtools and Pillow. Exit status 0 if everything is as expected."""
import importlib.util, os, re, subprocess, sys, threading, time, zlib

from PIL import Image, ImageStat

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("wifi_run", REPO + "/tools/wifi_test/run.py")
wifi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wifi)
base, want = wifi.base, wifi.want
BATTERY = (876, 748)  # in the tray, on a 1024 x 768 screen
KEPT, STATE = "/etc/brightness.cfg", "/etc/boot.state"


def new_disk(folder, files=()):
    os.makedirs(folder, exist_ok=True)
    with open(folder + "/users", "wb") as f:
        f.write(base.OLD)
    disk = folder + "/disk.img"
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--add", folder + "/users=" + base.USERS], check=True, stdout=subprocess.DEVNULL)
    for path, data in files:
        base.put(disk, path, data)
    return disk


def terminal(pc):
    pc.key("meta_l-s")
    time.sleep(1.5)
    pc.type("terminal")
    time.sleep(1.5)
    pc.key("ret")
    time.sleep(6)


def lights(log):
    return [int(v) for v in re.findall(r"\[LIGHT\] (\d+) of 1000", log)]


def next_safe(disk):
    """The next start in safe mode: the boot record says so."""
    text = base.get(disk, STATE)
    size = len(text)
    lines = text.split(b"crc=", 1)[1].split(b"\n", 1)[1].rstrip(b"\0 \n") + b"\n"
    assert b"next=normal\n" in lines
    lines = lines.replace(b"next=normal\n", b"next=safe\n")
    whole = b"VEILOS BOOT 1\ncrc=%08x\n" % zlib.crc32(lines) + lines
    base.put(disk, STATE, whole.ljust(size, text[-1:]))


def light(kernel, out):
    """A real backlight."""
    disk = new_disk(out)
    pc = wifi.Pc(out, kernel, disk)
    want("with nothing kept, the light is left alone", not lights(pc.log()) and "as kept" not in pc.log())
    pc.mouse(*BATTERY)
    pc.mouse(1024 - 8 - 320 + 96 + 66, 728 - 8 - 194 + 117)
    want("the slider: kept a second later", pc.until("[BACKLIGHT] 40% kept", 15))
    pc.show("slider")
    pc.key("esc")
    terminal(pc)
    pc.line("brightness 30")
    pc.until("[LIGHT] 300 of 1000", 10)
    log = pc.off(out + "/end.png")
    want("the last change is kept at power-off", base.get(disk, KEPT) == b"VBR1\nlevel=30\n")
    want("no fault", not re.search("PANIC|EXCEPTION", log))

    pc = wifi.Pc(out, kernel, disk)
    log = pc.log()
    want("the next start: 30% before the first picture", 0 < log.find("[LIGHT] 300 of 1000") < log.find("nt::objects::init"))
    want("and never anything else", set(lights(log)) == {300})
    pc.off(out + "/end2.png")

    next_safe(disk)
    pc = wifi.Pc(out, kernel, disk)
    log = pc.log()
    want("safe mode: as the firmware left it", "starting in safe mode" in log and not lights(log) and "as kept" not in log)
    pc.off(out + "/end3.png")
    want("and what was kept stays", base.get(disk, KEPT) == b"VBR1\nlevel=30\n")


def picture(kernel, out):
    """No backlight: the picture is dimmed, at the next start too."""
    mean = {}
    # Kept as no VEILOS writes it, too: at the lowest, or not at all.
    for name, kept in (("full", None), ("dim", b"VBR1\nlevel=40\n"), ("zero", b"VBR1\nlevel=0\n"), ("bad", b"level=40\n\xff")):
        folder = out + "/" + name
        disk = new_disk(folder, [(KEPT, kept)] if kept else [])
        pc = wifi.Pc(folder, kernel, disk)
        pc.off(folder + "/end.png")
        mean[name] = sum(ImageStat.Stat(Image.open(folder + "/end.png").convert("RGB")).mean)
        want(name + ": the file is left as it was", base.get(disk, KEPT) == kept)
        os.remove(disk)
    print("picture's mean light:", {k: round(v) for k, v in mean.items()})
    want("40% kept: the picture is dimmed", 0.3 < mean["dim"] / mean["full"] < 0.5)
    want("0% kept: still something to see", 0.05 < mean["zero"] / mean["full"] < 0.2)
    want("a damaged file: full", mean["bad"] / mean["full"] > 0.95)


def main():
    out = os.path.abspath(sys.argv[2])
    wifi.OUT = out
    os.makedirs(out, exist_ok=True)
    parts = [(light, sys.argv[1])] + [(picture, k) for k in sys.argv[3:4]]
    done = []

    def run(part, kernel):
        part(os.path.abspath(kernel), out + "/" + part.__name__)
        done.append(part)

    threads = [threading.Thread(target=run, args=p) for p in parts]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    sys.exit(1 if wifi.bad or len(done) < len(parts) else 0)


main()
