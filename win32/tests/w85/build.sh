#!/bin/sh
# Build the W85 test, beside1.exe (a DLL that needs the one beside it), and
# copy it to storage/tests, with its two DLLs in beside/. Needs clang, lld-link
# and llvm-dlltool only: it uses no C runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT/beside"
rm -f build/*
cc() { clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fshort-wchar "$@"; }
# inner is number 1 of inner.dll, and has no name there.
printf 'LIBRARY inner.dll\nEXPORTS\n inner @1 NONAME\n' > build/inner.def
{ printf 'LIBRARY kernel32.dll\nEXPORTS\n'; sed -n 's/^IMP [^(]*[ *]\([A-Za-z0-9_]*\)(.*/ \1/p' beside1.c | grep -v '^ inner$'; } > build/kernel32.def
for d in inner kernel32; do llvm-dlltool -m i386:x86-64 -d build/$d.def -l build/$d.lib; done
sed 's/__declspec(dllexport) int inner/int inner/' beside1.c > build/inner.c
cc -DINNER -c build/inner.c -o build/inner.obj
cc -DOUTER -c beside1.c -o build/outer.obj
cc -c beside1.c -o build/beside1.obj
lld-link /nologo /Brepro /dll /noentry /def:build/inner.def /out:build/inner.dll /implib:build/unused.lib build/inner.obj
lld-link /nologo /Brepro /dll /noentry /out:build/outer.dll /implib:build/unused.lib build/outer.obj build/inner.lib
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/beside1.exe build/beside1.obj build/kernel32.lib
cp build/beside1.exe "$OUT/"
cp build/inner.dll build/outer.dll "$OUT/beside/"
