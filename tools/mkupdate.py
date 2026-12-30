#!/usr/bin/env python3
"""mkupdate.py OUT_DIR --kernel ELF --loader EFI --commit ID --built UNIX --date DATE [--storage storage] [--test]

The online update of a release (src/sys/update, UPDATE_DESIGN.md), in OUT_DIR:

    VEILOS-update-ID.zip   files.txt (SHA-256, size and name of the others),
                           boot/ (the kernel, the bootloader's UEFI file),
                           root/ (the VEILOS volume's files)
    VEILOS-update.txt      what it is, its size and SHA-256: what VEILOS asks for

--test marks it as a test build: VEILOS_CHANNEL=test when the kernel was built.

The kernel and the loader are tools/build.sh's VEIL-OS.boot and loader.efi.
"""
import argparse
import hashlib
import os
import sys
import zipfile


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("out")
    ap.add_argument("--kernel", required=True)
    ap.add_argument("--loader", required=True)
    ap.add_argument("--commit", required=True)
    ap.add_argument("--built", required=True, type=int)
    ap.add_argument("--date", required=True)
    ap.add_argument("--storage", default="storage")
    ap.add_argument("--test", action="store_true")
    a = ap.parse_args()

    files = [("boot/kernel-x86_64", a.kernel), ("boot/loader.efi", a.loader)]
    for folder, _, names in os.walk(a.storage):
        for n in names:
            path = os.path.join(folder, n)
            files.append(("root/" + os.path.relpath(path, a.storage).replace(os.sep, "/"), path))
    files.sort()
    seen = set()
    for name, _ in files:
        if name.lower() in seen or "\n" in name:
            sys.exit("%s: a name VEILOS's volume can't have twice" % name)
        seen.add(name.lower())

    os.makedirs(a.out, exist_ok=True)
    package = "VEILOS-update-%s.zip" % a.commit
    listing, unpacked = [], 0
    with zipfile.ZipFile(os.path.join(a.out, package), "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        def put(name, data):
            info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data, compresslevel=9)

        for name, path in files:
            with open(path, "rb") as f:
                data = f.read()
            listing.append("%s %d %s\n" % (hashlib.sha256(data).hexdigest(), len(data), name))
            unpacked += len(data)
            put(name, data)
        put("files.txt", "".join(listing).encode())
    with open(os.path.join(a.out, package), "rb") as f:
        whole = f.read()
    with open(os.path.join(a.out, "VEILOS-update.txt"), "w", newline="\n") as f:
        f.write("VEILOS UPDATE 1\ncommit=%s\nbuilt=%d\ndate=%s\nfile=%s\nsize=%d\nunpacked=%d\nsha256=%s\n%s" % (
            a.commit, a.built, a.date, package, len(whole), unpacked, hashlib.sha256(whole).hexdigest(), "channel=test\n" if a.test else ""))
    print("%s: %d files, %.1f MiB (%.1f unpacked)" % (package, len(files), len(whole) / 2**20, unpacked / 2**20))


main()
