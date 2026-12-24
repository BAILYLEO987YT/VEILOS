#!/bin/bash
# build.sh [base|new]: the kernel, both disk images and the test drivers, into
# $VEILOS_TEST_DIR/<base|new>. "base" is the build compared with (main).
set -e
: "${VEILOS_TEST_DIR:?set it to a folder outside the repository}"
here=$(cd "$(dirname "$0")" && pwd); repo=$(cd "$here/../.." && pwd); to="$VEILOS_TEST_DIR/${1:-new}"
export RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
(cd "$repo" && sh tools/build.sh --disk 512M)
mkdir -p "$to" "$VEILOS_TEST_DIR/drv"
r="$repo/target/x86_64-unknown-none/debug"
cp --sparse=always "$r/veilos-bios-disk.img" "$r/veilos-uefi-disk.img" "$r/VEIL-OS" "$to/"
for f in fault spin fail; do
  clang --target=x86_64-pc-windows-msvc -O1 -ffreestanding -fno-stack-protector -mno-red-zone -c "$here/drivers/$f.c" -o "$VEILOS_TEST_DIR/drv/$f.obj"
  lld-link /driver /subsystem:native /entry:DriverEntry /nodefaultlib "/out:$VEILOS_TEST_DIR/drv/$f.sys" "$VEILOS_TEST_DIR/drv/$f.obj"
done
