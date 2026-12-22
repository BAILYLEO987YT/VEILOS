#!/bin/sh
# Build the W45 test, start1.exe (what a browser needs to start), and copy it
# to storage/tests. Needs clang, lld-link and llvm-dlltool only: it uses no C
# runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
# The DLL each IMP function comes from; kernel32 unless it's said here.
dll() {
    case $1 in
        Nt*|Rtl*|Ldr*) echo ntdll ;;
        Reg*|*Security*|*Acl*|*Ace|BuildTrustee*) echo advapi32 ;;
        time*) echo api-ms-win-mm-time-l1-1-0 ;;
        *Window*|*Desktop*|GetUserObject*) echo user32 ;;
        *) echo kernel32 ;;
    esac
}
rm -f build/*.def
for f in $(sed -n 's/^IMP [^(]*[ *]\([A-Za-z0-9]*\)(.*/\1/p' start1.c); do
    d=$(dll "$f")
    [ -f "build/$d.def" ] || printf 'LIBRARY %s.dll\nEXPORTS\n' "$d" > "build/$d.def"
    echo " $f" >> "build/$d.def"
done
LIBS=
for def in build/*.def; do
    llvm-dlltool -m i386:x86-64 -d "$def" -l "${def%.def}.lib"
    LIBS="$LIBS ${def%.def}.lib"
done
clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fshort-wchar -c start1.c -o build/start1.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /include:_tls_used /out:build/start1.exe build/start1.obj $LIBS
cp build/start1.exe "$OUT/"
