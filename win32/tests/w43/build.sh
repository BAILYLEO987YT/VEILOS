#!/bin/sh
# Build the W43 test (W6a, WDDM_DESIGN.md): dxg1.exe, Direct3D 11 through
# d3d11.dll on the GPU, copied to storage/tests. Then it runs on Windows,
# where Windows' D3D11 uses this machine's GPU: that checks the test itself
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
(timeout 60 ./build/dxg1.exe >build/dxg1.out 2>&1; echo "exit $?" >>build/dxg1.out) || true
grep -q "^dxg1: pass" build/dxg1.out || { echo "dxg1 fails on Windows:"; cat build/dxg1.out; exit 1; }
echo "built: dxg1.exe (passes on Windows)"
