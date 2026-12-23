#!/bin/sh
# Build exfat1 (exfat1.c: every change a program can make to an exFAT stick)
# with clang and lld-link, no C runtime, against an import library for
# VEILOS's kernel32.dll made from kernel32.def, and copy it to storage/tests/.
# tools/exfat_test/qemu.py runs it. Works on Linux and Windows (Git Bash).
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
llvm-dlltool -m i386:x86-64 -d kernel32.def -l build/kernel32.lib
clang --target=x86_64-pc-windows-msvc -O1 -ffreestanding -fno-stack-protector -mno-stack-arg-probe -Wall -Wextra \
    -c exfat1.c -o build/exfat1.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:start /SUBSYSTEM:CONSOLE /MACHINE:X64 /Brepro \
    build/exfat1.obj build/kernel32.lib /OUT:"$OUT/exfat1.exe"
echo "built: $OUT/exfat1.exe"
