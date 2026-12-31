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
--autorun), downloads the pinned browser builds the targets need (about 1.3 GB
for all of them, checked against the hashes below), and makes a disk of them
and storage/. All of it is kept in target/rig/ (or the folder VEILOS_RIG
names); each run's whole serial log and last screen are in its
runs/TARGET/.

A browser that's here already needn't be downloaded: --from chrome=DIR. Chrome
as Google builds it is only taken so ("Chrome for Testing", unpacked), and its
target isn't among "every target" without it:

    python3 tools/test_rig.py --from google=chrome-win64 google-window

Needs QEMU, Python 3.9 and the Rust toolchains in README.md.
"""
import argparse
import base64
import concurrent.futures
import dataclasses
import functools
import hashlib
import http.server
import json
import math
import os
import re
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time
import urllib.request
import zipfile
import zlib

import rig_getbrowser

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "rig"))
import usb_mouse

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RIG = os.path.abspath(os.environ.get("VEILOS_RIG") or os.path.join(REPO, "target", "rig"))
SOURCES = os.path.join(REPO, "tools", "rig")
CHROMIUM = "https://storage.googleapis.com/chromium-browser-snapshots/Win_x64/1779442/"

# What a target can need: name -> (URL, SHA-256, folder in the zip, None for
# a plain file or INSTALLER for one to take a browser out of (rig_unpack.py),
# path on the disk).
INSTALLER = object()
# In place of a folder: the zip has the program itself at its top.
LOOSE = object()
DOWNLOADS = {
    "chrome": (CHROMIUM + "chrome-win.zip", "043caaaddedf91cc416a1e42afc357cf2f9420123575ad77aa12f93291995125",
               "chrome-win", "/rig/chrome"),
    "content_shell": (CHROMIUM + "content-shell.zip", "3ede4bff83e2b9b9a71766e9ce7c29cf002ca8dafb82e0620550f3afa5492e54",
                      "content-shell", "/rig/content_shell"),
    "node": ("https://nodejs.org/dist/v26.15.1/win-x64/node.exe", "b1ace379282a421fdd144e7b4b6870bec23daba268f8919e3405b307d7c5500e",
             None, "/rig/node/node.exe"),
    # Edge 159.0.4402.78 (stable), from https://edgeupdates.microsoft.com/api/products,
    # which has the hash too. Microsoft keeps a version's file for a time only.
    "edge": ("https://msedge.sf.dl.delivery.mp.microsoft.com/filestreamingservice/files/ebc5f4e8-0890-4f7a-9c48-c2bc1da1507f/MicrosoftEdgeEnterpriseX64.msi",
             "6790c7b0e428dae4900a1d140a5385f780217386eecf3afa1f5ae34a46adbd26", INSTALLER, "/rig/edge"),
    # Brave 1.101.68 (stable), from its releases on GitHub, which have the hash too.
    "brave": ("https://github.com/brave/brave-browser/releases/download/v1.101.68/brave-v1.101.68-win32-x64.zip",
              "3b0d195a71f5264e5bd22195adc22cd7d97ec1189b217d6e9c1a7b1dab6db891", LOOSE, "/rig/brave"),
    # The same, as it comes: what VEILOS gets by itself.
    "brave-package": ("https://github.com/brave/brave-browser/releases/download/v1.101.68/brave-v1.101.68-win32-x64.zip",
                      "3b0d195a71f5264e5bd22195adc22cd7d97ec1189b217d6e9c1a7b1dab6db891", None, None),
    # Google's own build, where its installer puts it. No URL: see --from.
    "google": (None, None, None, "/Program Files/Chrome"),
}
# --from: name -> the folder here to take in place of the download.
HERE_ALREADY = {}


@dataclasses.dataclass
class Target:
    about: str
    run: str
    args: str = ""
    # Once it has ended, it's run again with each of these instead.
    then: tuple = ()
    # (a file, arguments): while it runs the first time, once it has left that
    # file, it's run with these beside itself.
    beside: tuple = ()
    # It did what it should when all of these are in what it logged.
    expect: tuple = ()
    # And these are in the whole log, what the system says included, and not.
    logged: tuple = ()
    unwanted: tuple = ()
    # It doesn't end by itself: that's when it's done.
    stays: bool = False
    # On the way there, in order: (what it got to, what the log then says).
    steps: tuple = ()
    needs: str = None
    # A GUI program has no standard output; give it one, and log it.
    stdout: bool = False
    timeout: int = 120
    # Files the program leaves, which end up in the run's folder, and what to
    # make of them: a function of that folder, giving what's wrong.
    files: tuple = ()
    check: object = None
    # What a person would do meanwhile: a function given a `Hands`. It raises
    # `Stuck` when something it waits for doesn't come.
    drive: object = None
    # With a USB keyboard and a USB mouse (tools/rig/usb_mouse.py: its wheel
    # isn't in the boot protocol, as many real ones' isn't).
    usb: bool = False
    # Its user is asked before it goes online, and `drive` answers.
    asks: bool = False
    # `drive` starts the PC again, which starts the program again, and says
    # when it's over.
    restarts: bool = False
    # Instead of a program: what's done on the desktop, as rig_getbrowser.py
    # has it (a function of its `Person`, the server, its key and the run's
    # folder), by an account of this role. It gets a disk of its own.
    desktop: object = None
    network: bool = True  # there's a network card
    # The screen locks after this many seconds without a key or the mouse.
    idle: int = None
    role: str = "Admin"
    # Its user is an administrator, as with --admin: installers want one.
    admin: bool = False


# How soon the screen locks for the -video targets, in seconds.
IDLE = 40

# The account the programs run as: an ordinary user with no password, signed in
# by itself (UserDatabase::auto_login_user), so the first-boot setup isn't in
# front of their windows and they have a real user's rights, not more.
ACCOUNTS = ("# VEILOS users v2 - do not edit by hand\n@setup=done\n"
            "user=rig\trole=Standard\tuid=1000\thome=/home/rig\tflags=eak\tsteps=\n")

# Programs in containers may read and run these, as what's in C:\\Program Files:
# what an installer sets up, or icacls /grant "*S-1-15-2-2:(OI)(CI)(RX)". Chrome's
# network process isn't started in its container otherwise, there or on Windows,
# and Edge, whose pages are in containers too, shows none.
ACCESS = ("# VEILOS access lists - path, how (- or c cut off, o open), entries (a|d flags rights sid), label (flags policy level)\n"
          + "".join("/rig/%s\t-\ta 3 1200a9 010200000000000f0200000002000000\t\n" % b for b in ("chrome", "edge", "brave")))

BROWSER_FLAGS = "--no-sandbox --disable-gpu --enable-logging=stderr --user-data-dir=C:\\home\\rig\\profile"
# A child process gives up when the browser hasn't answered it for 15 seconds,
# which start-up takes on a busy machine that emulates the CPU.
BROWSER_FLAGS += " --ipc-connection-timeout=120"
# What Chrome does by itself once it's up has nothing to do with the page.
CHROME_FLAGS = BROWSER_FLAGS + " --no-first-run --disable-component-update --disable-background-networking --disable-extensions"
# With the sandbox: as people run it.
SANDBOX_FLAGS = CHROME_FLAGS.replace("--no-sandbox ", "")
# Its network process has a container then. When that doesn't start or ends,
# Chrome says little, and goes on with one that nothing holds.
CONTAINED = dict(logged=(r"\[SANDBOX\] pid \d+ is in container ",), unwanted=(r"Network service crashed",))
# The rig's own site, and the one key it has.
SITE = " --ignore-certificate-errors-spki-list={key} https://10.0.2.2:{port}"
NODE_CHECKS = ("console.log", "jit", "wasm", "fs", "timer", "worker", "tcp", "pipe", "fork")



def steps(*all):
    """win32/tests/w83/inst2.c's arguments."""
    return " ".join('"%s"' % s.replace('"', '\\"') for s in all)


MENU = r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs"
NSIS_KEY = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\HelloNSIS"
MSI_ONE = (r"+C:\Program Files\HelloMSI\hello.exe", "+" + MENU + r"\Hello MSI.lnk", r"=7 C:\Program Files\HelloMSI\hello.exe")

