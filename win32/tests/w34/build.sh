#!/bin/sh
# Build the W34 drag-and-drop test (no_std Rust, x86_64-pc-windows-msvc, as
# the system DLLs are) and copy it to storage/tests/drop1.exe.
#
# A window that takes files dropped on it (DragAcceptFiles) and shows what
# DragQueryFileW/A and DragQueryPoint say about each drop. Part of it is a
# child control: a drop there goes to the window too (the nearest parent
# that accepts files). N stops it accepting files (a drop then does nothing),
# Y starts again.
#
# Interactive: drag files onto it from the File Manager or the desktop.
# Runs on Windows too, where the same drops show the same lines.
# Run from anywhere: sh win32/tests/w34/build.sh (Git Bash on Windows with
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
cp build/x86_64-pc-windows-msvc/release/drop1.exe "$OUT/"
echo "built: drop1.exe"
