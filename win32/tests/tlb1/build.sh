#!/bin/sh
# Build tlb1 (tlb1.c: the TLB shootdown behind VirtualFree and
# VirtualProtect) in its three modes, with clang and lld-link, no C runtime,
# against an import library for VEILOS's kernel32.dll made from kernel32.def.
# Copies tlb1free.exe, tlb1dcmt.exe and tlb1prot.exe to storage/tests/; run
# them in VEILOS with RUN /tests/tlb1free.exe (etc.) on two CPUs or more.
# Runs on Linux and on Windows (Git Bash with LLVM on the PATH).
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
llvm-dlltool -m i386:x86-64 -d kernel32.def -l build/kernel32.lib
for mode in free:FREE dcmt:DECOMMIT prot:PROTECT; do
    name=tlb1${mode%%:*}
    clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
        -DMODE_${mode#*:} -c tlb1.c -o build/$name.obj
    lld-link /nologo /NODEFAULTLIB /ENTRY:start /SUBSYSTEM:CONSOLE /MACHINE:X64 \
        build/$name.obj build/kernel32.lib /OUT:"$OUT/$name.exe"
done
echo "built: $OUT/tlb1free.exe $OUT/tlb1dcmt.exe $OUT/tlb1prot.exe"