TARGETS = {
    "wx1": Target(
        "memory that is writable and executable, and files that go at the next start, and what RegGetValue says a text takes (win32/tests/w83)",
        "/tests/wx1.exe", expect=(r"wx1: all passed",)),
    "install-nsis": Target(
        "an NSIS installer, the program it installs, and its uninstaller (tools/rig/installers)",
        "/tests/inst2.exe", args=steps(
            r"=0 C:\rig\installers\hello-nsis.exe /S",
            r"+C:\Program Files\HelloNSIS\hello.exe",
            "+" + MENU + r"\Hello NSIS.lnk",
            "?" + NSIS_KEY + "|DisplayName|Hello NSIS",
            r"=7 C:\Program Files\HelloNSIS\hello.exe",
            r'=0 "C:\Program Files\HelloNSIS\uninstall.exe" /S',
            r"~C:\Program Files\HelloNSIS",
            "-" + MENU + r"\Hello NSIS.lnk",
            "!" + NSIS_KEY),
        expect=(r"inst2: all passed",), admin=True),
    "install-nsis32": Target(
        "a 32-bit NSIS installer, the program it installs, and its uninstaller (tools/rig/installers)",
        "/tests/inst2.exe", args=steps(
            r"=0 C:\rig\installers\hello-nsis-32.exe /S",
            r"+C:\Program Files\HelloNSIS\hello.exe",
            "+" + MENU + r"\Hello NSIS.lnk",
            "?" + NSIS_KEY + "|DisplayName|Hello NSIS",
            r"=7 C:\Program Files\HelloNSIS\hello.exe",
            r'=0 "C:\Program Files\HelloNSIS\uninstall.exe" /S',
            r"~C:\Program Files\HelloNSIS",
            "-" + MENU + r"\Hello NSIS.lnk",
            "!" + NSIS_KEY),
        expect=(r"inst2: all passed",), admin=True),
    "cmd1": Target(
        "VEILOS's command prompt, running a batch file (storage/tests/cmd1.bat)",
        "/SYSTEM/cmd.exe", args=r"/d /c C:\tests\cmd1.bat", expect=(r"cmd1: all passed",)),
    "term1": Target(
        "the Terminal's window: its own commands, Windows' and a batch file, each from where the last left off",
        "/SYSTEM/cmd.exe", args=r"/d /c for /l %i in (1,0,2) do @if exist C:\tmp\term1.end exit 0", drive=lambda hands: use_terminal(hands)),
    "x86a": Target(
        "a 32-bit program: calls, threads, files, exceptions, windows (win32/tests/w84)",
        "/tests/x86a.exe", expect=(r"x86a: all passed",)),
    "install-msi": Target(
        "an MSI package, the next version over it, one that fails and is undone, and removing it (tools/rig/installers)",
        "/tests/inst2.exe", args=steps(
            r"=0 msiexec /i C:\rig\installers\hello-1.msi /qn",
            *MSI_ONE, r"+C:\Program Files\HelloMSI\sub\v1.0.0.txt",
            r"?Software\HelloMSI|Version|1.0.0",
            r"=0 msiexec /i C:\rig\installers\hello-2.msi /qn",
            *MSI_ONE, r"-C:\Program Files\HelloMSI\sub\v1.0.0.txt", r"+C:\Program Files\HelloMSI\sub\v2.0.0.txt",
            r"?Software\HelloMSI|Version|2.0.0",
            r"=1603 msiexec /i C:\rig\installers\hello-3.msi /qn",
            *MSI_ONE, r"-C:\Program Files\HelloMSI\sub\v3.0.0.txt", r"+C:\Program Files\HelloMSI\sub\v2.0.0.txt",
            r"?Software\HelloMSI|Version|2.0.0"),
        # (Started afresh, it has what the package added to Path.)
        then=(steps(
            "=7 hello.exe",
            r"=0 msiexec /x C:\rig\installers\hello-2.msi /qn",
            r"-C:\Program Files\HelloMSI", "-" + MENU + r"\Hello MSI.lnk", r"!Software\HelloMSI",
            r"=1605 msiexec /x C:\rig\installers\hello-2.msi /qn"),),
        expect=(r"(?s)inst2: all passed.*inst2: all passed",), admin=True),
    "install-window": Target(
        "both through their windows, with the Enter key only (tools/rig/installers)",
        "/tests/inst2.exe", args=steps(
            r"=0 C:\rig\installers\hello-nsis.exe",
            r"+C:\Program Files\HelloNSIS\hello.exe",
            r"=0 msiexec /i C:\rig\installers\hello-1.msi",
            r"+C:\Program Files\HelloMSI\hello.exe"),
        drive=lambda hands: press_enter(hands), expect=(r"inst2: all passed",), admin=True),
    "install-refused": Target(
        "installers for everyone, started by someone who isn't an administrator (tools/rig/installers)",
        "/tests/inst2.exe", args=steps(
            r"=1925 msiexec /i C:\rig\installers\hello-1.msi /qn",
            r"-C:\Program Files\HelloMSI", "-" + MENU + r"\Hello MSI.lnk", r"!Software\HelloMSI"),
        expect=(r"inst2: all passed",)),
    "ptr1": Target(
        "bad addresses given to the kernel (win32/tests/w57): the rig's own check",
        "/tests/ptr1.exe", expect=(r"ptr1: pass",)),
    "old1": Target(
        "system calls by number: the old ones refused, the others given bad addresses (win32/tests/w69)",
        "/tests/old1.exe", expect=(r"old1: pass",)),
    "only1": Target(
        "memory a program may only read, given to system calls to write to (win32/tests/w71)",
        "/tests/only1.exe", expect=(r"only1: ok",)),
    "chrome1": Target(
        "what Google's build of Chrome asks for beyond Chromium (win32/tests/w77)",
        "/tests/chrome1.exe", expect=(r"chrome1: all passed",)),
    "wait1": Target(
        "registered waits: unregistering one waits for a running callback, and not for its thread (win32/tests/w76)",
        "/tests/wait1.exe", expect=(r"wait1: all passed",)),
    "view2": Target(
        "views of images, placeholders, and hearing of DLLs (win32/tests/w74)",
        "/tests/view2.exe", expect=(r"view2: all passed",)),
    "gone1": Target(
        "the memory of a process that has ended (win32/tests/w75)",
        "/tests/gone1.exe", expect=(r"gone1: all passed",)),
    "times1": Target(
        "how long threads and processes have run: GetThreadTimes, GetProcessTimes (win32/tests/w78)",
        "/tests/times1.exe", expect=(r"times1: all passed",)),
    "begin1": Target(
        "how soon a new thread runs while others keep the CPUs busy (win32/tests/w79)",
        "/tests/begin1.exe", expect=(r"begin1: all passed",)),
    "turns1": Target(
        "whose turn it is while threads wait for a lock, a condition variable or a file (win32/tests/w80)",
        "/tests/turns1.exe", expect=(r"turns1: all passed",)),
    "load1": Target(
        "how long a time-critical thread waits while a 350 MB DLL is loaded, or a program starts or ends (win32/tests/w81)",
        "/tests/load1.exe", expect=(r"load1: all passed",)),
    "beside1": Target(
        "a DLL that needs the one beside it, loaded by its full path (win32/tests/w85)",
        "/tests/beside1.exe", expect=(r"beside1: all passed",)),
    "link1": Target(
        "\"scheme:\" links between programs, and signing in without Windows' account service (win32/tests/w86)",
        "/tests/link1.exe", expect=(r"link1: all passed",)),
    "awake1": Target(
        "what a program can do to hold off the idle lock (win32/tests/w88)",
        "/tests/awake1.exe", idle=12, expect=(r"awake1: all passed",), check=lambda home: locked_after(home, "awake1: over")),
    "node": Target(
        "Node 26: V8, workers, sockets, pipes and child processes, without a browser",
        "/rig/node/node.exe", "C:\\rig\\node.js", needs="node",
        expect=tuple(r"rig: %s ok" % re.escape(c) for c in NODE_CHECKS),
        steps=(("JavaScript running", r"rig: jit ok"),)),
    "page1": Target(
        "what Chromium needs of Windows to show a page (win32/tests/w47)",
        "/tests/page1.exe", expect=(r"page1: pass",)),
    "lock1": Target(
        "a locked pointer: every move is heard (win32/tests/w49)",
        "/tests/lock1.exe", drive=lambda hands: use_lock1(hands), expect=(r"lock1: presses 1",)),
    "desk1": Target(
        "what a low program may do on the user's desktop (win32/tests/w65)",
        "/tests/desk1.exe", drive=lambda hands: use_desk1(hands), expect=(r"desk1: all passed",)),
    "tsf1": Target(
        "the Text Services Framework, and keys typed through it (win32/tests/w61)",
        "/tests/tsf1.exe", "keys", drive=lambda hands: use_tsf1(hands), expect=(r"tsf1: ok",)),
    "online": Target(
        "a program going online for the first time: it waits until its user allows or blocks it, which is remembered, and Settings changes (win32/tests/w87)",
        "/tests/online1.exe", args="{port}", drive=lambda hands: use_online(hands), asks=True, restarts=True, timeout=700),
    "keys1": Target(
        "each key's character comes with it, however late a program looks",
        "/tests/keys1.exe", drive=lambda hands: use_keys1(hands), expect=(r"keys1: ok",)),
    "hold1": Target(
        "a key held down on a USB keyboard, and a USB mouse's wheel (win32/tests/w82)",
        "/tests/hold1.exe", usb=True, drive=lambda hands: use_hold1(hands), expect=(r"hold1: ended",)),
    "content_shell": Target(
        "Chromium's engine in one process, showing a page",
        "/rig/content_shell/content_shell.exe", "--single-process " + BROWSER_FLAGS + " file:///C:/rig/page.html",
        needs="content_shell", stdout=True, expect=(r"rig page 42",)),
    "content_shell-window": Target(
        "the same in a window: typing, clicking and scrolling",
        "/rig/content_shell/content_shell.exe", "--single-process " + BROWSER_FLAGS + " file:///C:/rig/window.html",
        needs="content_shell", stdout=True, expect=(r"RIG went to #there",), timeout=300, drive=lambda hands: use_shell(hands),
        steps=(("the page loaded", r"RIG ready"), ("typing", r"RIG entered"), ("clicking", r"RIG went to"), ("scrolling", r"RIG scrolled to 0"))),
    "chrome": Target(
        "Chromium, headless: load a page and print it",
        "/rig/chrome/chrome.exe", "--headless --dump-dom " + CHROME_FLAGS + " file:///C:/rig/page.html",
        needs="chrome", stdout=True, expect=(r"<p id=\"p\">rig page 42</p>",), timeout=400,
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "),)),
    "chrome-sandbox": Target(
        "the same with its sandbox (stage B6)",
        "/rig/chrome/chrome.exe", "--headless --dump-dom " + SANDBOX_FLAGS + " file:///C:/rig/page.html",
        **CONTAINED, needs="chrome", stdout=True, expect=(r"<p id=\"p\">rig page 42</p>",), timeout=400,
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "),)),
    "chrome-renderer": Target(
        "what one of its sandboxed renderers can reach (win32/tests/w64)",
        "/tests/rend1.exe", needs="chrome", expect=(r"rend1: all passed",), timeout=400,
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("a renderer gave up its rights", r"rend1: found a renderer"))),
    "chrome-https": Target(
        "Chromium, headless: load a page over HTTPS, and draw it",
        "/rig/chrome/chrome.exe", "--headless --screenshot=C:\\home\\rig\\page.png --window-size=800,600 " + CHROME_FLAGS
        + SITE + "/type.html",
        needs="chrome", stdout=True, expect=(r"rig type https: secure true, sum 42",), timeout=400,
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("the page loaded", r"rig type https")),
        files=("/home/rig/page.png",), check=lambda home: drawn(os.path.join(home, "page.png"))),
    "chrome-sandbox-https": Target(
        "the same with its sandbox (stage B6): the network process in its container gets the page",
        "/rig/chrome/chrome.exe", "--headless --screenshot=C:\\home\\rig\\page.png --window-size=800,600 " + SANDBOX_FLAGS
        + SITE + "/type.html",
        **CONTAINED, needs="chrome", stdout=True, expect=(r"rig type https: secure true, sum 42",), timeout=400,
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("the page loaded", r"rig type https")),
        files=("/home/rig/page.png",), check=lambda home: drawn(os.path.join(home, "page.png"))),
    "chrome-local": Target(
        "Chromium, headless: load a page from this machine (its own debugging port's)",
        "/rig/chrome/chrome.exe", "--headless --dump-dom --remote-debugging-port=9222 " + CHROME_FLAGS + " http://127.0.0.1:9222/json/version",
        needs="chrome", stdout=True, expect=(r"webSocketDebuggerUrl",), stays=True, timeout=400,  # (with that port open it stays, everywhere)
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("its server running", r"DevTools listening"))),
    "chrome-sandbox-local": Target(
        "the same with its sandbox (stage B6): the browser makes the socket, its network process may not",
        "/rig/chrome/chrome.exe", "--headless --dump-dom --remote-debugging-port=9222 " + SANDBOX_FLAGS + " http://127.0.0.1:9222/json/version",
        **CONTAINED, needs="chrome", stdout=True, expect=(r"webSocketDebuggerUrl",), stays=True, timeout=400,
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("its server running", r"DevTools listening"))),
    "chrome-window": Target(
        "Chromium in a window: typing, clicking, scrolling, menus, moving, sizing and closing it",
        "/rig/chrome/chrome.exe", CHROME_FLAGS + " file:///C:/rig/window.html",
        needs="chrome", stdout=True, expect=(r"RIG went to #there", r"RIG hidden"), timeout=400, drive=lambda hands: use_chrome(hands),
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("the page loaded", r"RIG ready"), ("typing", r"RIG entered"),
               ("clicking", r"RIG went to"), ("scrolling", r"RIG scrolled to 0"), ("minimizing", r"RIG hidden"))),
    "chrome-sandbox-online": Target(
        "Chromium in a window, with its sandbox, going online for the first time: its page over HTTPS waits until its user allows it",
        "/rig/chrome/chrome.exe", SANDBOX_FLAGS + SITE + "/window.html",
        **CONTAINED, needs="chrome", stdout=True, expect=(r"RIG went to #there", r"RIG hidden"), timeout=500, asks=True,
        drive=lambda hands: (allow_online(hands), use_chrome(hands)),
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("asking", r"asking the user"), ("the page loaded", r"RIG ready"))),
    "chrome-hold": Target(
        "Chromium with a USB keyboard and mouse: Backspace held in a text box, and the wheel",
        "/rig/chrome/chrome.exe", CHROME_FLAGS + " file:///C:/rig/hold.html", needs="chrome", stdout=True, usb=True,
        expect=(r"RIG scrolled to 0",), stays=True, timeout=400, drive=lambda hands: use_chrome_hold(hands),
        steps=(("the page loaded", r"RIG ready"), ("Backspace held", r"RIG text"), ("scrolling", r"RIG scrolled"))),
    "chrome-sandbox-window": Target(
        "the same with its sandbox (stage B6)",
        "/rig/chrome/chrome.exe", SANDBOX_FLAGS + " file:///C:/rig/window.html",
        **CONTAINED, needs="chrome", stdout=True, expect=(r"RIG went to #there", r"RIG hidden"), timeout=400, drive=lambda hands: use_chrome(hands),
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("the page loaded", r"RIG ready"), ("typing", r"RIG entered"),
               ("clicking", r"RIG went to"), ("scrolling", r"RIG scrolled to 0"), ("minimizing", r"RIG hidden"))),
    "chrome-sandbox-sound": Target(
        "Chromium in a window, with its sandbox: a tone, and a stream as video sites play, are heard",
        "/rig/chrome/chrome.exe", "--autoplay-policy=no-user-gesture-required " + SANDBOX_FLAGS + " file:///C:/rig/sound.html",
        logged=CONTAINED["logged"], unwanted=(*CONTAINED["unwanted"], r"refused sound", r"RIG no sound"),
        needs="chrome", stdout=True, expect=(r"RIG played a stream",), stays=True, timeout=400, check=lambda home: heard(home),
        steps=(("chrome.dll loaded", r"\[MODULES\] chrome\.dll at "), ("a tone", r"RIG played a tone"), ("a stream", r"RIG played a stream"))),
    "chrome-sandbox-video": Target(
        "Chromium with its sandbox: a video fills the whole screen, taskbar included, and the PC locks only once it has stopped",
        "/rig/chrome/chrome.exe", SANDBOX_FLAGS + " file:///C:/rig/video.html",
        **CONTAINED, needs="chrome", stdout=True, expect=(r"RIG paused",), stays=True, idle=IDLE, timeout=500, drive=lambda hands: use_video(hands),
        steps=(("the page loaded", r"RIG ready"), ("a video playing", r"RIG playing"), ("full screen", r"RIG full"), ("back", r"RIG not full"))),
    "chrome-daily": Target(
        "Chromium as people use it: sound, opening, saving and downloading files, tabs, and what's kept for the next time",
        "/rig/chrome/chrome.exe", CHROME_FLAGS + SITE + "/daily.html", then=(CHROME_FLAGS + SITE + "/daily.html",),
        beside=("/home/rig/Downloads/rig.bin", CHROME_FLAGS + SITE + "/tab.html#beside"),
        needs="chrome", stdout=True, expect=(r"RIG remembers visits=1 local 1 database 1",), timeout=600, drive=lambda hands: use_daily(hands),
        files=("/home/rig/saved.txt", "/home/rig/Downloads/rig.bin"), check=lambda home: kept(home),
        steps=(("the page loaded", r"RIG ready"), ("sound", r"RIG played a file"), ("opening a file", r"RIG chose page"), ("saving a file", r"RIG saved"),
               ("started again while it runs", r"RIG another tab #beside"), ("a second tab", r"RIG another tab(?! #)"), ("closing", r"^\[AUTORUN\] ended 0x0"), ("running again", r"RIG remembers visits"))),
    "chrome-tabs": Target(
        "Chromium with ten busy tabs, for --minutes",
        "/rig/chrome/chrome.exe", CHROME_FLAGS + SITE + "/busy.html#1",
        needs="chrome", stdout=True, expect=(r"RIG tab 10 round 2",), timeout=900, drive=lambda hands: use_tabs(hands),
        steps=(("the page loaded", r"RIG tab 1 round 1"), ("ten tabs", r"RIG tab 10 round 1"), ("closing", r"^\[AUTORUN\] exit 0x0"))),
}

