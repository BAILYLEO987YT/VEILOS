#!/bin/sh
# Build disk1.exe (a disk's size and free space) and copy it to storage/tests.
# Needs clang, lld-link and llvm-dlltool only: no C runtime, no SDK.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
printf 'LIBRARY kernel32.dll\nEXPORTS\n CreateFileW\n WriteFile\n CloseHandle\n DeleteFileW\n GetLastError\n GetStdHandle\n ExitProcess\n GetDiskFreeSpaceExW\n GetDiskFreeSpaceExA\n GetDiskFreeSpaceW\n' > build/kernel32.def
printf 'LIBRARY ntdll.dll\nEXPORTS\n NtQueryVolumeInformationFile\n' > build/ntdll.def
for d in kernel32 ntdll; do llvm-dlltool -m i386:x86-64 -d build/$d.def -l build/$d.lib; done
clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fno-stack-protector -c disk1.c -o build/disk1.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/disk1.exe build/disk1.obj build/kernel32.lib build/ntdll.lib
cp build/disk1.exe "$OUT/"
