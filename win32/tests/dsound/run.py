#!/usr/bin/env python3
"""run.py [--no-build] [--recording FILE.wav] -- dsound1.exe in QEMU, and
whether what the sound card played is what it asked for.

The program checks DirectSound's answers itself (dsound1.c). This looks at the
recording: the ten sounds it should hold, in order, each against the same
sound made here. --recording looks at one already made (on another system,
say) and runs nothing. Needs numpy besides what tools/test_rig.py does. Exit
status 0 if all is well.
"""
import argparse
import os
import subprocess
import sys

import numpy as np

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
RATE = 48000
problems = []


def tone(hz, frames, rate=RATE):
    return 12000 * np.sin(2 * np.pi * hz * np.arange(1, frames + 1) / rate)


def both(x):
    return np.stack([x, x], 1)


def split(sound):
    """The parts with a tenth of a second or more of silence between them."""
    loud = np.flatnonzero(np.abs(sound).max(1) > 8)
    if not len(loud):
        return []
    cuts = np.flatnonzero(np.diff(loud) > RATE // 10)
    return [sound[a:b + 1].astype(float) for a, b in zip(loud[np.r_[0, cuts + 1]], loud[np.r_[cuts, len(loud) - 1]])]


def check(name, ok, says):
    print("%-6s %-34s %s" % ("ok" if ok else "WRONG", name, says))
    if not ok:
        problems.append(name)


def level(heard, wanted):
    """How loud `heard` is next to `wanted`, best fit."""
    return float((heard * wanted).sum() / (wanted * wanted).sum())


def same(name, part, wanted):
    """`part` is `wanted`, sample for sample, at the system's volume. (The
    ends are found by loudness, so they may be a few samples off.)"""
    best = None
    size = min(len(part), len(wanted)) - 40
    if abs(len(part) - len(wanted)) > 40:
        check(name, False, "%d samples, not %d" % (len(part), len(wanted)))
        return 0
    for shift in range(-20, 21):
        a, b = part[max(0, -shift):][:size], wanted[max(0, shift):][:size]
        n = min(len(a), len(b))
        v = level(a[:n], b[:n])
        off = np.abs(a[:n] - v * b[:n]).max()
        if best is None or off < best[0]:
            best = off, v
    # The two roundings, to 16 bits and by the volume.
    check(name, best[0] <= 2.5, "%d samples, none more than %.1f from what was asked (of 32768)" % (len(part), best[0]))
    return best[1]


def pitch(x):
    """The strongest frequency, and the share of the power near it."""
    x = x - x.mean()
    f = np.abs(np.fft.rfft(x * np.hanning(len(x)))) ** 2
    k = int(f.argmax())
    return k * RATE / len(x), float(f[max(0, k - 4):k + 5].sum() / f.sum())


def judge(sound):
    parts = split(sound)
    if len(parts) != 10:
        check("ten sounds", False, "%d: %s s" % (len(parts), ", ".join("%.2f" % (len(p) / RATE) for p in parts)))
        return
    once, looped, streamed, faster, *levels, together, polled = parts

    volume = 1e-9 + same("once", once, np.stack([tone(440, 24000), tone(1000, 24000)], 1))

    # Whole passes of 5880 samples at 22,050 Hz, converted to 48 kHz.
    passes = len(looped) / (5880 * RATE / 22050)
    hz, pure = pitch(looped[:, 0])
    check("looped", abs(hz - 600) < 2 and pure > 0.98 and passes > 3.9 and abs(passes - round(passes)) < 0.01,
          "%.0f Hz, %.1f%% pure, %.2f passes" % (hz, 100 * pure, passes))

    halves = [np.stack([tone(300 + 100 * k, 12000), tone(1500 - 100 * k, 12000)], 1) for k in range(6)]
    same("streamed, six halves in order", streamed, np.concatenate(halves))

    # 500 Hz, then the same twice as fast.
    slow, _ = pitch(faster[2000:18000, 0])
    fast, _ = pitch(faster[-14000:-2000, 0])
    check("faster", abs(slow - 500) < 5 and abs(fast - 1000) < 5, "%.0f Hz, then %.0f Hz" % (slow, fast))

    plain = tone(800, 14400)
    for part, name, left, right in zip(levels, ("as it is", "6.02 dB down", "10 dB to the left", "right only"), (1, 0.5, 1, 0), (1, 0.5, 0.3162, 1)):
        n = min(len(part), len(plain))
        got = [np.sqrt(2 * (part[:n, c] ** 2).mean()) / 12000 / volume for c in (0, 1)]
        check("level: " + name, abs(got[0] - left) < 0.01 and abs(got[1] - right) < 0.01 and abs(n - 14400) < 40,
              "left %.3f, right %.3f" % tuple(got))

    # 400 and 1200 Hz at once; then 400 Hz alone, from the duplicate.
    first, then = together[2000:18000, 0], together[-16000:-2000, 0]
    share = lambda x, hz: abs(np.vdot(np.exp(2j * np.pi * hz * np.arange(len(x)) / RATE), x)) * 2 / len(x) / 6000 / volume
    got = share(first, 400), share(first, 1200), share(then, 400), share(then, 1200)
    check("together, then the duplicate", all(abs(g - w) < 0.03 for g, w in zip(got, (1, 1, 1, 0))), "%.2f and %.2f, then %.2f and %.2f" % got)

    same("polled, a 100 ms buffer", polled, both(tone(500, 48000)))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--no-build", action="store_true", help="use the kernel tools/test_rig.py already built")
    ap.add_argument("--recording", metavar="FILE")
    a = ap.parse_args()
    path = a.recording
    if not path:
        rig = [sys.executable, os.path.join(REPO, "tools", "test_rig.py"), "--run", "/tests/dsound1.exe", "--expect", "dsound1: all passed"]
        if subprocess.run(rig + (["--no-build"] if a.no_build else [])).returncode:
            problems.append("dsound1.exe")
        path = os.path.join(REPO, "target", "rig", "runs", "run", "sound.wav")
    # Past the header: QEMU, killed, leaves its lengths at 0.
    data = open(path, "rb").read()[44:]
    judge(np.frombuffer(data[:len(data) // 4 * 4], "<i2").reshape(-1, 2))
    print("dsound: " + ("FAILED: " + ", ".join(problems) if problems else "pass"))
    return bool(problems)


sys.exit(main())
