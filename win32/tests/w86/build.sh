#!/bin/sh
# Build the W86 test, link1.exe (links between programs, and signing in), and
# copy it to storage/tests, with its two DLLs in signin/ (msalruntime.dll there
# is this test's own, with Microsoft's library's name). Needs clang, lld-link
# and llvm-dlltool only: it uses no C runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT/signin"
rm -f build/*
cc() { clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fshort-wchar "$@"; }
printf 'LIBRARY msalruntime.dll\nEXPORTS\n startup\n' > build/msalruntime.def
{ printf 'LIBRARY kernel32.dll\nEXPORTS\n'; sed -n 's/^IMP [^(]*[ *]\([A-Za-z0-9_]*\)(.*/ \1/p' link1.c | grep -v '^ startup$'; } > build/kernel32.def
{ printf 'LIBRARY advapi32.dll\nEXPORTS\n'; sed -n 's/^__declspec(dllimport) int \(Reg[A-Za-z0-9_]*\)(.*/ \1/p' link1.c; } > build/advapi32.def
printf 'LIBRARY shell32.dll\nEXPORTS\n ShellExecuteW\n' > build/shell32.def
for d in msalruntime kernel32 advapi32 shell32; do llvm-dlltool -m i386:x86-64 -d build/$d.def -l build/$d.lib; done
cc -DINNER -c link1.c -o build/inner.obj
cc -DOUTER -c link1.c -o build/outer.obj
cc -c link1.c -o build/link1.obj
lld-link /nologo /Brepro /dll /noentry /out:build/msalruntime.dll /implib:build/unused.lib build/inner.obj
lld-link /nologo /Brepro /dll /noentry /out:build/outer.dll /implib:build/unused.lib build/outer.obj build/msalruntime.lib
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/link1.exe build/link1.obj build/kernel32.lib build/advapi32.lib build/shell32.lib
cp build/link1.exe "$OUT/"
cp build/msalruntime.dll build/outer.dll "$OUT/signin/"
