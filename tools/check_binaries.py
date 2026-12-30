#!/usr/bin/env python3
"""check_binaries.py [REPO] -- fail if a Microsoft, NVIDIA or Google binary is tracked

VEILOS is public and its releases are made from storage/, so other companies'
programs, DLLs, drivers and firmware mustn't be in the repository (openly
licensed ones, with their licence beside them, are listed in ALLOWED).

Looks at every file git tracks, by what's in it and not by its name:

  - a Windows program, DLL, driver or .mui (anything with a PE header): what
    its version resource says of its company and copyright, and who signed it.
    Its other text doesn't count: VEILOS's own DLLs name root certificates.
  - any other binary file, but for pictures: the companies' names anywhere.
  - zip files (.vpk, .jar, ...): each file in them, the same way.
  - archives and installers this can't look into (.cab, .msi, .7z, ...): never.

CI runs it on every push, and before a release is built. Exit status: 0 if
there are none.
"""
import io
import os
import re
import subprocess
import sys
import zipfile

COMPANIES = ("Microsoft Corp", "NVIDIA Corp", "Google LLC", "Google Inc", "Google Corp")

# Ours to ship: a path's start -> why.
ALLOWED = {
    "storage/FONTS/CascadiaMono.ttf": "SIL Open Font License (storage/FONTS/LICENSES.txt)",
    "storage/FONTS/FALLBACK/DroidSansFallback.ttf": "Apache License 2.0 (storage/FONTS/LICENSES.txt)",
    "storage/FONTS/FALLBACK/NotoColorEmoji.ttf": "SIL Open Font License (storage/FONTS/LICENSES.txt)",
    "storage/FONTS/LIBERATION/": "SIL Open Font License (storage/FONTS/LICENSES.txt)",
    "storage/FONTS/PDF/": "SIL Open Font License (storage/FONTS/LICENSES.txt)",
    # Our own test packages, one by one: a new .msi has to be looked at first.
    "tools/hosttests/src/small.msi": "ours: one made-up text file (tools/hosttests/src/msi.rs)",
    "tools/rig/installers/hello-1.msi": "ours: hello.c and a text file, packed by build.sh beside it",
    "tools/rig/installers/hello-2.msi": "ours: hello.c and a text file, packed by build.sh beside it",
    "tools/rig/installers/hello-3.msi": "ours: hello.c and a text file, packed by build.sh beside it",
}

PICTURES = (b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff", b"GIF8")
CLOSED = {
    b"MSCF": "a cabinet file",
    b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1": "an .msi or other OLE file",
    b"7z\xbc\xaf\x27\x1c": "a 7-Zip archive",
    b"Rar!\x1a\x07": "a RAR archive",
    b"\x1f\x8b\x08": "a gzip file",
    b"\xfd7zXZ\x00": "an xz file",
    b"\x28\xb5\x2f\xfd": "a zstd file",
}


def named(data):
    """The company `data` names, in ASCII or UTF-16, if any does."""
    low = data.lower()
    for c in COMPANIES:
        if c.lower().encode() in low or c.lower().encode("utf-16-le") in low:
            return c
    return None


def signature(data):
    """A PE file's certificates; None if this isn't one."""
    if data[:2] != b"MZ" or len(data) < 64:
        return None
    pe = int.from_bytes(data[60:64], "little")
    if data[pe:pe + 4] != b"PE\0\0":
        return None
    optional = pe + 24
    directories = optional + (112 if data[optional:optional + 2] == b"\x0b\x02" else 96)
    entry = data[directories + 4 * 8:directories + 5 * 8]
    at, size = int.from_bytes(entry[:4], "little"), int.from_bytes(entry[4:], "little")
    return data[at:at + size]


def version_strings(data):
    """(name, value) of the version resource's strings that say whose it is."""
    for key in ("CompanyName", "LegalCopyright", "LegalTrademarks"):
        for m in re.finditer(re.escape((key + "\0").encode("utf-16-le")), data):
            text = data[m.end():m.end() + 512].decode("utf-16-le", "replace").lstrip("\0")
            yield key, text.split("\0")[0]


def problem(data, depth=0):
    """What's wrong with a file, if anything."""
    signed_by = signature(data)
    if signed_by is not None:
        for key, value in version_strings(data):
            if named(value.encode("utf-16-le")):
                return "its %s is %r" % (key, value)
        who = named(signed_by)
        return who and "its signature names %s" % who
    if data[:4] == b"PK\x03\x04":
        if depth == 3:
            return "zip files in zip files: this doesn't look further"
        try:
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                for e in z.infolist():
                    p = problem(z.read(e), depth + 1)
                    if p:
                        return "%s in it: %s" % (e.filename, p)
        except (zipfile.BadZipFile, NotImplementedError, RuntimeError, EOFError, OSError, ValueError, zipfile.zlib.error) as e:
            who = named(data)
            return who and "a damaged zip file that names %s" % who
        return None
    for magic, what in CLOSED.items():
        if data.startswith(magic):
            return "%s, which this can't look into" % what
    if b"\0" not in data or data.startswith(PICTURES):
        return None
    who = named(data)
    return who and "it names %s" % who


def main():
    repo = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    listed = subprocess.run(["git", "-C", repo, "ls-files", "-z"], check=True, stdout=subprocess.PIPE).stdout
    files = [f for f in listed.decode("utf-8", "surrogateescape").split("\0") if f]
    if not files:
        sys.exit("check_binaries: git tracks nothing here")
    found = 0
    for name in files:
        path = os.path.join(repo, name)
        if name.startswith(tuple(ALLOWED)) or os.path.islink(path) or not os.path.isfile(path):
            continue
        with open(path, "rb") as f:
            p = problem(f.read())
        if p:
            found += 1
            print("%s: %s" % (name, p))
            if os.environ.get("GITHUB_ACTIONS"):
                print("::error file=%s::%s" % (name, p))
    if found:
        sys.exit("check_binaries: %d file(s) that may not be ours to publish. Remove them, or, if their "
                 "licence is open and shipped beside them, add them to ALLOWED in tools/check_binaries.py." % found)
    print("check_binaries: none in %d tracked files" % len(files))


if __name__ == "__main__":
    main()
