#!/bin/sh
# Build A7's sample sign-in method driver (veilauth.c) with clang and
# lld-link, and copy it to storage/tests/veilauth.sys. No WDK needed: the
# driver declares what it uses and imports only MmGetSystemRoutineAddress
# and DbgPrint, from an import library made here. Run from anywhere (Linux
# or MSYS2, with clang, llvm-dlltool and lld-link on the PATH).
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
cat > build/ntoskrnl.def <<'DEF'
LIBRARY ntoskrnl.exe
EXPORTS
    MmGetSystemRoutineAddress
    DbgPrint
DEF
llvm-dlltool -m i386:x86-64 -d build/ntoskrnl.def -l build/ntoskrnl.lib
clang --target=x86_64-pc-windows-msvc -O2 -Wall -Wextra -ffreestanding -fno-builtin \
    -fno-stack-protector -mno-stack-arg-probe -mno-red-zone -c veilauth.c -o build/veilauth.obj
lld-link /nologo /DRIVER /SUBSYSTEM:NATIVE /ENTRY:DriverEntry /NODEFAULTLIB /MACHINE:X64 \
    build/veilauth.obj build/ntoskrnl.lib /OUT:build/veilauth.sys
cp build/veilauth.sys "$OUT/"
echo "built: veilauth.sys"
