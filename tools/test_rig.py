#!/usr/bin/env python3
"""test_rig.py [TARGET ...] -- how far do browsers get on VEILOS?

Boots VEILOS in QEMU once for each target, starts one Windows program in it,
and says how far it got and what stopped it (BROWSER_DESIGN.md, stage B0):

    python3 tools/test_rig.py                    every target
    python3 tools/test_rig.py node chrome        these ones
    python3 tools/test_rig.py --list
    python3 tools/test_rig.py --run /tests/w1test.exe --expect 'W1 passed'
    python3 tools/test_rig.py --run /app/a.exe --args '-v' --add ~/app=/app

Exit status: 0 if every target did what it should.

It builds a kernel that starts what QEMU tells it to (tools/build.sh
--autorun), downloads the pinned browser builds the targets need (about 720 MB
for all of them, checked against the hashes below), and makes a disk of them
and storage/. All of it is kept in target/rig/; each run's whole serial log
and last screen are in target/rig/runs/TARGET/.

Needs QEMU, Python 3.9 and the Rust toolchains in README.md.
"""
import argparse
import concurrent.futures
import dataclasses
import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import time
import urllib.request
import zipfile

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RIG = os.path.join(REPO, "target", "rig")
SOURCES = os.path.join(REPO, "tools", "rig")
CHROMIUM = "https://storage.googleapis.com/chromium-browser-snapshots/Win_x64/1779442/"

# What a target can need: name -> (URL, SHA-256, folder in the zip or None for
# a plain file, path on the disk).
DOWNLOADS = {
    "chrome": (CHROMIUM + "chrome-win.zip", "043caaaddedf91cc416a1e42afc357cf2f9420123575ad77aa12f93291995125",
               "chrome-win", "/rig/chrome"),
    "content_shell": (CHROMIUM + "content-shell.zip", "3ede4bff83e2b9b9a71766e9ce7c29cf002ca8dafb82e0620550f3afa5492e54",
                      "content-shell", "/rig/content_shell"),
    "node": ("https://nodejs.org/dist/v26.15.1/win-x64/node.exe", "b1ace379282a421fdd144e7b4b6870bec23daba268f8919e3405b307d7c5500e",
             None, "/rig/node/node.exe"),
}


@dataclasses.dataclass
class Target:
    about: str
    run: str
    args: str = ""
    # It did what it should when all of these are in what it logged.
    expect: tuple = ()
    # On the way there, in order: (what it got to, what the log then says).
    steps: tuple = ()
    needs: str = None
    # A GUI program has no standard output; give it one, and log it.
    stdout: bool = False
    timeout: int = 120


# The account the programs run as: an ordinary user with no password, signed in
# by itself (UserDatabase::auto_login_user), so the first-boot setup isn't in
# front of their windows and they have a real user's rights, not more.
ACCOUNTS = ("# VEILOS users v2 - do not edit by hand\n@setup=done\n"
            "user=rig\trole=Standard\tuid=1000\thome=/home/rig\tflags=eak\tsteps=\n")

BROWSER_FLAGS = "--no-sandbox --disable-gpu --enable-logging=stderr --user-data-dir=C:\\home\\rig\\profile"
NODE_CHECKS = ("console.log", "jit", "wasm", "fs", "timer", "worker", "tcp", "pipe", "fork")