# Edge and Brave are Chromium with parts of their own: the same checks.
for _name, _called, _run, _dll in (("edge", "Microsoft Edge", "/rig/edge/msedge.exe", "msedge.dll"), ("brave", "Brave", "/rig/brave/brave.exe", "chrome.dll")):
    # (rend1.exe, which chrome-renderer runs, starts Chrome.)
    for _of in [n for n in TARGETS if n.startswith("chrome") and n != "chrome-renderer"]:
        _t = TARGETS[_of]
        TARGETS[_of.replace("chrome", _name)] = dataclasses.replace(
            _t, about=_t.about.replace("Chromium", _called), run=_run, needs=_name,
            steps=tuple((_dll + " loaded", r"\[MODULES\] %s at " % re.escape(_dll)) if s[0] == "chrome.dll loaded" else s for s in _t.steps))

# Brave loads a page headless, but never carries out --dump-dom or --screenshot
# (1.101.68, on Linux too). So the page's own script says it's there, and
# there's no way to show brave-local's page, which has none.
del TARGETS["brave-local"], TARGETS["brave-sandbox-local"]
for _name, _about in ("brave", "Brave, headless: load a page"), ("brave-sandbox", "the same with its sandbox"):
    TARGETS[_name] = dataclasses.replace(TARGETS[_name], about=_about, args=TARGETS[_name].args.replace("--dump-dom ", ""),
                                         expect=(r'"rig page 42", source: file:///C:/rig/page\.html',), stays=True)
for _name, _about in ("brave-https", "Brave, headless: load a page over HTTPS"), ("brave-sandbox-https", "the same with its sandbox"):
    TARGETS[_name] = dataclasses.replace(TARGETS[_name], about=_about, args=re.sub(r"--screenshot=\S+ ", "", TARGETS[_name].args), stays=True, files=(), check=None)
# Brave has no showSaveFilePicker, by its makers' choice: a link is saved.
_t = TARGETS["brave-daily"]
TARGETS["brave-daily"] = dataclasses.replace(_t, drive=lambda hands: use_daily(hands, brave=True), check=lambda home: kept(home, DOWNLOAD),
                                             steps=tuple(s for s in _t.steps if s[0] != "saving a file"))
TARGETS["brave-tabs"] = dataclasses.replace(TARGETS["brave-tabs"], drive=lambda hands: use_tabs(hands, brave=True))
# Brave's network process has no container unless it's asked for
# (--enable-features=NetworkServiceSandbox): the other processes' sandbox is
# what there is to see.
for _name in [n for n in TARGETS if n.startswith("brave-sandbox")]:
    TARGETS[_name] = dataclasses.replace(TARGETS[_name], logged=(r"\[SANDBOX\] pid \d+: refused ",))
# Brave tells sites a wrong place for their page on the screen, by which the
# rig clicks. Only that protection is off here.
for _name in [n for n in TARGETS if n.startswith("brave")]:
    _args = lambda args: args.replace(" --no-first-run", " --disable-features=BraveBlockScreenFingerprinting --no-first-run")
    _t = TARGETS[_name]
    TARGETS[_name] = dataclasses.replace(_t, args=_args(_t.args), then=tuple(map(_args, _t.then)), beside=tuple(map(_args, _t.beside)))

# Chrome as Google builds it, where people have it and with the graphics it
# picks for itself: nothing here turns the GPU process off.
# (No headless target: 154.0.8037.57 never finishes --screenshot, on Windows too.)
_t = TARGETS["chrome-sandbox-window"]
TARGETS["google-window"] = dataclasses.replace(
    _t, about="Google's own build in a window, with its sandbox: a page over HTTPS, typing, clicking, scrolling, menus, moving, sizing and closing it",
    run="/Program Files/Chrome/chrome.exe", args=SANDBOX_FLAGS.replace("--disable-gpu ", "") + SITE + "/window.html", needs="google",
    unwanted=(*_t.unwanted, r"GPU process isn't usable"), timeout=600)

# Chromium draws its reload button as a page, in a process of its own. A build
# without Google's name on it also has the settings Chromium is tested with, and
# by one of them that process is ended and started again when it hasn't answered
# for 5 seconds. The new one takes the keyboard from the page (on Windows too):
# the rest of what the rig types is lost. While Chromium starts on a machine that
# emulates the CPU, 5 seconds pass easily; so it gets longer, as above. The other
# settings are those it's tested with: naming one here drops the rest.
RELOAD_BUTTON = " --enable-features=WebUIReloadButton:" + "/".join("WebUIReloadButton" + s for s in (
    "BypassLoaderThrottles/true", "KeepVisibleUntilPaint/true", "PrewarmWebUI/true", "PrewarmWebUIPreNavigate/true", "ProfilePrewarming/true",
    "RestartUnresponsive/true", "RestartUnresponsiveRenderersTimeout/120s"))
for _name, _t in list(TARGETS.items()):
    if _t.needs == "chrome" and _t.drive:
        _args = lambda args: args.replace(" --no-first-run", RELOAD_BUTTON + " --no-first-run")
        TARGETS[_name] = dataclasses.replace(_t, args=_args(_t.args), then=tuple(map(_args, _t.then)), beside=tuple(map(_args, _t.beside)))

# Getting a browser from Start (src/sys/browser), from a server on this side.
TARGETS["get-browser"] = Target(
    "\"Get a browser\": what isn't Brave's or doesn't fit is refused and leaves nothing; then one is got, updated while it runs, kept through a power cut and removed",
    None, desktop=rig_getbrowser.get_and_update, timeout=1500)
TARGETS["get-browser-user"] = Target(
    "the same as an ordinary user, who can't", None, desktop=rig_getbrowser.may_not, role="Standard", timeout=400)
TARGETS["get-browser-offline"] = Target(
    "the same without a network card, which it says", None, desktop=rig_getbrowser.offline, network=False, timeout=400)
TARGETS["get-browser-brave"] = Target(
    "the same with Brave itself and its own signature, which then opens from Start with its sandbox",
    None, desktop=rig_getbrowser.the_real_one, needs="brave-package", timeout=3000,
    logged=(r"\[SANDBOX\] pid \d+: refused ",))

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
    if name in HERE_ALREADY:
        return HERE_ALREADY[name]
    url, want, folder, _ = DOWNLOADS[name]
    if url is None:
        sys.exit("%s isn't downloaded: say where it is, unpacked, with --from %s=DIR" % (name, name))
    # The hash names the folder, so a new pin is a new download.
    home = os.path.join(RIG, "downloads", "%s-%s" % (name, want[:12]))
    result = os.path.join(home, "browser" if folder in (INSTALLER, LOOSE) else folder or os.path.basename(url))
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
    if folder is INSTALLER:
        import rig_unpack
        say("unpacking %s (a minute or two)..." % name)
        unpacked = os.path.join(home, "unpacking")
        shutil.rmtree(unpacked, ignore_errors=True)
        rig_unpack.unpack(part, unpacked)
        os.rename(unpacked, result)
        os.remove(part)
    elif folder:
        unpacked = os.path.join(home, "unpacking")
        shutil.rmtree(unpacked, ignore_errors=True)
        with zipfile.ZipFile(part) as z:
            z.extractall(unpacked)
        os.rename(unpacked if folder is LOOSE else os.path.join(unpacked, folder), result)
        shutil.rmtree(unpacked, ignore_errors=True)
        os.remove(part)
    else:
        os.rename(part, result)
    return result


def make_disk(needs, adds, admin=False):
    disk = os.path.join(RIG, "disk-admin.img" if admin else "disk.img")
    accounts = os.path.join(RIG, "users2.vdb")
    with open(accounts, "w", newline="\n") as f:
        f.write(ACCOUNTS.replace("role=Standard", "role=Admin") if admin else ACCOUNTS)
    access = os.path.join(RIG, "access.vdb")
    with open(access, "w", newline="\n") as f:
        f.write(ACCESS)
    command = [sys.executable, os.path.join(REPO, "tools", "mkdisk.py"), disk, "--size", "4G", "--add", SOURCES + "=/rig", "--add", accounts + "=/etc/users2.vdb",
               "--add", access + "=/etc/access.vdb"]
    for name in needs:
        command += ["--add", "%s=%s" % (fetch(name), DOWNLOADS[name][3])]
    for spec in adds:
        command += ["--add", spec]
    subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
    return disk


