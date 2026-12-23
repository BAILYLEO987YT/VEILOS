#!/bin/sh
# Build the W43 tests (W6, WDDM_DESIGN.md): dxg1.exe (W6a), dxg2.exe (W6c,
# queries) and dxg3.exe (W6f, unordered access views in draws), Direct3D 11
# through d3d11.dll on the GPU, copied to storage/tests. Then they run on
# Windows, where Windows' D3D11 uses this machine's GPU: that checks the test itself
# (output in build/, not kept: it describes this machine). Needs MSVC and
# the Windows SDK. Run from anywhere.
set -e
export MSYS_NO_PATHCONV=1
cd "$(dirname "$0")"
KITS="C:/Program Files (x86)/Windows Kits/10"
VER=10.0.26100.0
VC="C:/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/14.51.36231"
OUT=../../../storage/tests
mkdir -p build "$OUT"
export INCLUDE="$VC/include;$KITS/Include/$VER/ucrt;$KITS/Include/$VER/um;$KITS/Include/$VER/shared"
export LIB="$VC/lib/x64;$KITS/Lib/$VER/ucrt/x64;$KITS/Lib/$VER/um/x64"
"$VC/bin/Hostx64/x64/cl.exe" /nologo /O2 /W3 /MD /D_CRT_SECURE_NO_WARNINGS dxg1.c /Fobuild/dxg1.obj /Febuild/dxg1.exe /link d3d11.lib dxguid.lib user32.lib /SUBSYSTEM:CONSOLE
cp build/dxg1.exe "$OUT/"
"$KITS/bin/$VER/x64/fxc.exe" /nologo /T vs_4_0 /E vs40_main /Fh build/dxg2_vs40_main.h /Vn vs40_main dxg2.hlsl >/dev/null
"$KITS/bin/$VER/x64/fxc.exe" /nologo /T ps_4_0 /E ps40_main /Fh build/dxg2_ps40_main.h /Vn ps40_main dxg2.hlsl >/dev/null
"$VC/bin/Hostx64/x64/cl.exe" /nologo /O2 /W3 /MD /D_CRT_SECURE_NO_WARNINGS dxg2.c /Fobuild/dxg2.obj /Febuild/dxg2.exe /link d3d11.lib dxguid.lib user32.lib /SUBSYSTEM:CONSOLE
cp build/dxg2.exe "$OUT/"
for e in vs50_main ps50_count ps50_image ps50_read ps50_mip ps50_append cs50_append cs50_fill cs50_mip; do
    "$KITS/bin/$VER/x64/fxc.exe" /nologo /T ${e%%50_*}_5_0 /E $e /Fh build/dxg3_$e.h /Vn $e dxg3.hlsl >/dev/null
done
"$VC/bin/Hostx64/x64/cl.exe" /nologo /O2 /W3 /MD /D_CRT_SECURE_NO_WARNINGS dxg3.c /Fobuild/dxg3.obj /Febuild/dxg3.exe /link d3d11.lib dxguid.lib user32.lib /SUBSYSTEM:CONSOLE
cp build/dxg3.exe "$OUT/"
(timeout 60 ./build/dxg1.exe >build/dxg1.out 2>&1; echo "exit $?" >>build/dxg1.out) || true
grep -q "^dxg1: pass" build/dxg1.out || { echo "dxg1 fails on Windows:"; cat build/dxg1.out; exit 1; }
for m in "" warp; do
    (timeout 60 ./build/dxg2.exe $m >build/dxg2$m.out 2>&1; echo "exit $?" >>build/dxg2$m.out) || true
    grep -q "^dxg2: pass" build/dxg2$m.out || { echo "dxg2 $m fails on Windows:"; cat build/dxg2$m.out; exit 1; }
    (timeout 60 ./build/dxg3.exe $m >build/dxg3$m.out 2>&1; echo "exit $?" >>build/dxg3$m.out) || true
    grep -q "^dxg3: pass" build/dxg3$m.out || { echo "dxg3 $m fails on Windows:"; cat build/dxg3$m.out; exit 1; }
done
echo "built: dxg1.exe, dxg2.exe and dxg3.exe (pass on Windows)"
