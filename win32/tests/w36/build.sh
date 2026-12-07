#!/bin/sh
# Build the W36 network settings test (no_std Rust, x86_64-pc-windows-msvc, as the
# system DLLs are) and copy it to storage/tests/net1.exe.
#
# A console program that prints what Windows programs are told about the
# network: GetNetworkParams (iphlpapi) and its DNS servers. Change them
# (NET DNS in the terminal, or Settings) and run it again. Runs on Windows
# too.
# Run from anywhere: sh win32/tests/w35/build.sh (Git Bash on Windows with
# LLVM, or Linux with lld-link).
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p "$OUT"
if command -v lld-link >/dev/null 2>&1; then
    LINKER=lld-link
else
    LINKER="C:/Program Files/LLVM/bin/lld-link.exe"
fi
CARGO_TARGET_DIR=build cargo build --release --config "target.x86_64-pc-windows-msvc.linker=\"$LINKER\""
cp build/x86_64-pc-windows-msvc/release/net1.exe "$OUT/"
echo "built: net1.exe"
