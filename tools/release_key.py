#!/usr/bin/env python3
"""Keys that sign VEILOS's releases (UPDATE_DESIGN.md, "Signing").

    release_key.py root ROOT.pem
        Make the root key. Do this once, on a computer you trust, and keep
        ROOT.pem offline: never in the repository, never in CI. Its public
        half goes into src/sys/update/root_key.txt, to commit.
    release_key.py release ROOT.pem RELEASE.pem [--days 365]
        Make a release key, approved by the root key for that long. RELEASE.pem
        goes into the secret VEILOS_RELEASE_KEY of the GitHub environment
        "release"; the approval (public) is written to tools/release/release-key.txt, to commit.
    release_key.py sign VEILOS-update.txt
        Write VEILOS-update.sig beside it. The key is in the environment
        variable VEILOS_RELEASE_KEY. CI does this.
    release_key.py verify VEILOS-update.txt
        Check VEILOS-update.sig against the root key in the source, as VEILOS does.

    release_key.py check
        Check that the root key in the source approved the release key there.

--approval FILE and --root-key FILE name other places for the two public files.
Needs OpenSSL 3 (`openssl`; on Windows, Git's own is found by itself).
"""
import argparse
import os
import shutil
import subprocess
import sys
import tempfile
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SPKI = bytes.fromhex("302a300506032b6570032100")


def find_openssl():
    # Git for Windows has it, but not where PowerShell looks.
    places = [os.path.join(os.environ.get(v, ""), "Git", "usr", "bin", "openssl.exe") for v in ("ProgramFiles", "LOCALAPPDATA")]
    places.append(os.path.join(os.environ.get("LOCALAPPDATA", ""), "Programs", "Git", "usr", "bin", "openssl.exe"))
    git = shutil.which("git")
    if git:
        places.append(os.path.join(os.path.dirname(os.path.dirname(git)), "usr", "bin", "openssl.exe"))
    if os.name != "nt":
        places = []
    for p in [shutil.which("openssl"), *places]:
        if p and os.path.isfile(p):
            return p
    sys.exit("OpenSSL 3 wasn't found. On Windows it comes with Git (https://git-scm.com).")


def openssl(*args):
    r = subprocess.run([find_openssl(), *args], capture_output=True)
    if r.returncode:
        sys.exit("openssl %s: %s" % (args[0], r.stderr.decode(errors="replace").strip()))
    return r.stdout


def make(path):
    if os.path.exists(path):
        sys.exit("%s exists already: not overwritten" % path)
    if not os.path.isdir(os.path.dirname(os.path.abspath(path))):
        sys.exit("%s: there is no such folder" % os.path.dirname(os.path.abspath(path)))
    try:
        inside = os.path.commonpath([os.path.realpath(path), os.path.realpath(REPO)]) == os.path.realpath(REPO)
    except ValueError:  # another drive
        inside = False
    if inside:
        sys.exit("%s is inside the repository, where a private key could be published by mistake: choose a folder outside it" % path)
    pem = openssl("genpkey", "-algorithm", "ed25519")
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as f:
        f.write(pem)


def public(path):
    der = openssl("pkey", "-in", path, "-pubout", "-outform", "DER")
    if not der.startswith(SPKI) or len(der) != 44:
        sys.exit("%s isn't an Ed25519 key" % path)
    return der[len(SPKI):].hex()


def with_files(run, *contents):
    with tempfile.TemporaryDirectory() as d:
        paths = []
        for i, c in enumerate(contents):
            paths.append(os.path.join(d, str(i)))
            with os.fdopen(os.open(paths[-1], os.O_WRONLY | os.O_CREAT, 0o600), "wb") as f:
                f.write(c)
        return run(*paths)


def sign(key, message):
    return with_files(lambda m: openssl("pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", m), message).hex()


def good(key, message, sig):
    def run(k, m, s):
        return subprocess.run([find_openssl(), "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER", "-inkey", k, "-in", m, "-sigfile", s], capture_output=True).returncode == 0
    return with_files(run, SPKI + bytes.fromhex(key), message, bytes.fromhex(sig))


def grant(key, until):
    return ("VEILOS release key v1\nkey=%s\nuntil=%s\n" % (key, until)).encode()


