#!/bin/sh
# Build the W87 test, online1.exe (a program that goes online), and copy it to
# storage/tests. Needs clang, lld-link and llvm-dlltool only: it uses no C
# runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
rm -f build/*
for d in kernel32:IMP ws2_32:NET; do
    { printf 'LIBRARY %s.dll\nEXPORTS\n' "${d%:*}"; sed -n "s/^${d#*:} [^(]*[ *]\([A-Za-z0-9_]*\)(.*/ \1/p" online1.c; } > "build/${d%:*}.def"
    llvm-dlltool -m i386:x86-64 -d "build/${d%:*}.def" -l "build/${d%:*}.lib"
done
clang --target=x86_64-pc-windows-msvc -O2 -Wall -Wno-parentheses -ffreestanding -fno-builtin -fshort-wchar -mno-stack-arg-probe -c online1.c -o build/online1.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/online1.exe build/online1.obj build/kernel32.lib build/ws2_32.lib
cp build/online1.exe "$OUT/"
