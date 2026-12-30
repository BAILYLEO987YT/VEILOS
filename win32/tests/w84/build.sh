#!/bin/sh
# Build the W84 test, x86a.exe (a 32-bit program), and copy it to
# storage/tests. Needs i686-w64-mingw32-gcc.
set -e
cd "$(dirname "$0")"
mkdir -p build
i686-w64-mingw32-gcc -Os -Wall -Wno-builtin-declaration-mismatch -nostdlib -ffreestanding -fno-asynchronous-unwind-tables -mconsole -s -Wl,--no-insert-timestamp -Wl,-e,_start -o build/x86a.exe x86a.c -lkernel32 -luser32 -lole32 -loleaut32
cp build/x86a.exe ../../../storage/tests/
