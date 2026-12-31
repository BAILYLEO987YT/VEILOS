#!/usr/bin/env python3
"""run.py KERNEL.img OUTDIR -- what a Native app may ask for, in QEMU with
sdk/tests/app_calls: a folder's list, the clipboard from code, keys going down
and up, and sound (what QEMU's sound card played is looked at). Pictures of
each step go in OUTDIR.

KERNEL.img is a veilos-bios.img (tools/build.sh --bios). Needs QEMU, mtools
and numpy. Exit status 0 if everything is as expected."""
import importlib.util, os, subprocess, sys, time

import numpy as np

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
spec = importlib.util.spec_from_file_location("programs_run", REPO + "/tools/programs_test/run.py")
programs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(programs)
wifi, base, want, bad = programs.wifi, programs.base, programs.want, programs.bad
base.KEYS["_"] = "shift-minus"


class Pc(programs.Pc):
    def hold(self, *keys, down=True):
        for k in keys:
            self.tell("input-send-event", events=[{"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": k}}}])
            time.sleep(0.15)

    def let_go(self, *keys):
        self.hold(*keys, down=False)

    def told(self, since):
        """What the app said from there on, a line each."""
        return [l.split("] ", 1)[1].rstrip() for l in self.log()[since:].splitlines() if l.startswith("[NATIVE ") and "] " in l]

    def gives(self, what, *lines, seconds=8, only=True):
        """The app says exactly these after `self.at` (or these among others)."""
        end = time.monotonic() + seconds
        while True:
            got = self.told(self.at)
            ok = got == list(lines) if only else all(l in got for l in lines)
            if ok or time.monotonic() > end:
                break
            time.sleep(0.2)
        want(what, ok)
        if not ok or os.environ.get("SAY"):
            print("    wanted %s\n    got    %s" % (list(lines), got))
        self.mark()

    def mark(self):
        time.sleep(0.3)
        self.at = len(self.log())


