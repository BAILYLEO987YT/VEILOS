#!/bin/sh
# Build the DirectInput tests and copy them to storage/tests/. With MinGW-w64
# (x86_64-w64-mingw32-gcc: `apt-get install mingw-w64`, or MSYS2).
#
# din1.exe needs no input: compare what it prints with expected/din1.out. The
# answers were compared with Wine 9.0's (there was no Windows at hand); where
# they differ VEILOS has what Microsoft's documentation says: DIPROP_AXISMODE
# and DIPROP_SCANCODE can be read, SetEventNotification refuses an acquired
# device, Poll says DI_NOEFFECT for a device that needs none.
# din2.exe is run with input.py, which presses the keys and moves the mouse
# through QEMU's monitor and checks what the program read.
# Run from anywhere: sh win32/tests/dinput/build.sh
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
for t in din1 din2; do
    ${CC:-x86_64-w64-mingw32-gcc} -O1 -s -Wall -o "$OUT/$t.exe" $t.c -ldinput8 -ldxguid -lole32
    echo "built: $t.exe"
done