def own_disk(home, target):
    """For a target that uses the desktop: its disk, and what its person needs."""
    site = rig_getbrowser.Site(home)
    if target.needs:
        signer, name = None, rig_getbrowser.NAME % "1.101.68"
        site.newest = "1.101.68"
        site.files[name] = fetch(target.needs)
        for end in (".sha256", ".sha256.asc"):
            with open(os.path.join(SOURCES, "brave", name + end), "rb") as f:
                site.files[name + end] = f.read()
    else:
        signer = rig_getbrowser.Signer(home, "brave")
        site.release("1.0.1", rig_getbrowser.package("1.0.1", home), signer)
    disk = os.path.join(home, "disk.img")
    command = [sys.executable, os.path.join(REPO, "tools", "mkdisk.py"), disk, "--size", "2G" if target.needs else "512M"]
    for add in rig_getbrowser.disk(home, site, signer, target.role):
        command += ["--add", add]
    subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
    return disk, lambda hands: target.desktop(rig_getbrowser.Person(hands, Stuck), site, signer, home)


# -----| an HTTPS site on this side |-----

# What's downloaded from it.
DOWNLOAD = b"".join(hashlib.sha256(b"rig %d" % i).digest() for i in range(8 * 1024))


def serve_https(home):
    """tools/rig over HTTPS, for the run in `home`: (its port, its key's hash for Chrome). The
    certificate is made anew each time, and Chrome is told of this one key:
    with any other it would refuse the page. What it's asked, and when, is
    in its server.log: each connection by its port."""
    key, cert = os.path.join(home, "https.key"), os.path.join(home, "https.pem")
    subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2",
                    "-subj", "/CN=VEILOS test rig", "-addext", "subjectAltName=IP:10.0.2.2", "-keyout", key, "-out", cert],
                   check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    public = subprocess.run(["openssl", "x509", "-in", cert, "-pubkey", "-noout"], check=True, stdout=subprocess.PIPE).stdout
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "der"], input=public, check=True, stdout=subprocess.PIPE).stdout

    log = open(os.path.join(home, "server.log"), "w", buffering=1)

    class Logged(http.server.SimpleHTTPRequestHandler):
        def log_message(self, what, *args):
            print(time.strftime("%H:%M:%S", time.gmtime()), self.client_address[1], what % args, file=log)

        def handle(self):
            self.log_message("connected")
            try:
                super().handle()
            except OSError as e:
                self.log_message("failed: %s", e)
                raise
            self.log_message("done")

        def do_GET(self):
            self.log_message("asks for %s", self.path)
            if self.path.split("?")[0] != "/download.bin":
                return super().do_GET()
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Disposition", 'attachment; filename="rig.bin"')
            self.send_header("Content-Length", str(len(DOWNLOAD)))
            self.end_headers()
            self.wfile.write(DOWNLOAD)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Logged, directory=SOURCES))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_address[1], base64.b64encode(hashlib.sha256(der).digest()).decode()


# -----| pictures |-----

def read_png(path):
    """(width, height, rows of (r, g, b)) of an 8-bit RGB or RGBA PNG."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("not a PNG")
    at, packed = 8, b""
    while at < len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        body = data[at + 8:at + 8 + size]
        if kind == b"IHDR":
            width, height, depth, colour, _, _, interlaced = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            packed += body
        at += size + 12
    if depth != 8 or colour not in (2, 6) or interlaced:
        raise ValueError("a kind of PNG this doesn't read")
    n = 4 if colour == 6 else 3
    raw, above, rows = zlib.decompress(packed), bytes(width * n), []
    for y in range(height):
        start = y * (width * n + 1)
        how, line = raw[start], bytearray(raw[start + 1:start + 1 + width * n])
        for i in range(len(line)):
            a, b, c = line[i - n] if i >= n else 0, above[i], above[i - n] if i >= n else 0
            if how == 4:
                p = a + b - c
                a = min((abs(p - a), 0, a), (abs(p - b), 1, b), (abs(p - c), 2, c))[2]
            line[i] = (line[i] + (0, a, b, (a + b) // 2, a)[how]) & 255
        above = line
        rows.append([tuple(line[i:i + 3]) for i in range(0, len(line), n)])
    return width, height, rows


def drawn(path):
    """What's wrong with a picture of tools/rig/type.html."""
    if not os.path.exists(path):
        return ["no picture"]
    try:
        width, height, rows = read_png(path)
    except (ValueError, KeyError, IndexError, zlib.error, struct.error) as e:
        return ["the picture can't be read: %s" % e]
    if width < 780 or height < 500:
        return ["the picture is %dx%d" % (width, height)]
    wrong = []
    if rows[50][730] != (0xC0, 0, 0):
        wrong.append("the red box is %s" % (rows[50][730],))
    # Each line of text puts ink where it is, and leaves the gap above it.
    for name, top, bottom in (("title", 20, 66), ("sans", 90, 114), ("serif", 130, 154), ("mono", 170, 194), ("bold", 210, 234),
                              ("italic", 250, 274), ("families", 290, 314), ("scripts", 330, 354), ("small", 370, 384)):
        ink = sum(sum(p) < 384 for row in rows[top:bottom] for p in row[20:600])
        if not 100 < ink < 0.4 * 580 * (bottom - top):
            wrong.append("%s: %d dark pixels" % (name, ink))
    # Where these lines end, going by the widths in Liberation Sans, Serif
    # and Mono: Arial's, Times New Roman's and Courier New's.
    for name, top, bottom, want in (("sans", 90, 114, 471), ("serif", 130, 154, 433), ("mono", 170, 194, 507)):
        ends = max((x for row in rows[top:bottom] for x in range(20, 690) if sum(row[x]) < 384), default=0)
        if abs(ends - want) > 8:
            wrong.append("%s: the line ends at %d, not %d" % (name, ends, want))
    return wrong


# -----| hands: a mouse and a keyboard |-----

# -----| what the sound card played |-----