def sounds(path):
    """Each 50 ms of what was played: (the loudest frequency, how loud it is
    on the left, on the right)."""
    data = open(path, "rb").read()[44:]
    pcm = np.frombuffer(data[:len(data) // 4 * 4], "<i2").reshape(-1, 2).astype(float)
    n = 2400
    out = []
    for i in range(0, len(pcm) - n, n):
        part = pcm[i:i + n]
        spectrum = np.abs(np.fft.rfft(part * np.hanning(n)[:, None], axis=0)) * 4 / n
        top = int(spectrum.sum(axis=1).argmax())
        out.append((top * 48000 // n, spectrum[top][0], spectrum[top][1]))
    return out


def main():
    kernel = os.path.abspath(sys.argv[1])
    os.makedirs(OUT, exist_ok=True)
    disk, played = OUT + "/disk.img", OUT + "/played.wav"
    open(OUT + "/users", "wb").write(base.OLD)
    subprocess.run([sys.executable, REPO + "/tools/mkdisk.py", disk, "--size", "512M", "--add", OUT + "/users=" + base.USERS], check=True, stdout=subprocess.DEVNULL)
    pc = Pc(OUT, kernel, disk, extra=("-audiodev", "wav,id=sound,path=%s,out.frequency=48000,out.channels=2,out.format=s16" % played,
                                      "-device", "intel-hda", "-device", "hda-output,audiodev=sound"))
    pc.search("terminal", "terminal")
    pc.at = 0
    pc.line("run /tests/app_calls/app_calls.exe")
    pc.gives("folders are listed; what can't be says why",
             "list: 40 of 40, ordered 1, sizes 1", "list ..: this folder in it 1", "list gone: VEIL_NOT_FOUND", "list a file: VEIL_INVALID_ARGUMENT",
             "list the vault: VEIL_INVALID_ARGUMENT", "list past the end: 0", "clipboard with no window: VEIL_DENIED",
             "three channels: VEIL_INVALID_ARGUMENT", "write left.wav: ok", "ready", seconds=40)
    time.sleep(1.5)
    pc.show("app")

    # Keys.
    pc.mark()
    pc.hold("a")
    pc.let_go("a")
    pc.gives("a key goes down, types and comes up", "down a", "typed a", "up a")
    pc.hold("left")
    time.sleep(0.3)
    pc.hold("up")
    pc.let_go("up", "left")
    pc.gives("two keys held at once, each let go", "down left", "moving 1", "typed left", "down up", "typed up", "up up", "up left", "moving 0")
    pc.hold("shift", "a")
    pc.let_go("a", "shift")
    pc.gives("Shift with a letter", "down shift +shift", "down a +shift", "typed A +shift", "up a +shift", "up shift")
    pc.hold("ctrl", "s")
    pc.let_go("s", "ctrl")
    pc.gives("Ctrl with a letter types nothing", "down ctrl +ctrl", "down s +ctrl", "up s +ctrl", "up ctrl")
    pc.hold("shift", "shift_r")
    pc.let_go("shift")
    pc.gives("one Shift of two let go: still held", "down shift +shift", "down shift again +shift")
    pc.let_go("shift_r")
    pc.gives("then the other", "up shift")
    pc.hold("spc", "ret", "7", "kp_5")
    pc.let_go("spc", "ret", "7", "kp_5")
    pc.gives("their names", "down space", "down enter", "down 7", "down pad_5", "up pad_5", "up space", "up enter", "up 7", only=False)

    # Lost to another window while held.
    pc.hold("left")
    time.sleep(0.2)
    pc.mark()
    pc.key("meta_l")
    pc.gives("Start takes the keyboard: a held key is let go", "up left", "moving 0", only=False)
    pc.let_go("left")
    pc.key("esc")
    time.sleep(1)

    # The clipboard.
    pc.mark()
    pc.key("ctrl-shift-c")
    pc.gives("text is copied", "copy: ok", only=False)
    pc.key("ctrl-v")
    time.sleep(1)
    want("and pasted, its two lines", "clipboard: [two\nlines \u00e9]" in open(pc.log_path, encoding="utf-8", errors="replace").read()[pc.at:].replace("\r", ""))
    pc.mark()
    pc.key("f1")
    time.sleep(0.5)
    pc.key("alt-tab")
    pc.gives("not while another window is used", "clipboard in the background: VEIL_DENIED", only=False)
    pc.show("background")
    # Copied by the app, pasted in the Terminal.
    pc.key("alt-tab")
    time.sleep(1)

    # Sound.
    pc.mark()
    pc.key("f2")
    time.sleep(1)
    pc.key("f3")
    time.sleep(3)
    pc.key("f4")
    time.sleep(0.6)
    pc.key("f5")
    time.sleep(1.6)
    pc.gives("sounds start and stop", "play 1", "loop 1", "stopped 1", "wav 1", only=False)
    pc.key("f6")
    pc.gives("a stream takes samples as it plays", "stream: VEIL_OK, 96000 written, queued at most a fifth of a second 1",
             "stream: all of it was heard 1", "stream odd length: VEIL_INVALID_ARGUMENT", "stream close: ok", "stream closed: VEIL_BAD_HANDLE", only=False)
    pc.key("f7")
    pc.gives("as many voices as there may be", "voices 32, one more after a stop 1, none once it is freed 1", only=False)

    # A field has the keyboard.
    pc.tell("send-key", keys=[{"type": "qcode", "data": "tab"}])
    time.sleep(0.6)
    pc.mark()
    pc.hold("b")
    pc.let_go("b")
    pc.gives("a field's keys stay the field's", "field [b]")
    pc.show("field")

    pc.key("alt-f4")
    pc.gives("the app closes", "over", only=False)

    # Without the abilities, and a window that asked for nothing new.
    time.sleep(1)
    pc.mark()
    pc.line("run /tests/app_calls/app_plain.exe")
    pc.gives("without the abilities, each is refused", "plain list: VEIL_DENIED", "plain sound: VEIL_DENIED", "plain unknown flag: VEIL_INVALID_ARGUMENT", "plain ready", seconds=20)
    time.sleep(1.5)
    pc.mark()
    pc.key("shift-a")
    pc.gives("a window that didn't ask gets what it always got", "plain typed A, flags 0", "plain clipboard: VEIL_DENIED")
    pc.key("alt-f4")

    log = pc.off(OUT + "/end.png")
    heard = sounds(played)
    def ms(hz, test=lambda l, r: abs(l - r) < 200):
        return 50 * sum(abs(f - hz) <= 20 and max(l, r) > 500 and test(l, r) for f, l, r in heard)
    print("  heard: 440 Hz %d ms, 1000 Hz %d ms, 1500 Hz (left) %d ms, 700 Hz %d ms" % (ms(440), ms(1000), ms(1500, lambda l, r: r < 100), ms(700)))
    want("the note was heard", 300 <= ms(440) <= 650)
    want("the loop went on past its end until it was stopped", 2000 <= ms(1000) <= 5500)
    want("the WAV file was heard, on the left alone", 850 <= ms(1500, lambda l, r: r < 100) <= 1050)
    want("the stream was heard whole", 850 <= ms(700) <= 1050)
    want("no panic", "KERNEL PANIC" not in log)
    os.remove(disk)
    print("%d not as expected" % len(bad))
    return bool(bad)


if __name__ == "__main__":
    OUT = programs.OUT = wifi.OUT = os.path.abspath(sys.argv[2])
    sys.exit(main())
