#!/usr/bin/env bash
# Build this tree and a "newer build" of it into $VEILOS_TEST_DIR: see README.md.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
d=${VEILOS_TEST_DIR:?set it to a folder outside the repo}
export RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11} PYTHON=${PYTHON:-python3}
out=$repo/target/x86_64-unknown-none/debug
mkdir -p "$d/newer"
sh "$repo/tools/build.sh"

cp "$out/VEIL-OS.boot" "$d/newer/kernel"
head -c 3145728 /dev/urandom >> "$d/newer/kernel"
(cd "$d" && cargo "+${MKIMAGE_TOOLCHAIN:-nightly-2026-11-01}" run --quiet --release \
    --manifest-path "$repo/tools/mkimage/Cargo.toml" -- "$d/newer/kernel" "$d/newer" --bios --uefi \
    --selector "$repo/tools/bootselect/target/x86_64-unknown-uefi/release/bootselect.efi")
rm -rf "$d/newer/storage"
cp -r "$repo/storage" "$d/newer/storage"
rm "$d/newer/storage/system/KernelBase.dll"
echo new > "$d/newer/storage/system/NEWFILE.TXT"

for k in bios uefi; do
    "$PYTHON" "$repo/tools/mkdisk.py" "$d/this-$k.img" --size 512M --boot "$out/veilos-$k.img"
    "$PYTHON" "$repo/tools/mkdisk.py" "$d/newer-$k.img" --size 512M --from "$d/newer/storage" --boot "$d/newer/veilos-$k.img"
done
