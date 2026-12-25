#!/bin/sh
# Build focus1.exe (which window has the keyboard) and copy it to
# storage/tests. Needs clang, lld-link and llvm-dlltool only: no C runtime, no
# SDK.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
printf 'LIBRARY kernel32.dll\nEXPORTS\n GetStdHandle\n WriteFile\n ExitProcess\n GetCommandLineW\n CreateProcessW\n' > build/kernel32.def
printf 'LIBRARY user32.dll\nEXPORTS\n RegisterClassExW\n CreateWindowExW\n DefWindowProcW\n ShowWindow\n GetMessageW\n TranslateMessage\n DispatchMessageW\n SetTimer\n KillTimer\n' > build/user32.def
for d in kernel32 user32; do llvm-dlltool -m i386:x86-64 -d build/$d.def -l build/$d.lib; done
clang --target=x86_64-pc-windows-msvc -O2 -Wall -Wno-missing-field-initializers -ffreestanding -fno-builtin -fno-stack-protector -fshort-wchar -c focus1.c -o build/focus1.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/focus1.exe build/focus1.obj build/kernel32.lib build/user32.lib
cp build/focus1.exe "$OUT/"
