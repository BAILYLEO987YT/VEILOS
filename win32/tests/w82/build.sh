#!/bin/sh
# Build the W82 tests: wx1.exe (memory that is writable and
# executable, and files that go at the next start), inst2.exe (does the steps it is given: run a program,
# look for files and registry values) and inst1.exe (installs a program with its installer,
# runs it, and uninstalls it), and copy it to
# storage/tests. Needs clang, lld-link and llvm-dlltool only: it uses no C
# runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
# The DLL each IMP function comes from; kernel32 unless it's said here.
dll() {
    case $1 in
        CommandLineToArgvW|IsUserAnAdmin) echo shell32 ;;
        Reg*) echo advapi32 ;;
        Sys*|Var*) echo oleaut32 ;;
        _invoke_watson) echo api-ms-win-crt-runtime-l1-1-0 ;;
        _*) echo api-ms-win-crt-stdio-l1-1-0 ;;
        *) echo kernel32 ;;
    esac
}
for t in inst1 inst2 wx1; do
    mkdir -p "build/$t"
    rm -f "build/$t"/*
    for f in $(sed -n 's/^ *IMP [^(]*[ *]\([A-Za-z0-9_]*\)(.*/\1/p' $t.c); do
        d=$(dll "$f")
        [ -f "build/$t/$d.def" ] || printf 'LIBRARY %s.dll\nEXPORTS\n' "$d" > "build/$t/$d.def"
        echo " $f" >> "build/$t/$d.def"
    done
    LIBS=
    for def in "build/$t"/*.def; do
        llvm-dlltool -m i386:x86-64 -d "$def" -l "${def%.def}.lib"
        LIBS="$LIBS ${def%.def}.lib"
    done
    clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fshort-wchar -c $t.c -o build/$t/$t.obj
    lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/$t/$t.exe build/$t/$t.obj $LIBS
    cp build/$t/$t.exe "$OUT/"
done
