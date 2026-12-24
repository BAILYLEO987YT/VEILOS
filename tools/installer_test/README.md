# Installer tests

QEMU tests for `src/sys/install.rs` and `src/userland/installer.rs`, under
OVMF (UEFI) and SeaBIOS (BIOS). They drive the Install VEILOS window by
keyboard and mouse, then check the disks from the host: every file, the
partition tables, `fsck.fat` and `sgdisk -v`, and that the new disk starts
alone.

Needs `qemu-system-x86 ovmf mtools dosfstools gdisk ntfs-3g exfatprogs
python3-pil` and the toolchains `tools/build.sh` uses.

    export VEILOS_TEST_DIR=/some/folder/outside/the/repo   # about 5 GB
    bash tools/installer_test/build.sh       # this tree, and a "newer build" of it
    cd tools/installer_test
    python3 suite.py prepare                 # once a build: disks with a user, sam
    python3 suite.py                         # every case, two VMs at a time (about 8 minutes)
    python3 suite.py install update sleep    # some of them

`suite.py -l` lists the cases. Each prints PASS, or FAIL and what was wrong.
Screenshots, serial logs and disks are in `$VEILOS_TEST_DIR`.

The "newer build" is this one with 3 MiB added to the end of the kernel file
(so its boot partition is bigger), and one file more and one less in /system.

Not covered: refusing a disk with files open on it, a failure while the last
partition table is written, boot files that don't read back as written, and
"Restart anyway" during an install.
