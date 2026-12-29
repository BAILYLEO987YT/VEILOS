#!/usr/bin/env python3
"""browser_keys.py KEYS.asc > src/sys/browser/brave_keys.txt

The keys "Get a browser" believes, from the ones Brave publishes for its
releases' checksums: https://brave.com/signing-keys/, "GitHub Checksums -
Release Channel", copied into KEYS.asc. Compare the fingerprints this prints
with ones from elsewhere (gpg --recv-keys, an older release's signature)
before committing: these keys decide what VEILOS installs.

Only Brave's release checksum keys are kept (by their names), RSA with the
exponent 65537. Standard library only.
"""
import base64
import hashlib
import re
import struct
import sys

WANTED = b"Brave Checksums Release"


def packets(data):
    at = 0
    while at < len(data):
        tag = data[at]
        at += 1
        if tag & 0x40:
            kind, n = tag & 63, data[at]
            at += 1
            if 192 <= n < 224:
                n = ((n - 192) << 8) + data[at] + 192
                at += 1
            elif n == 255:
                n, at = struct.unpack_from(">I", data, at)[0], at + 4
            elif n >= 224:
                sys.exit("a packet in pieces")
        else:
            kind, size = tag >> 2 & 15, 1 << (tag & 3)
            if size == 8:
                sys.exit("a packet without a length")
            n, at = int.from_bytes(data[at:at + size], "big"), at + size
        yield kind, data[at:at + n]
        at += n


def main():
    text = open(sys.argv[1], encoding="ascii").read()
    print("# The keys Brave signs its releases' checksums with, from https://brave.com/signing-keys/")
    print('# ("GitHub Checksums - Release Channel"). Made by tools/browser_keys.py: fingerprint, RSA modulus.')
    found = 0
    for block in re.findall(r"-----BEGIN PGP PUBLIC KEY BLOCK-----(.*?)-----END", text, re.S):
        body = "".join(l for l in block.split("\n\n", 1)[1].split() if not re.fullmatch(r"=[A-Za-z0-9+/]{4}", l))
        all_of_it = list(packets(base64.b64decode(body)))
        key = next(b for k, b in all_of_it if k == 6)
        name = next(b for k, b in all_of_it if k == 13)
        if not name.startswith(WANTED):
            print("left out:", name.decode(), file=sys.stderr)
            continue
        if key[0] != 4 or key[5] != 1:
            sys.exit("%s: not a version 4 RSA key" % name.decode())
        bits = struct.unpack_from(">H", key, 6)[0]
        n = key[8:8 + (bits + 7) // 8]
        e = key[8 + len(n) + 2:]
        if int.from_bytes(e, "big") != 65537:
            sys.exit("%s: its exponent isn't 65537" % name.decode())
        fingerprint = hashlib.sha1(b"\x99" + struct.pack(">H", len(key)) + key).hexdigest().upper()
        print("taken:", fingerprint, name.decode(), file=sys.stderr)
        print(fingerprint, n.hex())
        found += 1
    if not found:
        sys.exit("no key of Brave's release checksums there")


if __name__ == "__main__":
    main()
