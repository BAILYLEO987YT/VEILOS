#!/bin/sh
# Build the W40 clipboard and OLE test (no_std Rust, x86_64-pc-windows-msvc, as
# the system DLLs are) and copy it to storage/tests/clipole.exe.
#
# One program, by its first argument: copy (text, a registered format and a
# picture on the clipboard, then exit), paste (what the clipboard has, read
# every way), olepaste (the same through OleGetClipboard), target (a window
# that takes OLE drops and says what came), source (a window that drags text
# and a file when clicked: DoDragDrop). Run them from cmd.exe. Runs on
# Windows too.
# Run from anywhere: sh win32/tests/w40/build.sh (Git Bash on Windows with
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
cp build/x86_64-pc-windows-msvc/release/clipole.exe "$OUT/"
echo "built: clipole.exe"
