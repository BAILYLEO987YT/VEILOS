#!/bin/sh
# Build the XInput test and copy it to storage/tests/. With MinGW-w64
# (x86_64-w64-mingw32-gcc: `apt-get install mingw-w64`, or MSYS2).
# expected/xin1.out is what it prints with no controller, which on VEILOS is
# always. To check the calls with one there, build xinput1_4.dll with its
# made-up controller, put it in the disk's /system and run `xin1 pad`:
#   (cd win32 && cargo build --release -p xinput1_4 --features test-pad)
# Run from anywhere: sh win32/tests/xinput/build.sh
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
${CC:-x86_64-w64-mingw32-gcc} -O1 -s -Wall -o "$OUT/xin1.exe" xin1.c
echo "built: xin1.exe"
