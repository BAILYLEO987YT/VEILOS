#!/bin/sh
# Build the Direct3D 10 tests and copy them to storage/tests/. With MinGW-w64
# (`apt-get install mingw-w64`, or MSYS2), and Microsoft's d3dcompiler_47.dll
# for the shaders: put it (it is in the Windows SDK, Redist/D3D/x64) in build/.
# Off Windows, WINE names the command that runs Windows programs.
#
# d10_dx1, 2, 3 and 5 are win32/tests/w29's dx1.c, dx2.c, dx3.c and dx5.c, not
# changed: shim/d3d11.h turns their calls into Direct3D 10.1's. They draw the
# scenes the Direct3D 11 tests draw and compare them with the same .ref files,
# which Windows' WARP drew. (dx4, 6 and 7 are compute and tessellation, which
# Direct3D 10 doesn't have.)
#
# fx1.exe is the effects framework: what it prints is expected/fx1.out, and it
# draws each pass with an effect and by hand with Direct3D 11; the pictures
# must be the same. fx3.exe is what effects' numbers are and become; it prints
# what Wine 9.0's d3d10.dll does, expected/fx3.out.
#
# `sh build.sh compare` also builds build/fx1n.exe: fx1 for Wine 9.0, whose
# d3d10.dll can't load an effect with a string or a pass that sets render
# targets, or read annotations' numbers. `fx1n.exe text` prints without
# drawing. Three answers differ: Wine says S_OK to SetMatrix on a variable that
# isn't there, leaves most of ComputeStateBlockMask out, and streamed nothing
# out.
# Run from anywhere: sh win32/tests/d3d10/build.sh
set -e
cd "$(dirname "$0")"
MODE=$1
OUT=../../../storage/tests
CC="${CC:-x86_64-w64-mingw32-gcc}"
mkdir -p build
[ -f build/d3dcompiler_47.dll ] || { echo "build/d3dcompiler_47.dll is missing (see the top of this script)" >&2; exit 1; }
export WINEDLLOVERRIDES=d3dcompiler_47=n
$CC -O1 -s -Wall -o build/compile.exe compile.c

for t in "dx2 vs40_main vs40_inst ps40_color ps40_tex ps40_math ps40_loop ps40_pos ps41_shadow ps40_flat ps40_index" \
         "dx3 vs40_main ps40_cube ps40_cubelod ps40_vol ps40_volload ps40_arr ps40_arrload ps40_arr1 ps40_dims ps41_cubes" \
         "dx5 vs40_main vs40_turn ps40_main gs40_sprite gs40_explode gs40_adj"; do
    set -- $t
    f=$1; shift
    for e in "$@"; do
        p=$(echo "$e" | sed 's/^\(..\)\(.\)\(.\)_.*/\1_\2_\3/')
        $WINE build/compile.exe ../w29/$f.hlsl $e $p build/${f}_$e.h $e
    done
done
$WINE build/compile.exe fx1.fx - fx_4_0 build/fx1.h fx1
$WINE build/compile.exe fx3.fx - fx_4_0 build/fx3.h fx3
$WINE build/compile.exe fx2.fx - fx_4_0 build/fx2_pool.h fx2_pool 0 POOL
$WINE build/compile.exe fx2.fx - fx_4_0 build/fx2_child.h fx2_child 1

if [ "$MODE" = compare ]; then
    mkdir -p build/n/build
    cp build/fx2_*.h build/n/build/
    cp fx1.c build/n/
    $WINE build/compile.exe fx1.fx - fx_4_0 build/n/build/fx1.h fx1 0 NOTE
    $CC -O1 -s -Wall -DCOMPARE -o build/fx1n.exe build/n/fx1.c -ld3d10 -ld3d11 -ldxgi -ldxguid
fi

# w29's sources include "build/dxN_....h", so they are compiled from a copy.
cp ../w29/dx[1235].c build/
mkdir -p build/build
cp build/dx*.h build/build/
${CC%gcc}dlltool -d d3d10_1.def -l build/libd3d10_1.a
for t in dx1 dx2 dx3 dx5; do
    $CC -O1 -s -w -Ishim -o "$OUT/d10_$t.exe" build/$t.c -Lbuild -ld3d10_1 -ldxgi -ldxguid
done
for t in fx1 fx3; do
    $CC -O1 -s -Wall -o "$OUT/$t.exe" $t.c -ld3d10 -ld3d11 -ldxgi -ldxguid
done
echo "built: d10_dx1 d10_dx2 d10_dx3 d10_dx5 fx1 fx3"
