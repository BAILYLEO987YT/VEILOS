#!/bin/sh
# Build the W88 test, awake1.exe (what a program can do to hold off the idle
# lock and sleep), into storage/tests. Needs clang, lld-link and llvm-dlltool
# only: it uses no C runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
mkdir -p build
{ printf 'LIBRARY kernel32.dll\nEXPORTS\n'; sed -n 's/^IMP [^(]*[ *]\([A-Za-z0-9_]*\)(.*/ \1/p' awake1.c; } > build/kernel32.def
llvm-dlltool -m i386:x86-64 -d build/kernel32.def -l build/kernel32.lib
clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fshort-wchar -c awake1.c -o build/awake1.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/awake1.exe build/awake1.obj build/kernel32.lib
cp build/awake1.exe ../../../storage/tests/
