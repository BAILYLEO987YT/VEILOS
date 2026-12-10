#!/bin/sh
# Build the W39 not-responding test (no_std Rust, x86_64-pc-windows-msvc, as
# the system DLLs are) and copy it to storage/tests/hang1.exe.
#
# A program with a window that answers its messages until it's clicked, then
# spins forever: it stops responding (its title says so after 5 s, and
# closing it asks whether to end it) and keeps one CPU busy, for the Task
# Manager to show and end. Runs on Windows too.
# Run from anywhere: sh win32/tests/w37/build.sh (Git Bash on Windows with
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
cp build/x86_64-pc-windows-msvc/release/hang1.exe "$OUT/"
echo "built: hang1.exe"
