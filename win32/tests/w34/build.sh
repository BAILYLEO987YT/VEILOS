#!/bin/sh
# Build the W34 D3DKMT test (Rust, x86_64-pc-windows-msvc), copy it to
# storage/tests/kmt1.exe, and run it on Windows (into build/, not kept:
# it describes this machine's GPUs).
#
# kmt1 lists the display adapters through gdi32's D3DKMT* calls (as a
# user-mode display driver starts), asks each what it is and which
# user-mode driver it has, and passes K4's test escape (WDDM_DESIGN.md,
# W5a). On VEILOS it needs a full WDDM driver running: K4 in QEMU
# (`driver load /tests/k4wddm.sys`) or NVIDIA's on the test PC.
# Run from anywhere: sh win32/tests/w34/build.sh
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p "$OUT"
CARGO_TARGET_DIR=build cargo build --release --target x86_64-pc-windows-msvc
cp build/x86_64-pc-windows-msvc/release/kmt1.exe "$OUT/"
(timeout 60 ./build/x86_64-pc-windows-msvc/release/kmt1.exe >build/kmt1.out 2>build/kmt1.err; echo "exit $?" >>build/kmt1.out) || true
echo "built: kmt1.exe"
