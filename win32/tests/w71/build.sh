#!/bin/sh
# Build the W71 test, only1.exe (memory a program may only read, given to
# system calls to write to), and copy it to storage/tests. Needs clang,
# lld-link and llvm-dlltool only: it uses no C runtime and no SDK. Run from
# anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
# The DLL each IMP function comes from; kernel32 unless it's said here.
dll() {
    case $1 in
        GetStdHandle|WriteFile|ExitProcess|GetLastError|SetLastError|GetModuleHandleW|GetCommandLineW|Sleep|GetTickCount|ReadFile|CreateFileW|CreateProcessW|WaitForSingleObject|GetExitCodeProcess|GetProcAddress|SetFilePointer|WriteConsoleW|SetConsoleTitleW|VirtualAlloc|VirtualProtect|CreateThread) echo kernel32 ;;
        *) echo user32 ;;
    esac
}
for t in only1; do
    mkdir -p "build/$t"
    rm -f "build/$t"/*
    for f in $(sed -n 's/^ *IMP [^(]*[ *]\([A-Za-z0-9]*\)(.*/\1/p' $t.c); do
        d=$(dll "$f")
        [ -f "build/$t/$d.def" ] || printf 'LIBRARY %s.dll\nEXPORTS\n' "$d" > "build/$t/$d.def"
        echo " $f" >> "build/$t/$d.def"
    done
    LIBS=
    for def in "build/$t"/*.def; do
        llvm-dlltool -m i386:x86-64 -d "$def" -l "${def%.def}.lib"
        LIBS="$LIBS ${def%.def}.lib"
    done
    clang --target=x86_64-pc-windows-msvc -O2 -Wall -Wno-deprecated-non-prototype -ffreestanding -fno-builtin -fshort-wchar -c $t.c -o build/$t/$t.obj
    lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/$t/$t.exe build/$t/$t.obj $LIBS
    cp build/$t/$t.exe "$OUT/"
done
