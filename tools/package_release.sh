#!/usr/bin/env bash
# package_release.sh [STORAGE_DIR] -- build VEILOS into dist/VEILOS.zip
#
# The zip holds what someone needs to try VEILOS without Rust: one disk with
# the bootloader, the kernel and a FAT32 VEILOS volume made from storage/
# (veilos.img boots through the BIOS, for QEMU's SeaBIOS; veilos-uefi.img is
# the same for UEFI machines), the launch scripts in tools/release/, and
# VERSION.txt. GitHub Actions runs this on every push (.github/workflows/release.yml).
# VEILOS_CHANNEL=test makes a test build (test-build.yml).
# STORAGE_DIR defaults to storage/; pass a clean copy to leave out local files.
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"
storage="${1:-storage}"
python="${PYTHON:-python3}"
out=dist/VEILOS

rm -rf dist
mkdir -p "$out"

# What VEILOS's developers test with stays out of the download: the programs
# and drivers in tests/ (8 MB), and two files of filler. Images for testing
# (tools/build.sh --disk) have them.
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
cp -a "$storage/." "$stage/"
rm -rf "$stage/tests" "$stage/LARGE.TXT" "$stage/DATA.BIN"
storage="$stage"

sh tools/build.sh
# Room for a browser (sys/browser: 0.6 GB, and 0.9 GB more while a newer one is
# got) and what it keeps, and still small once zipped: 1.5 GB of empty space
# takes 1.5 MB there.
for kind in bios uefi; do
    "$python" tools/mkdisk.py "$out/veilos-$kind.img" --size 2G --from "$storage" \
        --boot target/x86_64-unknown-none/debug/veilos-$kind.img
done
mv "$out/veilos-bios.img" "$out/veilos.img"

cp tools/release/README.txt tools/release/run-windows.bat tools/release/run.sh "$out/"
{
    echo "VEILOS $(git rev-parse --short HEAD)"
    git log -1 --format='%s%n%cd' --date=iso
} > "$out/VERSION.txt"

# What VEILOS updates itself from (src/sys/update), beside the zip.
"$python" tools/mkupdate.py dist/update --storage "$storage" \
    --kernel target/x86_64-unknown-none/debug/VEIL-OS.boot \
    --loader target/x86_64-unknown-none/debug/loader.efi \
    --commit "$(git rev-parse --short HEAD)" \
    --built "$(git log -1 --format=%ct)" \
    --date "$(git log -1 --format=%cd --date=short)" ${VEILOS_CHANNEL:+--$VEILOS_CHANNEL}

"$python" - <<'EOF'
import os, zipfile
with zipfile.ZipFile("dist/VEILOS.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for root, _, files in os.walk("dist/VEILOS"):
        for f in sorted(files):
            path = os.path.join(root, f)
            info = zipfile.ZipInfo.from_file(path, os.path.relpath(path, "dist"))
            if f.endswith(".sh"):
                info.external_attr = (0o100755 << 16)
            info.compress_type = zipfile.ZIP_DEFLATED
            with open(path, "rb") as src:
                z.writestr(info, src.read(), compresslevel=9)
EOF
ls -l dist/VEILOS.zip
