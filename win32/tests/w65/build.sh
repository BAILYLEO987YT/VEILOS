#!/bin/sh
# Build the W65 test, desk1.exe (what a
# low program may do on the user's desktop), and copy it to
# storage/tests. Needs clang, lld-link and llvm-dlltool only: it uses no C
# runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
# The DLL each IMP function comes from; kernel32 unless it's said here.
dll() {
    case $1 in
        Nt*|Rtl*|Ldr*) echo ntdll ;;
        Reg*|*Token*|*Sid*|Revert*|Impersonate*|AccessCheck|CreateProcessAsUser*|*Security*|*Acl*|*Ace|BuildTrustee*) echo advapi32 ;;
        Co[A-Z]*Object*|CoCreate*|CoInit*) echo ole32 ;;
        AddFont*) echo gdi32 ;;
        Av*) echo avrt ;;
        *Window*|*Message*|GetAsyncKeyState|GetSystemMetrics|RegisterClass*|DefWindowProc*|*Clipboard*|GetProcessWindowStation|*Desktop*|GetUserObject*) echo user32 ;;
        WSA*|*sock*|bind|listen|shutdown|getpeername) echo ws2_32 ;;
        *) echo kernel32 ;;
    esac
}
for t in desk1; do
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
    clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fshort-wchar -c $t.c -o build/$t/$t.obj
    lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/$t/$t.exe build/$t/$t.obj $LIBS
    cp build/$t/$t.exe "$OUT/"
done
