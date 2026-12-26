#!/bin/sh
# Build the W73 test, max1.exe (windows made maximized), and copy it to
# storage/tests. Needs clang, lld-link and llvm-dlltool only: it uses no C
# runtime and no SDK. Run from anywhere.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build "$OUT"
printf 'LIBRARY kernel32.dll\nEXPORTS\n GetStdHandle\n WriteFile\n ExitProcess\n GetModuleHandleW\n' > build/kernel32.def
printf 'LIBRARY user32.dll\nEXPORTS\n RegisterClassW\n CreateWindowExW\n DefWindowProcW\n DestroyWindow\n ShowWindow\n IsZoomed\n IsWindowVisible\n GetActiveWindow\n GetWindowRect\n GetWindowPlacement\n SetWindowPlacement\n GetWindowLongW\n SendMessageW\n' > build/user32.def
for d in kernel32 user32; do llvm-dlltool -m i386:x86-64 -d build/$d.def -l build/$d.lib; done
clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -fno-builtin -fshort-wchar -c max1.c -o build/max1.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/max1.exe build/max1.obj build/kernel32.lib build/user32.lib
cp build/max1.exe "$OUT/"