def signed(manifest):
    return b"VEILOS update manifest v1\n" + manifest


def fields(path):
    with open(path) as f:
        return dict(l.strip().split("=", 1) for l in f if "=" in l and not l.startswith("#"))


def root_keys(path):
    if not os.path.exists(path):
        return []
    with open(path) as f:
        return [l.strip() for l in f if len(l.strip()) == 64 and not l.startswith("#")]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("what", choices=["root", "release", "sign", "verify", "check"])
    ap.add_argument("files", nargs="*")
    ap.add_argument("--days", type=int, default=365)
    ap.add_argument("--approval", default=os.path.join(REPO, "tools/release/release-key.txt"))
    ap.add_argument("--root-key", default=os.path.join(REPO, "src/sys/update/root_key.txt"))
    a = ap.parse_args()
    if len(a.files) != {"release": 2, "check": 0}.get(a.what, 1):
        ap.error("wrong number of files")

    if a.what == "root":
        # Installed systems take only what the first one approves.
        if root_keys(a.root_key):
            sys.exit("%s has a root key already; replacing it would leave installed systems unable to update" % a.root_key)
        make(a.files[0])
        pub = public(a.files[0])
        with open(a.root_key, "a", newline="\n") as f:
            f.write(pub + "\n")
        print("%s written: keep it offline, with a second copy, and show it to nobody.\n%s has its public half: commit it.\n%s" % (a.files[0], a.root_key, pub))
    elif a.what == "release":
        root, key = a.files
        roots = root_keys(a.root_key)
        if not roots or public(root) != roots[0]:
            sys.exit("%s isn't the root key %s names, so no VEILOS would take what it approves" % (root, a.root_key))
        make(key)
        until = int(time.time()) + a.days * 86400
        pub = public(key)
        with open(a.approval, "w", newline="\n") as f:
            f.write("# The release key CI signs with, approved by the root key (public).\nkey=%s\nuntil=%d\nroot=%s\n" % (pub, until, sign(root, grant(pub, until))))
        print("%s written: commit it. %s goes into the secret VEILOS_RELEASE_KEY; then delete it." % (a.approval, key))
    elif a.what == "check":
        g, roots = fields(a.approval), root_keys(a.root_key)
        if not roots or not good(roots[0], grant(g["key"], g["until"]), g["root"]):
            sys.exit("%s isn't approved by the root key in %s" % (a.approval, a.root_key))
        if int(g["until"]) < time.time():
            sys.exit("the release key has expired")
        print("the release key is approved until %s" % time.strftime("%Y-%m-%d", time.gmtime(int(g["until"]))))
    else:
        with open(a.files[0], "rb") as f:
            manifest = f.read()
        sig = os.path.join(os.path.dirname(a.files[0]), "VEILOS-update.sig")
        if a.what == "sign":
            g = fields(a.approval)
            pem = os.environ.get("VEILOS_RELEASE_KEY", "").strip().encode() + b"\n"

            def run(k):
                if public(k) != g["key"]:
                    sys.exit("VEILOS_RELEASE_KEY isn't the key %s approves" % a.approval)
                return sign(k, signed(manifest))
            s = with_files(run, pem)
            with open(sig, "w", newline="\n") as f:
                f.write("VEILOS SIGNATURE 1\nkey=%s\nuntil=%s\nroot=%s\nsig=%s\n" % (g["key"], g["until"], g["root"], s))
            print("%s written" % sig)
        else:
            roots = root_keys(a.root_key)
            if not roots:
                sys.exit("%s has no key" % a.root_key)
            s = fields(sig)
            if not good(roots[0], grant(s["key"], s["until"]), s["root"]):
                sys.exit("the root key didn't approve this release key")
            if int(s["until"]) < time.time():
                sys.exit("the release key has expired")
            if not good(s["key"], signed(manifest), s["sig"]):
                sys.exit("the signature is wrong")
            days = int((int(s["until"]) - time.time()) // 86400)
            print("signed, and approved by the root key; the release key is good for %d more days" % days)
            if days < 45 and os.environ.get("GITHUB_ACTIONS"):
                print("::warning::The release key runs out in %d days, and then no update is published: make another (UPDATE_DESIGN.md, Signing)." % days)


main()
