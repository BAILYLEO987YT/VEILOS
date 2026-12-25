#!/bin/sh
# Build path1.exe (a file has one path) and copy it to storage/tests. Needs
# clang, lld-link and llvm-dlltool only: no C runtime, no SDK.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
printf 'LIBRARY kernel32.dll\nEXPORTS\n CreateFileW\n ReadFile\n WriteFile\n CloseHandle\n DeleteFileW\n GetLastError\n GetStdHandle\n ExitProcess\n SetEndOfFile\n ReplaceFileW\n MoveFileExW\n CreateDirectoryW\n RemoveDirectoryW\n ReadDirectoryChangesW\n CreateFileMappingW\n WaitForSingleObject\n CreateEventW\n GetOverlappedResult\n DuplicateHandle\n GetCurrentProcess\n' > build/kernel32.def
printf 'LIBRARY ntdll.dll\nEXPORTS\n NtCreateFile\n NtClose\n NtSetInformationFile\n' > build/ntdll.def
printf 'LIBRARY crypt32.dll\nEXPORTS\n CryptProtectData\n' > build/crypt32.def
for d in kernel32 ntdll crypt32; do llvm-dlltool -m i386:x86-64 -d build/$d.def -l build/$d.lib; done
clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fno-stack-protector -c path1.c -o build/path1.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/path1.exe build/path1.obj build/kernel32.lib build/ntdll.lib build/crypt32.lib
cp build/path1.exe "$OUT/"
