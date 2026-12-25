#!/bin/sh
# Build the W59 (G6) OpenGL tests on Linux with mingw-w64, copy them to
# storage/tests/, and record what Mesa's llvmpipe draws (expected/glN.ref, a
# PPM) under Wine. gl4 is OpenGL 2.1 and GLSL 1.20, gl5 3.1 and 1.40, gl6 3.3
# core and 3.30. Run from anywhere: sh win32/tests/w59/build.sh
# Needs x86_64-w64-mingw32-gcc, 64-bit Wine and an X display with GLX
# (Xvfb :99 +extension GLX; DISPLAY=:99).
#
# How each test compares: 96x96 panels, each "ok" while no more than 3% of
# its pixels are off by more than 6 of 255 in some channel (glt.h). `glN.exe
# stats` says how far off, `glN.exe save FILE.ppm` keeps the picture.
#
# expected/glN.out is what must be printed. It's Mesa's own output but for
# one line of gl4: a smooth point covers what it should, which Mesa's
# software renderer gets wrong.
set -e
cd "$(dirname "$0")"
OUT=../../../storage/tests
mkdir -p build expected "$OUT"
export WINEDEBUG=-all LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe WINEDLLOVERRIDES=opengl32=b
WINE=${WINE:-wine64}
for t in gl4 gl5 gl6; do
    x86_64-w64-mingw32-gcc -O1 -Wall -s -o build/$t.exe $t.c -lopengl32 -lgdi32 -luser32
    cp build/$t.exe "$OUT/"
    (cd build && "$WINE" ./$t.exe record $t.ref >/dev/null)
    cp build/$t.ref expected/
    cp build/$t.ref "$OUT/"
    (cd build && "$WINE" ./$t.exe | tr -d '\r' | sed 's/^a smooth point: wrong$/a smooth point: covers what it should/' >../expected/$t.out)
done
# gl7 has no pictures: what reaches past the end of buffers, arrays and layers
# touches nothing outside. OpenGL leaves the values undefined, so Mesa's
# aren't the reference: gl7.out is what opengl32.dll promises (zeros).
x86_64-w64-mingw32-gcc -O1 -Wall -s -o build/gl7.exe gl7.c -lopengl32 -lgdi32 -luser32
cp build/gl7.exe "$OUT/"
echo "built: gl4.exe gl5.exe gl6.exe gl7.exe"
