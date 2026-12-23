# Recovery and safe mode tests

QEMU tests for `src/sys/recovery`, under OVMF and SeaBIOS. They break a disk
or the running kernel for real (mtools edits, Windows drivers that fault or
hang, crashes and hangs written in through the gdb stub), then drive the
recovery screen by keyboard and check the disk and the serial log.

Needs `qemu-system-x86 ovmf mtools clang lld` and Python 3.

    export VEILOS_TEST_DIR=/some/folder/outside/the/repo
    # on main (the build compared with):
    bash tools/recovery_test/build.sh base
    # on the branch:
    bash tools/recovery_test/build.sh new
    cd tools/recovery_test
    python3 golden.py && python3 bob.py   # once: disks with ann (admin), bob (standard)
    python3 suite.py                      # drivers and the kernel crash or hang
    python3 suite2.py                     # broken files, accounts, F8, safe mode, power cuts
    python3 suite3.py two full guest      # two sign-in steps, disk full, guest
    python3 timing.py uefi 9              # start time against base; run it alone

The suites take names to pick cases (`suite2.py theme usb uefi`), run four VMs
at once and print PASS or FAIL with what was checked. Screenshots and serial
logs are in `$VEILOS_TEST_DIR/out`. `survey.py` shows what each failure does
to the build in `base`; `kprobe.py` presses F8 very early; `setpage.py` is an
unfinished test of the Settings button (`suite3.py settings` doesn't reach the
page).
