#!/bin/sh
# Build the W69 test, old1.exe (bad addresses given to the kernel), and copy
# it to storage/tests. Needs clang, lld-link and llvm-dlltool only: it uses
# no C runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
printf 'LIBRARY kernel32.dll\nEXPORTS\n GetStdHandle\n WriteFile\n ExitProcess\n GetCommandLineA\n GetModuleHandleA\n GetProcAddress\n LoadLibraryA\n CreateFileW\n' > build/kernel32.def
printf 'LIBRARY ntdll.dll\nEXPORTS\n NtAllocateVirtualMemory\n NtFreeVirtualMemory\n NtProtectVirtualMemory\n NtReadVirtualMemory\n NtWriteVirtualMemory\n NtCreateSection\n NtMapViewOfSection\n NtUnmapViewOfSection\n NtCreateEvent\n NtCreateDirectoryObject\n NtQueryObject\n NtSetEvent\n NtQueryInformationProcess\n NtOpenProcess\n NtClose\n' > build/ntdll.def
for d in kernel32 ntdll; do llvm-dlltool -m i386:x86-64 -d build/$d.def -l build/$d.lib; done
clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fshort-wchar -c old1.c -o build/old1.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/old1.exe build/old1.obj build/kernel32.lib build/ntdll.lib
cp build/old1.exe "$OUT/"
