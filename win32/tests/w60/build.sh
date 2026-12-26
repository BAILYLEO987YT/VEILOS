#!/bin/sh
# Build the W59 test, edge1.exe (what Edge asks for that Chromium doesn't), and
# copy it to storage/tests. Needs clang, lld-link and llvm-dlltool only: it
# uses no C runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
# The DLL each IMP function comes from; kernel32 unless it's said here.
dll() {
    case $1 in
        Nt*|Rtl*) echo ntdll ;;
        Reg*|*Acl|*Ace|*Sid*|IsToken*) echo advapi32 ;;
        IIDFrom*|Co[GIU]*) echo ole32 ;;
        VariantTime*) echo oleaut32 ;;
        Path*|StrTrim*|GetAccept*|SHLoad*|IUnknown*|ConnectTo*) echo shlwapi ;;
        SH*) echo shell32 ;;
        *FileVersion*) echo version ;;
        Wer*) echo wer ;;
        CreateCompatibleDC|DeleteDC) echo gdi32 ;;
        Uuid*|Rpc*) echo rpcrt4 ;;
        Dns*) echo dnsapi ;;
        ChangeWindow*|GetDC|ReleaseDC|WindowFromDC|GetDesktopWindow|CreateWindow*|DestroyWindow|InSend*|IsHung*) echo user32 ;;
        Ro*) echo api-ms-win-core-winrt-l1-1-0 ;;
        Windows*) echo api-ms-win-core-winrt-string-l1-1-0 ;;
        *) echo kernel32 ;;
    esac
}
for t in edge1; do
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
