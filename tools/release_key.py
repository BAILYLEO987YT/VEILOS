#!/usr/bin/env python3
"""Keys that sign VEILOS's releases (UPDATE_DESIGN.md, "Signing").

    release_key.py root ROOT.pem
        Make the root key. Do this once, on a computer you trust, and keep
        ROOT.pem offline: never in the repository, never in CI. Prints the line
        to put in src/sys/update/root_key.txt.
    release_key.py release ROOT.pem RELEASE.pem [--days 365]
        Make a release key, approved by the root key for that long. RELEASE.pem
        goes into the GitHub secret VEILOS_RELEASE_KEY; the approval (public)
        is written to tools/release/release-key.txt, to commit.
    release_key.py sign VEILOS-update.txt
        Write VEILOS-update.sig beside it. The key is in the environment
        variable VEILOS_RELEASE_KEY. CI does this.
    release_key.py verify VEILOS-update.txt
        Check VEILOS-update.sig against the root key in the source, as VEILOS does.

--approval FILE and --root-key FILE name other places for the two public files.
Needs OpenSSL 3 (`openssl`).
"""
import argparse
import os
import subprocess
import sys
import tempfile
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SPKI = bytes.fromhex("302a300506032b6570032100")


def openssl(*args):
    r = subprocess.run(["openssl", *args], capture_output=True)
    if r.returncode:
        sys.exit("openssl %s: %s" % (args[0], r.stderr.decode(errors="replace").strip()))
    return r.stdout


def make(path):
    if os.path.exists(path):
        sys.exit("%s exists already: not overwritten" % path)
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
        return subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER", "-inkey", k, "-in", m, "-sigfile", s], capture_output=True).returncode == 0
    return with_files(run, SPKI + bytes.fromhex(key), message, bytes.fromhex(sig))


def grant(key, until):
    return ("VEILOS release key v1\nkey=%s\nuntil=%s\n" % (key, until)).encode()


def signed(manifest):
    return b"VEILOS update manifest v1\n" + manifest


def fields(path):
    with open(path) as f:
        return dict(l.strip().split("=", 1) for l in f if "=" in l and not l.startswith("#"))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("what", choices=["root", "release", "sign", "verify"])
    ap.add_argument("files", nargs="+")
    ap.add_argument("--days", type=int, default=365)
    ap.add_argument("--approval", default=os.path.join(REPO, "tools/release/release-key.txt"))
    ap.add_argument("--root-key", default=os.path.join(REPO, "src/sys/update/root_key.txt"))
    a = ap.parse_args()
    if len(a.files) != (2 if a.what == "release" else 1):
        ap.error("wrong number of files")

    if a.what == "root":
        make(a.files[0])
        print("Keep %s offline. In src/sys/update/root_key.txt, a line of its own:\n%s" % (a.files[0], public(a.files[0])))
    elif a.what == "release":
        root, key = a.files
        make(key)
        until = int(time.time()) + a.days * 86400
        pub = public(key)
        with open(a.approval, "w", newline="\n") as f:
            f.write("# The release key CI signs with, approved by the root key (public).\nkey=%s\nuntil=%d\nroot=%s\n" % (pub, until, sign(root, grant(pub, until))))
        print("%s written: commit it. %s goes into the secret VEILOS_RELEASE_KEY; then delete it." % (a.approval, key))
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
            with open(a.root_key) as f:
                roots = [l.strip() for l in f if len(l.strip()) == 64 and not l.startswith("#")]
            if not roots:
                sys.exit("%s has no key" % a.root_key)
            s = fields(sig)
            if not good(roots[0], grant(s["key"], s["until"]), s["root"]):
                sys.exit("the root key didn't approve this release key")
            if int(s["until"]) < time.time():
                sys.exit("the release key has expired")
            if not good(s["key"], signed(manifest), s["sig"]):
                sys.exit("the signature is wrong")
            print("signed, and approved by the root key")


main()