def tones(path, *frequencies):
    """How many quarter seconds of the recording at `path` have each of these
    tones, and nearly nothing else."""
    with open(path, "rb") as f:
        data = f.read()[44:]
    left = [v[0] for v in struct.iter_unpack("<hh", data[:len(data) // 4 * 4])]
    counts = [0] * len(frequencies)
    for i in range(0, len(left) - 11999, 12000):
        part = left[i:i + 12000]
        power = sum(v * v for v in part) / len(part)
        if power < 10000:
            continue
        for k, frequency in enumerate(frequencies):
            a = 2 * math.pi * frequency / 48000
            c = sum(v * math.cos(a * n) for n, v in enumerate(part))
            d = sum(v * math.sin(a * n) for n, v in enumerate(part))
            # A tone's power is half its height squared.
            if 2 * (c * c + d * d) / len(part) ** 2 > 0.95 * power:
                counts[k] += 1
    return counts


def kept(home, saved=b"saved by the page\n"):
    """What chrome-daily should have left."""
    wrong = []
    for name, want in (("saved.txt", saved), ("rig.bin", DOWNLOAD)):
        path = os.path.join(home, name)
        if not os.path.exists(path):
            wrong.append("there's no " + name)
            continue
        with open(path, "rb") as f:
            if f.read() != want:
                wrong.append(name + " isn't what it should be")
    return wrong + heard(home)


def heard(home):
    """What's wrong with what the sound card played: a second or more of 440
    Hz, then of 1000 Hz. The quarters at a tone's ends aren't whole."""
    counts = tones(os.path.join(home, "sound.wav"), 440, 1000)
    if min(counts) >= 3:
        return []
    return ["sound.wav: quarter seconds of 440 and 1000 Hz: %s, not 3 or more of each" % counts]


class Stuck(Exception):
    pass


def tell_qemu(home, *commands, seconds=10):
    """QMP commands to the VM of the run in `home`."""
    with socket.socket(getattr(socket, "AF_UNIX", socket.AF_INET)) as s:
        s.settimeout(seconds)
        if hasattr(socket, "AF_UNIX"):
            # Relative: a socket's path can't be longer than 107 bytes.
            s.connect(os.path.relpath(os.path.join(home, "qmp")))
        else:
            with open(os.path.join(home, "qmp.port")) as f:
                s.connect(("127.0.0.1", int(f.read())))
        answers = s.makefile("r")
        answers.readline()  # the greeting
        for command in ({"execute": "qmp_capabilities"}, *commands):
            s.sendall(json.dumps(command).encode())
            while (answer := json.loads(answers.readline())) and "event" in answer:
                pass
            if "error" in answer:
                raise ValueError(answer["error"]["desc"])


class Hands:
    KEYS = {"\\": "backslash", "\n": "ret", " ": "spc", ".": "dot", "/": "slash", ",": "comma", "-": "minus", "=": "equal", ";": "semicolon", ":": "shift-semicolon", "!": "shift-1", "#": "shift-3",
            "%": "shift-5", "&": "shift-7", "*": "shift-8", "(": "shift-9", ")": "shift-0", "+": "shift-equal", "_": "shift-minus", "|": "shift-backslash",
            '"': "shift-apostrophe", "<": "shift-comma", ">": "shift-dot", "?": "shift-slash", "@": "shift-2", "~": "shift-grave_accent", "^": "shift-6", "'": "apostrophe"}

    def __init__(self, home, port=None, mouse=None):
        self.home = home
        self.mouse = mouse  # the USB one
        self.port = port  # the rig's own site's
        self.at = None  # where the pointer is
        self.seen = 0  # how much of the log has been waited through

    def log(self):
        with open(os.path.join(self.home, "serial.log"), encoding="utf-8", errors="replace") as f:
            return f.read()

    def wait(self, sign, seconds=30):
        """Until the log says `sign` (a regular expression), after what the
        last wait ended with: its match."""
        end = time.monotonic() + seconds
        while True:
            if m := re.compile(sign, re.M).search(self.log(), self.seen):
                self.seen = m.end()
                return m
            if time.monotonic() > end:
                raise Stuck("no sign of " + sign)
            time.sleep(0.3)

    def input(self, *events):
        tell_qemu(self.home, {"execute": "input-send-event", "arguments": {"events": list(events)}})

    def by(self, dx, dy, step=100, pause=0.03):
        """A mouse moves by distances: in steps small enough for its packets."""
        steps = max(1, -(-max(abs(dx), abs(dy)) // step))
        x = y = 0
        for i in range(1, steps + 1):
            nx, ny = dx * i // steps, dy * i // steps
            self.input({"type": "rel", "data": {"axis": "x", "value": nx - x}}, {"type": "rel", "data": {"axis": "y", "value": ny - y}})
            x, y = nx, ny
            time.sleep(pause)

    def move(self, x, y, step=100):
        if self.at is None:
            self.by(-2000, -2000)  # into the corner
            time.sleep(0.2)
            self.at = (0, 0)
        self.by(x - self.at[0], y - self.at[1], step)
        self.at = (x, y)
        time.sleep(0.3)

    def button(self, down, which="left"):
        self.input({"type": "btn", "data": {"down": down, "button": which}})
        time.sleep(0.15)

    def click(self, x, y, which="left"):
        self.move(x, y)
        self.button(True, which)
        self.button(False, which)

    def drag(self, start, end):
        self.move(*start)
        self.button(True)
        time.sleep(1)
        self.move(*end, step=8)  # as a hand does: Chrome wants to see it start
        time.sleep(0.5)
        self.button(False)

    def wheel(self, notches):
        """Down for a positive number."""
        for _ in range(abs(notches)):
            self.button(True, "wheel-down" if notches > 0 else "wheel-up")
            self.button(False, "wheel-down" if notches > 0 else "wheel-up")

    def key(self, keys):
        """QEMU's names of the keys, as "ctrl-a"."""
        tell_qemu(self.home, {"execute": "send-key", "arguments": {"keys": [{"type": "qcode", "data": k} for k in keys.split("-")], "hold-time": 60}})
        time.sleep(0.15)

    def hold(self, key, seconds):
        """A key down for so long; what the log says from then on is new."""
        self.seen = len(self.log())
        self.input({"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": key}}})
        time.sleep(seconds)
        self.input({"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": key}}})

    def type(self, text):
        for c in text:
            self.key("shift-" + c.lower() if c.isupper() else self.KEYS.get(c, c))

    def reset(self):
        """As the PC's reset button. (The pointer starts in the middle again.)"""
        self.at = None
        tell_qemu(self.home, {"execute": "system_reset"})

    def picture(self, name):
        """The screen, kept as NAME.png: its rows of (r, g, b)."""
        tell_qemu(self.home, {"execute": "screendump", "arguments": {"filename": name + ".png", "format": "png"}})
        return read_png(os.path.join(self.home, name + ".png"))[2]

    def strip(self, top, bottom):
        """These rows of the screen, as bytes."""
        tell_qemu(self.home, {"execute": "screendump", "arguments": {"filename": "strip.ppm", "format": "ppm"}})
        with open(os.path.join(self.home, "strip.ppm"), "rb") as f:
            data = f.read()
        width, height = map(int, data.split(None, 3)[1:3])
        rows = data[-width * height * 3:]
        return rows[top * width * 3:bottom * width * 3]


# What tools/rig/rig.js logs.
PLACED = r"RIG placed (-?\d+) (-?\d+) (\d+) (\d+) window (-?\d+) (-?\d+) (\d+) (\d+)((?: \w+ -?\d+ -?\d+)+)"


class Page:
    """Where a page says it is on the screen: `field` is where its element
    with that id is, and so on."""

    def __init__(self, hands, seconds=60):
        # The last one: a browser's bars come and go while it starts.
        self.took = m = hands.wait(PLACED, seconds)
        while m:
            time.sleep(2)
            m = re.compile(PLACED).search(hands.log(), hands.seen)
            if m:
                self.took, hands.seen = m, m.end()
        *n, spots = self.took.groups()
        n = [int(v) for v in n]
        self.x, self.y, self.width, self.height = n[:4]
        self.window = n[4:8]
        for name, x, y in re.findall(r"(\w+) (-?\d+) (-?\d+)", spots):
            setattr(self, name, (self.x + int(x), self.y + int(y)))


def new_tab(hands, hidden):
    """Open a tab and wait until it can be typed in; `hidden` is what the one
    before logs as it's covered: what's typed earlier goes to that one."""
    # Edge's new tab page is a site's. When it can't be had, as here, Edge
    # shows a page of its own instead, and starts the address bar afresh:
    # what was typed by then is gone.
    gave_up = lambda: len(re.findall(r"ERROR[^\n]* https://ntp\.msn\.com/edge/ntp", hands.log()))
    before = gave_up()
    hands.key("ctrl-t")
    hands.wait(hidden, 60)
    if re.search(r"^run=.*/msedge\.exe$", open(os.path.join(hands.home, "request")).read(), re.M):
        end = time.monotonic() + 60
        while gave_up() == before:
            if time.monotonic() > end:
                raise Stuck("Edge's new tab page doesn't give up on its site")
            time.sleep(0.3)
    time.sleep(3)


def open_address(hands, page, address):
    """Type an address and open it, with Enter only once the address bar has
    taken all of it: Chromium that's still behind may open an address from
    its history that begins like it (on Linux too)."""
    hands.type(address)
    looks, since, end = [], time.monotonic(), time.monotonic() + 60
    while time.monotonic() - since < 3:
        if time.monotonic() > end:
            raise Stuck("the address bar doesn't come to rest")
        look = hands.strip(page.y - 44, page.y - 4)
        if look not in looks[-2:]:  # the caret blinks
            looks.append(look)
            since = time.monotonic()
        time.sleep(0.2)
    hands.key("ret")


def expect_colour(hands, name, at, want):
    got = hands.picture(name)[at[1]][at[0]]
    if got != want:
        raise Stuck("%s.png: the colour at %s is %s, not %s" % (name, at, got, want))


# What tells a pointer from the others: points from where it points, and
# whether they're its black outline or its white inside.
POINTERS = {
    "arrow": {(0, 0): 0, (0, 5): 0, (1, 5): 255, (3, 7): 255, (0, 10): 0},
    "I-beam": {(0, 0): 255, (-1, 0): 0, (1, 0): 0, (0, 6): 255, (-1, 6): 0},
    "hand": {(0, 2): 255, (-1, 2): 0, (2, 2): 0, (6, 7): 255, (0, 12): 255},
}


def expect_pointer(hands, name, at):
    """The pointer is over `at`, and looks like a `name` there."""
    hands.move(*at)
    for _ in range(10):
        time.sleep(0.5)
        rows = hands.picture("pointer")
        if all(rows[at[1] + dy][at[0] + dx] == (want,) * 3 for (dx, dy), want in POINTERS[name].items()):
            return
    raise Stuck("pointer.png: the pointer at %s isn't the %s" % (at, name))


def use_page(hands, page):
    """Type, click, follow a link and scroll in window.html."""
    expect_pointer(hands, "I-beam", page.field)
    expect_pointer(hands, "hand", page.link)
    expect_pointer(hands, "arrow", page.box)
    hands.click(*page.field)
    hands.type("Hello, VEILOS")
    hands.wait(r'RIG typed "Hello, VEILOS"')
    hands.key("ret")
    hands.wait(r'RIG entered "Hello, VEILOS"')
    hands.move(*page.box)
    hands.wait(r"RIG over the box")
    hands.click(*page.box)
    m = hands.wait(r"RIG clicked (\d+) (\d+)")
    want = (page.box[0] - page.x, page.box[1] - page.y)
    if (int(m[1]), int(m[2])) != want:
        raise Stuck("a click at %s reached the page at %s" % (want, m.groups()))
    time.sleep(1)
    expect_colour(hands, "clicked", (page.box[0] + 20, page.box[1] + 20), (0, 0xA0, 0))
    hands.click(*page.link)
    hands.wait(r"RIG went to #there")
    hands.move(page.x + 200, page.y + 300)
    hands.wheel(5)
    hands.wait(r"RIG scrolled to [1-9]\d\d")
    hands.key("pgdn")
    hands.wait(r"RIG scrolled to [1-9]\d\d")
    time.sleep(1)
    expect_colour(hands, "scrolled", (page.x + 200, page.y + page.height - 40), (0, 0, 0xC0))
    hands.key("home")
    hands.wait(r"RIG scrolled to 0$|RIG scrolled to 0\D")


def use_shell(hands):
    hands.wait(r"RIG ready", 150)
    page = Page(hands)
    # Its margins aren't what the page takes them for: the mouse tells it.
    hands.move(*page.box)
    page = Page(hands)
    use_page(hands, page)
    use_lock(hands, page)
    # The desktop's own close button.
    x, y, width, _ = page.window
    hands.click(x + width - 25, max(y, 0) + 15)
    hands.wait(r"^\[AUTORUN\] exit 0x0", 60)


def use_lock(hands, page):
    """Lock the pointer to the page: it stays put, and hears every move, even
    past the screen's edge."""
    for raw in (False, True):
        hands.click(*page.box)
        hands.type("R" if raw else "L")
        hands.wait(r"RIG locked")
        time.sleep(1)
        for _ in range(4):
            # Chrome puts the pointer back only when it's near the edge of the
            # page, which stops it, as on Windows: a hand that jumped over
            # what's left would lose the rest, as would one too fast for a
            # Chrome that's kept waiting. (lock1 is the harder test.)
            hands.by(-300, 40, step=20, pause=0.1)
            time.sleep(0.5)
        hands.type("M")
        m = hands.wait(r"RIG moved (-?\d+) (-?\d+) in")
        if (int(m[1]), int(m[2])) != (-1200, 160):
            raise Stuck("locked%s, the page heard (%s, %s) of (-1200, 160)" % (", raw" * raw, m[1], m[2]))
        hands.type("U")
        hands.wait(r"RIG unlocked")


def use_tsf1(hands):
    """tsf1.exe: keys are traced, and typed all the same."""
    hands.wait(r"tsf1: type", 120)
    hands.type("ab")


def use_keys1(hands):
    """keys1.exe: keys typed while it's busy."""
    hands.wait(r"keys1: type", 120)
    hands.type("abcdefgh")


def press_enter(hands):
    """An installer's pages one after another, by their default buttons."""
    hands.wait(r"hello-nsis\.exe at 0x", 120)
    for _ in range(40):
        time.sleep(2)
        hands.key("ret")
        if re.search(r"inst2: (all passed|failed)", hands.log()):
            return
    raise Stuck("the installers' windows didn't come to an end")


def usb_pointer(hands):
    """The USB mouse's pointer to (300, 300), from wherever."""
    if not hands.mouse.on.wait(10):
        raise Stuck("nobody reads the USB mouse")
    for d, times in ((-120, 20), (100, 3)):
        for _ in range(times):
            hands.mouse.report(d, d)
            time.sleep(0.02)
    time.sleep(0.5)


def use_terminal(hands):
    hands.wait(r"^\[AUTORUN\] pid", 60)
    time.sleep(3)
    hands.key("meta_l-s")
    time.sleep(2)
    hands.type("terminal\n")
    time.sleep(3)

    def line(text, says=None):
        hands.type(text + "\n")
        if says:
            hands.wait(r"^\[CONSOLE \d+\] " + says + "$", 20)
        time.sleep(1)

    line("cd /tmp")
    line("mkdir term1")  # VEILOS's own, in that folder
    line("cd term1", None)
    line("cd", r"C:\\tmp\\term1")
    line("set A=one two")
    line("echo %A%>\"a b.txt\"")
    line("cat \"a b.txt\"", "one two")
    line("cp \"a b.txt\" c.txt")
    line("cat c.txt")
    line("pwd")
    line("pushd ..")
    line("popd & cd", r"C:\\tmp\\term1")
    line("cmd /c exit 7")
    line("echo %errorlevel%", "7")
    line("echo @echo from a batch file %~1 >x.bat")
    line("x \"1 2\"", "from a batch file 1 2 ")
    line("(echo b& echo a) | cat c.txt", "one two")
    line("free > f.txt & for /f \"tokens=1\" %i in (f.txt) do @echo free %i", "free Memory:")
    line("useradd me | cat c.txt", None)  # (all of it is VEILOS's: it asks for a password)
    hands.key("esc")
    # Ctrl+C ends a loop, and the Terminal goes on.
    line("for /l %i in (1,0,2) do @cd .")
    hands.key("ctrl-c")
    time.sleep(1)
    line("echo %errorlevel%", "-1073741510")
    hands.picture("terminal")
    line("copy c.txt C:\\tmp\\term1.end", None)
    hands.wait(r"^\[AUTORUN\] exit 0x0", 30)


def use_chrome_hold(hands):
    """hold.html, with the USB keyboard and mouse."""
    hands.wait(r"RIG ready", 300)
    time.sleep(3)
    hands.hold("backspace", 3)
    m = hands.wait(r"RIG text (\d+) repeats (\d+)")
    left, repeats = int(m[1]), int(m[2])
    hands.picture("held")
    # About 75 on a PC; the emulator may be a lot slower.
    if repeats < 15 or left != 199 - repeats:
        raise Stuck("Backspace held 3 s: %d of 200 characters are left, after %d repeats" % (left, repeats))
    usb_pointer(hands)
    for way in (-1, 1):
        for _ in range(4):
            hands.mouse.report(wheel=way)
            time.sleep(0.2)
        # The page says where it is once it has stood still for a moment, which
        # in a slow emulator can be half way: a notch that's late is all right,
        # one that never comes isn't.
        want, places, end = 400 if way < 0 else 0, [], time.monotonic() + 15
        while not places or places[-1] != want:
            try:
                places.append(int(hands.wait(r"RIG scrolled to (\d+)", max(1, end - time.monotonic()))[1]))
            except Stuck:
                raise Stuck("the wheel turned four notches %s scrolled the page to %s, not to %d" % ("down" if way < 0 else "up", places, want))


def use_hold1(hands):
    """hold1.exe: keys held on the USB keyboard, then the USB mouse's wheel."""
    wrong = []
    hands.wait(r"hold1: ready", 120)
    time.sleep(1)

    def held(key, vk, char, seconds):
        """How often it was typed, and it isn't any more once let go."""
        start = len(hands.log())
        hands.hold(key, seconds)
        hands.wait(r"hold1: up %d\b" % vk)
        time.sleep(1)
        said = hands.log()[start:]
        downs, agains, chars = (len(re.findall(r"hold1: %s\b" % w, said)) for w in ("down %d" % vk, "again %d" % vk, "char %d" % char))
        if downs != 1 or chars != 1 + agains:
            wrong.append("%s held: pressed %d times, repeated %d, typed %d" % (key, downs, agains, chars))
        if re.search(r"hold1: (again|char)", said[said.index("hold1: up %d" % vk):]):
            wrong.append("%s was typed after it was let go" % key)
        return agains

    # After half a second, 30 times a second; fewer on a slow machine.
    n = held("backspace", 8, 8, 2.5)
    if not 20 <= n <= 66:
        wrong.append("Backspace held 2.5 s repeated %d times, not about 60" % n)
    if n := held("a", 65, 97, 0.2):
        wrong.append("a key held 0.2 s repeated %d times" % n)

    usb_pointer(hands)  # into its window (100, 100, 800 by 500)
    hands.seen = len(hands.log())
    for way in (-1, -1, -1, 1, 1):
        hands.mouse.report(wheel=way)
        time.sleep(0.3)
    time.sleep(1)
    turns = [int(w) for w in re.findall(r"hold1: wheel (-?\d+)", hands.log()[hands.seen:])]
    if sum(t for t in turns if t < 0) != -360 or sum(t for t in turns if t > 0) != 240:
        wrong.append("the wheel was turned three notches down and two up, and the window heard %s" % turns)
    hands.key("esc")
    if wrong:
        raise Stuck("; ".join(wrong))


def use_lock1(hands):
    """lock1.exe: every move is heard, however busy the program is, and at
    the very edge of where it keeps the pointer."""
    wrong = []
    for how in ("by its messages", "by asking where the pointer is",
                "by its messages, asking too", "by asking at each message"):
        hands.wait(r"lock1: ready", 120)
        for _ in range(5):
            hands.by(-300, 40)
            hands.by(500, 60)
        m = hands.wait(r"lock1: heard (-?\d+) (-?\d+)", 60)
        if (int(m[1]), int(m[2])) != (1000, 500):
            wrong.append("%s, it heard (%s, %s) of (1000, 500)" % (how, m[1], m[2]))
    hands.wait(r"lock1: ready")
    for way in ((2000, 0), (0, 2000), (0, -2000), (-2000, 500)):
        hands.by(*way)
        time.sleep(0.3)
    m = hands.wait(r"lock1: edges (-?\d+) (-?\d+) (-?\d+) (-?\d+)")
    if m.groups() != ("0",) * 4:
        wrong.append("the moves stopped short of the edges (left, top, right, bottom) by %s" % (m.groups(),))
    hands.wait(r"lock1: press$")
    hands.button(True)
    hands.button(False)
    if hands.wait(r"lock1: presses (\d+)")[1] == "0":
        wrong.append("it didn't hear a press at the edge")
    if wrong:
        raise Stuck("; ".join(wrong))


def allow_online(hands):
    """The question about a browser: nothing loads until it's allowed."""
    hands.wait(r"asking the user", 200)
    seen = hands.seen
    time.sleep(20)
    hands.picture("asked")
    if "RIG ready" in hands.log():
        raise Stuck("the page loaded before anyone allowed it")
    hands.click(646, 259)
    hands.seen = seen


def use_online(hands):
    BLOCK, ALLOW = (526, 259), (646, 259)  # in the question (SHELL.VSH: OnlineQuestion)
    ASKING = r"\[ONLINE\] pid \d+ \(/tests/online1\.exe\): asking the user"

    def says(what, number, seconds=30):
        if (m := hands.wait(r"online1: %s (-?\d+)" % what, seconds))[1] != str(number):
            raise Stuck("%s %s, not %d" % (what, m[1], number))

    def went(first, udp, connect):
        """How what waited for the answer went on."""
        says("the thread's connection:", connect)
        says("the one nobody waited for:", first)
        says("its error:", connect)
        says("ConnectEx's:", connect)
        says("a datagram now:", udp)

    def not_asked_again():
        """Started again, after a restart of the PC."""
        time.sleep(4)  # (it's saved)
        before = len(re.findall(ASKING, hands.log()))
        hands.reset()
        hands.wait(r"gui_refresh_task started", 180)
        hands.wait(r"online1: held: 0", 60)
        if len(re.findall(ASKING, hands.log())) != before:
            raise Stuck("it asked again after a restart")

    def becomes(number):
        hands.wait(r"online1: going online: %d\b" % number, 30)

    def settings(large):
        """Settings, Apps, as large as the screen. (`large`: it's remembered to be.)"""
        hands.key("meta_l-s")
        time.sleep(2)
        hands.type("settings")
        time.sleep(2)
        hands.key("ret")
        time.sleep(6)
        if not large:
            hands.click(893, 76)
            time.sleep(3)
        hands.click(60, 334)  # Apps, the ninth page
        time.sleep(3)

    hands.wait(ASKING, 100)
    says("held:", 1)
    hands.picture("asked")
    hands.click(*ALLOW)
    went(1, 0, 0)
    says("going online:", 0)
    not_asked_again()
    went(1, 0, 0)
    # The program's row there: Block or Allow, then Ask again.
    CHANGE, AGAIN, SWITCH = (848, 556), (935, 556), (960, 497)
    settings(False)
    hands.picture("settings-allowed")
    hands.click(*CHANGE)
    becomes(10013)
    time.sleep(2)
    hands.picture("settings-blocked")
    hands.click(*CHANGE)
    becomes(0)
    # To be asked about again; and it waits to be, for as long as that takes.
    hands.click(*AGAIN)
    hands.wait(ASKING)
    time.sleep(12)
    hands.picture("asked-again")
    hands.reset()
    hands.wait(ASKING, 200)
    says("held:", 1)
    hands.click(*BLOCK)
    went(2, 10013, 10013)
    says("going online:", 10013)
    not_asked_again()
    says("going online:", 10013, 60)
    # No longer asking: what waits goes on.
    settings(True)
    hands.click(*AGAIN)
    hands.wait(ASKING)
    time.sleep(2)
    hands.click(*SWITCH)
    becomes(0)
    time.sleep(2)
    hands.picture("settings-off")


def use_desk1(hands):
    """desk1.exe: K is pressed while each of its three programs looks for it."""
    for _ in range(3):
        hands.wait(r"desk1: press$", 60)
        said = lambda: hands.log().count("desk1: enough")
        before = said()
        for _ in range(120):
            if said() > before:
                break
            hands.key("k")


def use_chrome(hands):
    """Chrome's own window: what's in it, and moving, sizing and closing it."""
    hands.wait(r"RIG ready", 200)
    page = Page(hands)
    use_page(hands, page)
    use_lock(hands, page)
    # Its menus are windows of their own, with shadows.
    hands.click(page.box[0], page.box[1], "right")
    hands.wait(r"RIG context menu")
    time.sleep(2)
    rows = hands.picture("menu")
    if rows[page.box[1] + 8][page.box[0] + 60] == (0, 0xA0, 0):
        raise Stuck("menu.png: no menu over the box")
    hands.key("esc")
    # Its corner.
    x, y, width, height = page.window
    right, bottom = page.x + page.width, page.y + page.height
    hands.drag((right - 1, bottom - 1), (right - 201, bottom - 121))
    page = Page(hands)
    if page.window != [x, y, width - 200, height - 120]:
        raise Stuck("made smaller by (200, 120), the window went from %s to %s" % ([x, y, width, height], page.window))
    # The strip the tabs are on is the caption, right of the one tab there is.
    x, y, width, height = page.window
    hands.drag((x + 500, y + 20), (x + 560, y + 70))
    page = Page(hands)
    if page.window != [x + 60, y + 50, width, height]:
        raise Stuck("dragged by (60, 50), the window went from %s to %s" % ([x, y, width, height], page.window))
    # Its buttons: maximize and back, minimize and back, close.
    before = page.window
    buttons = lambda: (page.x + page.width, max(page.window[1], 0) + 20)
    hands.click(buttons()[0] - 69, buttons()[1])
    page = Page(hands)
    if page.window[2] < 1024:
        raise Stuck("maximized, the window is %s" % page.window)
    hands.click(buttons()[0] - 69, buttons()[1])
    page = Page(hands)
    if page.window != before:
        raise Stuck("restored, the window is %s, not %s" % (page.window, before))
    hands.click(buttons()[0] - 115, buttons()[1])
    hands.wait(r"RIG hidden")
    hands.click(380, 752)  # the taskbar
    hands.wait(r"RIG visible")
    hands.click(buttons()[0] - 23, buttons()[1])
    hands.wait(r"^\[AUTORUN\] exit 0x0", 60)


LOCKED = r"^\[SESSION\] Screen locked"


def locked_after(home, sign):
    """What's wrong with when the screen locked: it should have once, after
    the program wrote `sign`."""
    with open(os.path.join(home, "serial.log"), encoding="utf-8", errors="replace") as f:
        before, _, after = f.read().partition(sign)
    if re.search(LOCKED, before, re.M):
        return ["it locked too early"]
    return [] if re.search(LOCKED, after, re.M) else ["it never locked"]


def use_video(hands):
    """video.html: full screen and back, and what holds off the lock."""
    # It mustn't lock while the browser starts: someone moves the mouse.
    for left in range(20, -1, -1):
        try:
            hands.wait(r"RIG ready", 10)
            break
        except Stuck:
            if not left:
                raise
            hands.by(20, 0)
            hands.by(-20, 0)
    hands.by(20, 0)
    page = Page(hands)
    rows = lambda name: hands.picture(name)[728:]  # where the taskbar is
    before = rows("window")
    # (Its clock, buttons and figures change.)
    has_bar = lambda now: sum(a == b for x, y in zip(before, now) for a, b in zip(x, y)) > 0.6 * len(before) * 1024
    wrong = []

    def look(name, bar, why):
        if has_bar(rows(name)) != bar:
            wrong.append("%s.png: %s" % (name, why))

    hands.click(page.x + 600, page.y + 300)  # the page has the keys
    hands.key("p")
    hands.wait(r"RIG playing", 60)
    # Chromium leaves full screen by itself when its "press Esc" hint isn't
    # drawn within 1.5 s of the window (ExclusiveAccessBubbleViews'
    # OnPresentationTimeout), which a busy machine that emulates the CPU can
    # miss, mostly the first time. A person would press F again.
    for left in range(2, -1, -1):
        hands.key("f")
        hands.wait(r"RIG full", 60)
        time.sleep(6)
        if not has_bar(rows("full")):
            break
        # The taskbar is there: over the video, or has the browser left? (The
        # page says so late on a busy machine.)
        try:
            hands.wait(r"RIG not full", 30)
        except Stuck:
            break
        if not left:
            raise Stuck("the browser left full screen by itself, three times")
        say("the browser left full screen by itself: once more")
        time.sleep(4)
    look("full", False, "the taskbar is over the video")
    # The Windows key brings the taskbar back over it, with Start.
    hands.key("meta_l")
    time.sleep(4)
    look("start", True, "no taskbar with Start open")
    hands.key("esc")
    time.sleep(4)
    look("start-closed", False, "the taskbar stayed after Start closed")
    # Another window in front does too, until the video is back.
    hands.key("alt-tab")
    time.sleep(4)
    look("another", True, "no taskbar with another window in front")
    hands.key("alt-tab")
    time.sleep(4)
    look("full-again", False, "the taskbar stayed when the video was in front again")
    # Nobody touches anything for longer than it takes to lock.
    time.sleep(IDLE + 15)
    if re.search(LOCKED, hands.log(), re.M):
        raise Stuck("; ".join(wrong + ["it locked in the middle of the video"]))
    hands.key("f")
    hands.wait(r"RIG not full", 60)
    time.sleep(4)
    look("window-again", True, "no taskbar after full screen")
    # Not full screen, it holds off the lock as well.
    time.sleep(IDLE + 15)
    if re.search(LOCKED, hands.log(), re.M):
        raise Stuck("; ".join(wrong + ["it locked while the video played in the page"]))
    hands.key("p")
    hands.wait(r"RIG paused", 60)
    try:
        hands.wait(LOCKED, IDLE + 40)
    except Stuck:
        wrong.append("it didn't lock once the video had stopped")
    if wrong:
        raise Stuck("; ".join(wrong))


def dialog(hands):
    """Until a file dialog is there to be typed in. Chromium starts a process
    of its own for each, which takes a while on a busy machine."""
    hands.wait(r"^\[USER\] pid \d+ window \S+ '.*' 490x340 ", 60)
    time.sleep(2)


def use_daily(hands, brave=False):
    """daily.html: sound, files, a second Chrome, a second tab; then closed and
    started again."""
    hands.wait(r"RIG remembers no cookie local 0 database 0", 200)
    page = Page(hands)
    hands.click(*page.play)
    hands.wait(r"RIG played a tone")
    hands.wait(r"RIG played a file")
    # The system's own file dialogs.
    hands.click(*page.open)
    dialog(hands)
    hands.picture("opening")
    hands.type("C:\\rig\\page.html\n")
    with open(os.path.join(SOURCES, "page.html"), "rb") as f:
        hands.wait(r"RIG chose page\.html " + hashlib.sha256(f.read()).hexdigest())
    if not brave:
        hands.click(*page.save)
    else:
        hands.click(*page.download, "right")
        time.sleep(2)
        hands.picture("link")
        hands.type("k")  # Save link as...
    dialog(hands)
    hands.picture("saving")
    hands.key("ctrl-a")
    hands.type("C:\\home\\rig\\saved.txt\n")
    if not brave:
        hands.wait(r"RIG saved saved\.txt")
    else:
        time.sleep(3)
    hands.click(*page.download)
    if brave:
        # Brave asks where each download goes, unless told not to.
        dialog(hands)
        hands.key("ctrl-a")
        hands.type("C:\\home\\rig\\Downloads\\rig.bin\n")
    # That done, Chrome is started a second time (`beside`): it hands what it
    # was to open to the one running, and ends.
    # (In any order.)
    since = hands.seen
    hands.wait(r"^\[AUTORUN\] beside 0x0", 60)
    last = hands.seen
    for sign in (r"RIG hidden", r"RIG another tab #beside"):
        hands.seen = since
        hands.wait(sign, 60)
        last = max(last, hands.seen)
    hands.seen = last
    hands.picture("beside")
    hands.key("ctrl-w")
    hands.wait(r"RIG visible")
    hands.picture("downloaded")
    # A tab of its own, and back.
    new_tab(hands, r"RIG hidden")
    open_address(hands, page, "https://10.0.2.2:%d/tab.html" % hands.port)
    hands.wait(r"RIG another tab", 60)
    hands.picture("tabs")
    hands.key("ctrl-w")
    hands.wait(r"RIG visible")
    close = lambda: hands.click(page.x + page.width - 23, max(page.window[1], 0) + 20)
    close()
    hands.wait(r"^\[AUTORUN\] ended 0x0", 60)
    hands.wait(r"RIG remembers visits=1 local 1 database 1", 200)
    page = Page(hands)
    hands.picture("again")
    close()
    if brave:
        close_all(hands)  # it opened the last time's tab again too
    hands.wait(r"^\[AUTORUN\] exit 0x0", 60)


def close_all(hands):
    """Brave asks whether to close several tabs at once."""
    time.sleep(3)
    hands.picture("closing")
    hands.key("ret")


TABS = 10
# How long the -tabs targets go on (--minutes).
minutes = 5


def use_tabs(hands, brave=False):
    """Ten of busy.html in tabs, going from one to the next, for `minutes`:
    each goes on with its rounds, and none finds anything wrong."""
    page = Page(hands, 200)
    for n in range(2, TABS + 1):
        new_tab(hands, r"RIG tab %d hidden" % (n - 1))
        open_address(hands, page, "https://10.0.2.2:%d/busy.html#%d" % (hands.port, n))
        hands.wait(r"RIG tab %d round 1\D" % n, 90)

    def rounds():
        log = hands.log()
        if m := re.search(r"RIG tab \d+ WRONG[^\n]*|FATAL:|Check failed|\[SERIAL\] \d+ bytes of output dropped", log):
            raise Stuck("the log says: " + m[0])
        return [max(map(int, re.findall(r"RIG tab %d round (\d+)" % n, log))) for n in range(1, TABS + 1)]

    end, before = time.monotonic() + 60 * minutes, rounds()
    while time.monotonic() < end:
        # Chrome lets a tab that isn't seen run its timers once a minute.
        for _ in range(12):
            hands.key("ctrl-tab")
            time.sleep(10)
        now = rounds()
        if still := [n + 1 for n in range(TABS) if now[n] <= before[n]]:
            raise Stuck("for two minutes nothing from tabs %s (rounds %s)" % (still, now))
        before = now
        hands.picture("tabs")
    hands.click(page.x + page.width - 23, max(page.window[1], 0) + 20)
    if brave:
        close_all(hands)
    hands.wait(r"^\[AUTORUN\] exit 0x0", 120)


# -----| one run |-----

def screenshot(home, name):
    """Have QEMU write its screen to `name`, in its own folder."""
    try:
        tell_qemu(home, {"execute": "screendump", "arguments": {"filename": name, "format": "png"}})
    except (OSError, ValueError) as e:
        say("no screenshot: %s" % e)


def keep_memory(home):
    """Leave the VM's memory and CPUs as memory.elf in its folder, for gdb:
    what a program that got stuck was waiting for is only there."""
    try:
        tell_qemu(home, {"execute": "dump-guest-memory", "arguments": {"paging": False, "protocol": "file:memory.elf"}}, seconds=600)
    except (OSError, ValueError) as e:
        say("its memory wasn't kept: %s" % e)


def boot(name, target, disk, options):
    """Run `target` in a VM: (its serial log, whether time ran out, where
    using it got stuck)."""
    home = os.path.join(RIG, "runs", name)
    shutil.rmtree(home, ignore_errors=True)
    os.makedirs(home)
    serial = os.path.join(home, "serial.log")
    drive = target.drive
    if target.desktop:
        disk, drive = own_disk(home, target)
        target = dataclasses.replace(target, run="")
    runs, port = [target.args, *target.then], None
    if "{port}" in runs[0]:
        port, key = serve_https(home)
        fill = lambda args: args.format(port=port, key=key)
        runs = [fill(args) for args in runs]
    else:
        fill = lambda args: args
    request = ["run=" + target.run, "args=" + runs[0]] + ["then=" + args for args in runs[1:]] + ["get=" + path for path in target.files]
    if target.beside:
        request.append("beside=%s %s" % (target.beside[0], fill(target.beside[1])))
    if target.stdout:
        request.append("stdout=log")
    if target.asks:
        request.append("online=ask")
    if options.trace:
        request.append("env=VEILOS_TRACE_SYSCALLS=1")
    if target.idle:
        request.append("idle=%d" % target.idle)
    if options.performance:
        request.append("mode=performance")
    if options.zero:
        request.append("env=VEILOS_MISSING_CALLS=zero")
    with open(os.path.join(home, "request"), "w", newline="\n") as f:
        f.write("\n".join(request))
    open(serial, "w").close()

    qmp = "unix:qmp"
    if not hasattr(socket, "AF_UNIX"):  # Python on Windows
        with socket.create_server(("127.0.0.1", 0)) as free:
            number = free.getsockname()[1]
        with open(os.path.join(home, "qmp.port"), "w") as f:
            f.write(str(number))
        qmp = "tcp:127.0.0.1:%d" % number
    mouse = usb_mouse.Mouse(os.path.relpath(os.path.join(home, "mouse"))) if target.usb else None
    qemu = subprocess.Popen(
        ["qemu-system-x86_64", "-cpu", "qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+rdrand,+arat", "-smp", str(options.cpus), "-m", options.memory,
         "-accel", "tcg,thread=multi", "-vga", "std", "-display", "none", *([] if target.desktop or target.restarts else ["-no-reboot"]),
         # Snapshots: the images are shared, and every run starts from them.
         "-drive", "format=raw,snapshot=on,file=" + kernel_image(),
         "-drive", "id=disk,if=none,format=raw,snapshot=on,file=" + disk,
         "-device", "ahci,id=ahci", "-device", "ide-hd,drive=disk,bus=ahci.0",
         *(["-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0"] if target.network else ["-nic", "none"]),
         "-fw_cfg", "name=opt/veilos/autorun,file=request",
         *(["-device", "qemu-xhci,id=usb", "-device", "usb-kbd,bus=usb.0", "-chardev", "socket,id=mouse,path=mouse",
            "-device", "usb-redir,chardev=mouse,bus=usb.0"] if target.usb else []),
         # A sound card; what it plays is kept.
         "-audiodev", "wav,id=sound,path=sound.wav,out.frequency=48000,out.channels=2,out.format=s16",
         "-device", "intel-hda", "-device", "hda-output,audiodev=sound",
         # The start of every packet, by which server.log can be checked.
         *(["-object", "filter-dump,id=packets,netdev=net0,file=net.pcap,maxlen=128"] if port else []),
         "-qmp", qmp + ",server=on,wait=off", "-serial", "file:serial.log"],
        cwd=home, stdin=subprocess.DEVNULL, stdout=open(os.path.join(home, "qemu.log"), "w"), stderr=subprocess.STDOUT)
    end = time.monotonic() + (options.timeout or target.timeout)
    stuck = []

    def use():
        try:
            drive(Hands(home, port, mouse))
        except (Stuck, OSError, ValueError) as e:
            stuck.append(str(e) or type(e).__name__)

    driver = threading.Thread(target=use, daemon=True) if drive else None
    if driver:
        driver.start()
    timed_out = False
    crashed = None
    text = ""
    try:
        while True:
            time.sleep(1)
            with open(serial, encoding="utf-8", errors="replace") as f:
                text = f.read()
            if target.desktop or target.restarts:
                if not driver.is_alive() or "KERNEL PANIC" in text:
                    break
            elif re.search(r"^\[AUTORUN\] (exit|failed|nothing)|KERNEL PANIC", text, re.M):
                time.sleep(1)  # the rest of a panic's report
                break
            if target.stays and all(re.search(e, text) for e in target.expect) and not (driver and driver.is_alive()):
                break
            if qemu.poll() is not None:
                if qemu.returncode < 0:
                    crashed = signal.Signals(-qemu.returncode).name
                break
            if stuck:
                break
            if time.monotonic() > end:
                timed_out = True
                break
        if driver and not stuck:
            # (It's waiting for the end too.)
            driver.join(5)
            if driver.is_alive() and not stuck and not crashed:
                stuck.append("the rig wasn't done with it yet")
        if qemu.poll() is None:
            screenshot(home, "screen.png")
            if options.keep_memory and (stuck or timed_out):
                keep_memory(home)
    finally:
        if qemu.poll() is None:
            qemu.kill()
        qemu.wait()
        if os.path.exists(os.path.join(home, "qmp")):
            os.remove(os.path.join(home, "qmp"))
        if mouse:
            os.remove(os.path.join(home, "mouse"))
    with open(serial, encoding="utf-8", errors="replace") as f:
        text = f.read()
    for path in target.files:
        sign = "[GET %s] " % path
        lines = [line[len(sign):] for line in text.splitlines() if line.startswith(sign)]
        if lines and lines[-1] == "end":
            with open(os.path.join(home, os.path.basename(path)), "wb") as f:
                f.write(b"".join(base64.b64decode(line) for line in lines[:-1]))
    if crashed:
        text += "\n[RIG] QEMU crashed: %s\n" % crashed
    return text, timed_out, stuck


def place(text, address):
    """`address` as module+offset, going by where the log says modules are."""
    for name, base, kib in re.findall(r"^\[MODULES\] (\S+) at 0x([0-9a-f]+) \((\d+) KiB\)", text, re.M):
        if int(base, 16) <= address < int(base, 16) + int(kib) * 1024:
            return "%s+%#x" % (name, address - int(base, 16))
    return "%#x" % address


def why_stopped(text, timed_out, stuck):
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
            # Chrome's own handler exits with a code of its own, and logs these.
            chrome = re.findall(r'"DelayLoad-(?:ProcName|ProcOrdinal|ModuleName)" = "([^"]+)"', text)
            if chrome:
                why += ", without " + "!".join(reversed(chrome[-2:]))
            if code in (0xC06D007E, 0xC06D007F):
                # Its delay-load helper: a DLL or a function that isn't there.
                name = re.findall(r"GetProcAddress\((\S+, \S+)\) not found|LoadLibrary (\S+)[^\n]*(?:not found|failed)", text)
                if name:
                    why += ", without " + "".join(name[-1]).replace(", ", "!")
            at = re.findall(r"^\[EXCEPTION\] pid \d+ 0x%08x at 0x([0-9a-f]+)" % code, text, re.M)
            if at:
                why += " at " + place(text, int(at[-1], 16))
        return why
    if timed_out:
        return "still running when time ran out" if "[AUTORUN] pid" in text else "VEILOS didn't reach the desktop in time"
    if m := re.search(r"^\[RIG\] QEMU crashed: (\S+)", text, re.M):
        return "QEMU itself crashed (%s), which says nothing about VEILOS: run it again" % m.group(1)
    if stuck:
        return "the rig gave up, having got stuck"
    return "QEMU stopped by itself (the machine reset, or turned itself off)"


def what_it_said(text):
    """The program's own lines: its console, and OutputDebugString."""
    return [line for _, line in re.findall(r"^\[(CONSOLE|DEBUG) \d+\] ?(.*\S)", text, re.M)]


def telling(said):
    """The lines to show: Chromium's own fatal errors if it logged any (a
    stack trace and crash keys follow them), else the last few."""
    fatal = [line for line in said if re.search(r":FATAL:|Check failed", line)]
    return list(dict.fromkeys(fatal))[:4] or said[-6:]


def judge(name, target, text, timed_out, stuck):
    """(whether it did what it should, the report)."""
    said = "\n".join(what_it_said(text))
    met = [e for e in target.expect if re.search(e, said)]
    panicked = "KERNEL PANIC" in text
    ok = bool(target.expect) and len(met) == len(target.expect) and not panicked
    if target.desktop or target.restarts:
        ok = not panicked and not timed_out
    elif not target.expect:
        ok = "[AUTORUN] exit 0x0" in text and not panicked
    wrong = target.check(os.path.join(RIG, "runs", name)) if target.check else []
    wrong += ["the log doesn't say " + e for e in target.logged if not re.search(e, text)]
    wrong += ["the log says " + e for e in target.unwanted if re.search(e, text)]
    wrong += stuck
    ok = ok and not wrong and "\n[RIG] QEMU crashed: " not in text

    reached = "nothing"
    for label, sign in (("the desktop", r"^\[AUTORUN\] \S+"), ("the program started", r"^\[AUTORUN\] pid"), *target.steps):
        if re.search(sign, text, re.M):
            reached = label
    lines = ["%s %s" % ("PASS" if ok else "FAIL", name)]
    if not ok:
        lines.append("  got to:   " + reached)
        lines.append("  stopped:  " + why_stopped(text, timed_out, stuck))
        if len(target.expect) > 1:
            lines.append("  checks:   %d of %d" % (len(met), len(target.expect)))
            lines += ["            not seen: " + re.sub(r"\\(.)", r"\1", e) for e in target.expect if e not in met]
        lines += ["  wrong:    " + w for w in wrong]
        for line in telling(what_it_said(text)):
            lines.append("  it said:  " + line[:200])
    zeroed = sorted(set(re.findall(r"called unresolved import (\S+) \(returns 0", text)))
    if zeroed:
        lines.append("  given 0 for %d missing calls: %s" % (len(zeroed), ", ".join(zeroed)))
    if dropped := re.findall(r"^\[SERIAL\] (\d+ bytes of output dropped)", text, re.M):
        lines.append("  the log isn't whole: " + ", ".join(dropped))
    return ok, "\n".join(lines)


# A boot sector that writes the function `mov ax, 1111h; ret` at 8FFFh, so that
# the number is on the next page; calls it; changes the number to 2222h; and
# calls it again. It writes N if it got the new number and O if the old one.
SECTOR = bytes.fromhex(
    "fa31c08ed88ec08ed0bc0070"          # cli; ds, es and ss 0; sp 7000h
    "c606ff8fb8c70600901111c6060290c3"  # the function
    "bbff8fffd3ffd3"                    # call it, twice
    "c70600902222ffd3"                  # the new number; call it
    "3d2222b04e7402b04fe6e9"            # N or O, to port E9h
    "b010e6f4f4ebfd").ljust(510, b"\0") + b"\x55\xaa"


def runs_old_code():
    """Has this QEMU the bug that crashed Chrome's pages (BROWSER_DESIGN.md,
    #33)? Emulating (TCG), it doesn't notice a change to the second page of an
    instruction that's on two, and goes on running the old one."""
    sector = os.path.join(RIG, "sector.img")
    with open(sector, "wb") as f:
        f.write(SECTOR)
    try:
        r = subprocess.run(["qemu-system-x86_64", "-accel", "tcg", "-display", "none", "-no-reboot", "-drive", "format=raw,snapshot=on,file=" + sector,
                            "-debugcon", "stdio", "-global", "isa-debugcon.iobase=0xe9", "-device", "isa-debug-exit,iobase=0xf4"],
                           stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=30)
    except subprocess.TimeoutExpired:
        return False
    return r.stdout.strip() == b"O"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("targets", nargs="*", metavar="TARGET")
    ap.add_argument("--list", action="store_true", help="the targets, and stop")
    ap.add_argument("--run", metavar="PATH", help="run this program (a path on the VEILOS disk) instead of a target")
    ap.add_argument("--args", default="", help="its arguments")
    ap.add_argument("--expect", help="a regular expression it should write (default: it should exit with 0)")
    ap.add_argument("--stdout", action="store_true", help="it's a GUI program: log what it writes to standard output")
    ap.add_argument("--add", action="append", default=[], metavar="HOST=GUEST", help="also put this file or folder on the disk")
    ap.add_argument("--from", action="append", default=[], metavar="NAME=DIR", dest="here", help="take this download's files from a folder here (names: %s)" % ", ".join(DOWNLOADS))
    ap.add_argument("--trace", action="store_true", help="log its system calls")
    ap.add_argument("--admin", action="store_true", help="its user is an administrator, not an ordinary one")
    ap.add_argument("--performance", action="store_true", help="hold it in Performance Mode")
    ap.add_argument("--zero", action="store_true", help="missing functions return 0 instead of ending it")
    ap.add_argument("--timeout", type=int, metavar="SECONDS", help="for each target, boot included")
    ap.add_argument("--minutes", type=int, default=5, help="how long the -tabs targets go on, once they're open (default %(default)s)")
    ap.add_argument("--cpus", type=int, default=2, help="each VM's (default 2: programs run on all but the first)")
    ap.add_argument("--memory", default="4G", help="each VM's (default 4G)")
    ap.add_argument("--jobs", type=int, default=max(1, min(3, (os.cpu_count() or 2) // 2)), help="VMs at once (default %(default)s)")
    ap.add_argument("--keep-memory", action="store_true", help="of a VM that got stuck, keep the memory too (memory.elf, as large as --memory)")
    ap.add_argument("--no-build", action="store_true", help="use the kernel already built")
    options = ap.parse_args()
    for spec in options.here:
        name, _, folder = spec.partition("=")
        if name not in DOWNLOADS or not os.path.exists(folder):
            ap.error("--from %s: it's NAME=DIR, of a download and what's there" % spec)
        HERE_ALREADY[name] = os.path.abspath(folder)
    global minutes
    minutes = options.minutes
    for name in TARGETS:
        if name.endswith("-tabs"):
            TARGETS[name].timeout += 60 * minutes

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
        chosen = {name: TARGETS[name] for name in options.targets or [n for n, t in TARGETS.items() if t.needs != "google" or "google" in HERE_ALREADY]}
    if not shutil.which("qemu-system-x86_64"):
        sys.exit("QEMU isn't installed (qemu-system-x86_64)")

    os.makedirs(RIG, exist_ok=True)
    # The disk is made anew each time: another rig's VMs would find it changed
    # while they read it, and their programs crash. (Held until this ends.)
    busy = open(os.path.join(RIG, "busy"), "w")
    try:
        import fcntl
        fcntl.flock(busy, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except ImportError:
        pass  # Windows
    except OSError:
        sys.exit("a test rig is running in " + os.path.relpath(RIG) + " already: wait for it, or use another checkout")
    if runs_old_code():
        say("WARNING: this QEMU sometimes runs old code after a program has changed it, which can\n"
            "crash Chrome's pages. That isn't VEILOS's doing. QEMU 8.2.6, 9.0.2, 9.1 and later don't.")
    if not options.no_build:
        build_kernel()
    programs = [t for t in chosen.values() if not t.desktop]
    # One disk for the ordinary users' programs, one for administrators'.
    disks = {}
    for t in programs:
        disks.setdefault(options.admin or t.admin, set()).add(t.needs)
    disks = {admin: make_disk(sorted(needs - {None}), options.add, admin) for admin, needs in disks.items()}

    def one(item):
        name, target = item
        ok, report = judge(name, target, *boot(name, target, disks.get(options.admin or target.admin), options))
        say(report + "\n  log:      " + os.path.relpath(os.path.join(RIG, "runs", name, "serial.log")))
        return ok

    say("running %s..." % ", ".join(chosen))
    with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
        passed = list(pool.map(one, chosen.items()))
    say("%d of %d did what they should" % (sum(passed), len(passed)))
    sys.exit(0 if all(passed) else 1)


if __name__ == "__main__":
    main()