TARGETS = {
    "ptr1": Target(
        "bad addresses given to the kernel (win32/tests/w44): the rig's own check",
        "/tests/ptr1.exe", expect=(r"ptr1: pass",)),
    "node": Target(
        "Node 26: V8, workers, sockets, pipes and child processes, without a browser",
        "/rig/node/node.exe", "C:\\rig\\node.js", needs="node",
        expect=tuple(r"rig: %s ok" % re.escape(c) for c in NODE_CHECKS),
        steps=(("JavaScript running", r"rig: jit ok"),)),
    "content_shell": Target(
        "Chromium's engine in one process, showing a page",
        "/rig/content_shell/content_shell.exe", "--single-process " + BROWSER_FLAGS + " file:///C:/rig/page.html",
        needs="content_shell", stdout=True, expect=(r"rig page 42",)),
    "chrome": Target(
        "Chromium, headless: load a page and print it",
        "/rig/chrome/chrome.exe", "--headless --dump-dom " + BROWSER_FLAGS + " file:///C:/rig/page.html",
        needs="chrome", stdout=True, expect=(r"<p id=\"p\">rig page 42</p>",),
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "),)),
}

EXIT_NAMES = {
    0x80000003: "breakpoint: a failed check in the program",
    0xC0000005: "access violation",
    0xC000001D: "illegal instruction",
    0xC00000FD: "stack overflow",
    0xC0000135: "DLL not found",
    0xC0000139: "missing function",
    0xC0000409: "fail-fast",
}


def say(text):
    print(text, flush=True)


# -----| the kernel, the downloads and the disk |-----

def toolchain():
    """The nightly CI pins, unless the caller chose one."""
    if "RUSTUP_TOOLCHAIN" not in os.environ:
        with open(os.path.join(REPO, ".github", "workflows", "release.yml")) as f:
            os.environ["RUSTUP_TOOLCHAIN"] = re.search(r"^\s*RUSTUP_TOOLCHAIN: (\S+)", f.read(), re.M).group(1)


def build_kernel():
    toolchain()
    log = os.path.join(RIG, "build.log")
    say("building the kernel...")
    with open(log, "w") as f:
        r = subprocess.run(["sh", os.path.join(REPO, "tools", "build.sh"), "--bios", "--autorun"], stdout=f, stderr=subprocess.STDOUT)
    if r.returncode:
        with open(log) as f:
            sys.exit("the kernel didn't build (%s):\n%s" % (log, "".join(f.readlines()[-30:])))


def kernel_image():
    return os.path.join(REPO, "target", "autorun", "x86_64-unknown-none", "debug", "veilos-bios.img")


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def fetch(name):
    """The download `name`, unpacked: its path here."""
    url, want, folder, _ = DOWNLOADS[name]
    # The hash names the folder, so a new pin is a new download.
    home = os.path.join(RIG, "downloads", "%s-%s" % (name, want[:12]))
    result = os.path.join(home, folder or os.path.basename(url))
    if os.path.exists(result):
        return result
    os.makedirs(home, exist_ok=True)
    part = os.path.join(home, "download.part")
    if not os.path.exists(part) or sha256(part) != want:
        say("downloading %s..." % url)
        with urllib.request.urlopen(url) as src, open(part, "wb") as dst:
            shutil.copyfileobj(src, dst, 1 << 20)
        got = sha256(part)
        if got != want:
            os.remove(part)
            sys.exit("%s: its SHA-256 is %s, not %s" % (url, got, want))
    if folder:
        unpacked = os.path.join(home, "unpacking")
        shutil.rmtree(unpacked, ignore_errors=True)
        with zipfile.ZipFile(part) as z:
            z.extractall(unpacked)
        os.rename(os.path.join(unpacked, folder), result)
        shutil.rmtree(unpacked)
        os.remove(part)
    else:
        os.rename(part, result)
    return result


def make_disk(needs, adds):
    disk = os.path.join(RIG, "disk.img")
    accounts = os.path.join(RIG, "users2.vdb")
    with open(accounts, "w", newline="\n") as f:
        f.write(ACCOUNTS)
    command = [sys.executable, os.path.join(REPO, "tools", "mkdisk.py"), disk, "--size", "4G", "--add", SOURCES + "=/rig", "--add", accounts + "=/etc/users2.vdb"]
    for name in needs:
        command += ["--add", "%s=%s" % (fetch(name), DOWNLOADS[name][3])]
    for spec in adds:
        command += ["--add", spec]
    subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
    return disk


# -----| one run |-----

def screenshot(qmp, name):
    """Have QEMU write its screen to `name`, in its own folder."""
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(10)
            s.connect(qmp)
            answers = s.makefile("r")
            answers.readline()  # the greeting
            for command in ({"execute": "qmp_capabilities"},
                            {"execute": "screendump", "arguments": {"filename": name, "format": "png"}}):
                s.sendall(json.dumps(command).encode())
                while (answer := json.loads(answers.readline())) and "event" in answer:
                    pass
                if "error" in answer:
                    say("no screenshot: " + answer["error"]["desc"])
    except (OSError, ValueError) as e:
        say("no screenshot: %s" % e)


def boot(name, target, disk, options):
    """Run `target` in a VM: (its serial log, whether time ran out)."""
    home = os.path.join(RIG, "runs", name)
    shutil.rmtree(home, ignore_errors=True)
    os.makedirs(home)
    serial = os.path.join(home, "serial.log")
    request = ["run=" + target.run, "args=" + target.args]
    if target.stdout:
        request.append("stdout=log")
    if options.trace:
        request.append("env=VEILOS_TRACE_SYSCALLS=1")
    if options.performance:
        request.append("mode=performance")
    if options.zero:
        request.append("env=VEILOS_MISSING_CALLS=zero")
    with open(os.path.join(home, "request"), "w") as f:
        f.write("\n".join(request))
    open(serial, "w").close()

    qemu = subprocess.Popen(
        ["qemu-system-x86_64", "-cpu", "qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+rdrand", "-smp", str(options.cpus), "-m", options.memory,
         "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none", "-no-reboot",
         # Snapshots: the images are shared, and every run starts from them.
         "-drive", "format=raw,snapshot=on,file=" + kernel_image(),
         "-drive", "id=disk,if=none,format=raw,snapshot=on,file=" + disk,
         "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0",
         "-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0",
         "-fw_cfg", "name=opt/veilos/autorun,file=request",
         "-qmp", "unix:qmp,server=on,wait=off", "-serial", "file:serial.log"],
        cwd=home, stdin=subprocess.DEVNULL, stdout=open(os.path.join(home, "qemu.log"), "w"), stderr=subprocess.STDOUT)
    end = time.monotonic() + (options.timeout or target.timeout)
    timed_out = False
    text = ""
    try:
        while True:
            time.sleep(1)
            with open(serial, encoding="utf-8", errors="replace") as f:
                text = f.read()
            if re.search(r"^\[AUTORUN\] (exit|failed|nothing)|KERNEL PANIC", text, re.M):
                time.sleep(1)  # the rest of a panic's report
                break
            if qemu.poll() is not None:
                break
            if time.monotonic() > end:
                timed_out = True
                break
        if qemu.poll() is None:
            # Relative: a socket's path can't be longer than 107 bytes.
            screenshot(os.path.relpath(os.path.join(home, "qmp")), "screen.png")
    finally:
        if qemu.poll() is None:
            qemu.kill()
        qemu.wait()
        if os.path.exists(os.path.join(home, "qmp")):
            os.remove(os.path.join(home, "qmp"))
    with open(serial, encoding="utf-8", errors="replace") as f:
        return f.read(), timed_out


def place(text, address):
    """`address` as module+offset, going by where the log says modules are."""
    for name, base, kib in re.findall(r"^\[MODULES\] (\S+) at 0x([0-9a-f]+) \((\d+) KiB\)", text, re.M):
        if int(base, 16) <= address < int(base, 16) + int(kib) * 1024:
            return "%s+%#x" % (name, address - int(base, 16))
    return "%#x" % address


def why_stopped(text, timed_out):
    """What the log says ended the program, the most telling first."""
    if m := re.search(r"KERNEL PANIC.*\n(.*)\n(.*)", text):
        return "KERNEL PANIC: " + " ".join(" ".join(m.groups()).split())
    if m := re.search(r"^\[AUTORUN\] (failed: .*|nothing to run)", text, re.M):
        return "didn't start: " + m.group(1)
    if m := re.search(r"called (\S+), which VEILOS doesn't have: ending it", text):
        return "called %s, which VEILOS doesn't have" % m.group(1)
    if m := re.search(r"^\[AUTORUN\] exit 0x([0-9a-f]+)", text, re.M):
        code = int(m.group(1), 16)
        if code < 0x80000000:
            why = "exited with code %d" % code
        else:
            why = "ended with %#x (%s)" % (code, EXIT_NAMES.get(code, "an NTSTATUS"))
            # Many exceptions are handled; the last one with this code wasn't.
            at = re.findall(r"^\[EXCEPTION\] pid \d+ 0x%08x at 0x([0-9a-f]+)" % code, text, re.M)
            if at:
                why += " at " + place(text, int(at[-1], 16))
        return why
    if timed_out:
        return "still running when time ran out" if "[AUTORUN] pid" in text else "VEILOS didn't reach the desktop in time"
    return "QEMU stopped by itself"


def what_it_said(text):
    """The program's own lines: its console, and OutputDebugString."""
    return [line for _, line in re.findall(r"^\[(CONSOLE|DEBUG) \d+\] ?(.*\S)", text, re.M)]


def telling(said):
    """The lines to show: Chromium's own fatal errors if it logged any (a
    stack trace and crash keys follow them), else the last few."""
    fatal = [line for line in said if re.search(r":FATAL:|Check failed", line)]
    return list(dict.fromkeys(fatal))[:4] or said[-6:]


def judge(name, target, text, timed_out):
    """(whether it did what it should, the report)."""
    said = "\n".join(what_it_said(text))
    met = [e for e in target.expect if re.search(e, said)]
    panicked = "KERNEL PANIC" in text
    ok = bool(target.expect) and len(met) == len(target.expect) and not panicked
    if not target.expect:
        ok = "[AUTORUN] exit 0x0" in text and not panicked

    reached = "nothing"
    for label, sign in (("the desktop", r"^\[AUTORUN\] \S+"), ("the program started", r"^\[AUTORUN\] pid"), *target.steps):
        if re.search(sign, text, re.M):
            reached = label
    lines = ["%s %s" % ("PASS" if ok else "FAIL", name)]
    if not ok:
        lines.append("  got to:   " + reached)
        lines.append("  stopped:  " + why_stopped(text, timed_out))
        if len(target.expect) > 1:
            lines.append("  checks:   %d of %d" % (len(met), len(target.expect)))
            lines += ["            not seen: " + re.sub(r"\\(.)", r"\1", e) for e in target.expect if e not in met]
        for line in telling(what_it_said(text)):
            lines.append("  it said:  " + line[:200])
    zeroed = sorted(set(re.findall(r"called unresolved import (\S+) \(returns 0", text)))
    if zeroed:
        lines.append("  given 0 for %d missing calls: %s" % (len(zeroed), ", ".join(zeroed)))
    if dropped := re.findall(r"^\[SERIAL\] (\d+ bytes of output dropped)", text, re.M):
        lines.append("  the log isn't whole: " + ", ".join(dropped))
    return ok, "\n".join(lines)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("targets", nargs="*", metavar="TARGET")
    ap.add_argument("--list", action="store_true", help="the targets, and stop")
    ap.add_argument("--run", metavar="PATH", help="run this program (a path on the VEILOS disk) instead of a target")
    ap.add_argument("--args", default="", help="its arguments")
    ap.add_argument("--expect", help="a regular expression it should write (default: it should exit with 0)")
    ap.add_argument("--stdout", action="store_true", help="it's a GUI program: log what it writes to standard output")
    ap.add_argument("--add", action="append", default=[], metavar="HOST=GUEST", help="also put this file or folder on the disk")
    ap.add_argument("--trace", action="store_true", help="log its system calls")
    ap.add_argument("--performance", action="store_true", help="hold it in Performance Mode")
    ap.add_argument("--zero", action="store_true", help="missing functions return 0 instead of ending it")
    ap.add_argument("--timeout", type=int, metavar="SECONDS", help="for each target, boot included")
    ap.add_argument("--cpus", type=int, default=2, help="each VM's (default 2: programs run on all but the first)")
    ap.add_argument("--memory", default="4G", help="each VM's (default 4G)")
    ap.add_argument("--jobs", type=int, default=max(1, min(3, (os.cpu_count() or 2) // 2)), help="VMs at once (default %(default)s)")
    ap.add_argument("--no-build", action="store_true", help="use the kernel already built")
    options = ap.parse_args()

    if options.list:
        for name, t in TARGETS.items():
            say("%-14s %s" % (name, t.about))
        return
    if options.run:
        if options.targets:
            ap.error("--run is instead of targets")
        chosen = {"run": Target("", options.run, options.args, expect=(options.expect,) if options.expect else (), stdout=options.stdout)}
    else:
        for name in options.targets:
            if name not in TARGETS:
                ap.error("no target %r: there are %s" % (name, ", ".join(TARGETS)))
        chosen = {name: TARGETS[name] for name in options.targets or TARGETS}
    if not shutil.which("qemu-system-x86_64"):
        sys.exit("QEMU isn't installed (qemu-system-x86_64)")

    os.makedirs(RIG, exist_ok=True)
    if not options.no_build:
        build_kernel()
    disk = make_disk(sorted({t.needs for t in chosen.values() if t.needs}), options.add)

    def one(item):
        name, target = item
        ok, report = judge(name, target, *boot(name, target, disk, options))
        say(report + "\n  log:      " + os.path.relpath(os.path.join(RIG, "runs", name, "serial.log")))
        return ok

    say("running %s..." % ", ".join(chosen))
    with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
        passed = list(pool.map(one, chosen.items()))
    say("%d of %d did what they should" % (sum(passed), len(passed)))
    sys.exit(0 if all(passed) else 1)


if __name__ == "__main__":
    main()
