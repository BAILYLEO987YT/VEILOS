#!/bin/sh
# Build the W35 user-mode driver tests (C against the WDK's D3D DDI headers,
# so the structures are Windows' own), copy it to storage/tests/kmt2.exe,
# and run it on Windows (into build/, not kept: it describes this machine's
# GPU). Needs MSVC and the WDK (10.0.26100). Run from anywhere.
#
# kmt2 loads the adapter's D3D11 user-mode driver (UMDRIVERNAME), opens it
# with OpenAdapter10_2 as the D3D runtime does, answering its callbacks
# through D3DKMT, and asks which DDI versions it supports (WDDM_DESIGN.md,
# W5/W6).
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
"$VC/bin/Hostx64/x64/cl.exe" /nologo /O2 /W3 /MD /D_CRT_SECURE_NO_WARNINGS kmt2.c /Fobuild/kmt2.obj /Febuild/kmt2.exe /link gdi32.lib /SUBSYSTEM:CONSOLE
cp build/kmt2.exe "$OUT/"
(timeout 60 ./build/kmt2.exe >build/kmt2.out 2>build/kmt2.err; echo "exit $?" >>build/kmt2.out) || true
# trust1 checks signatures as programs and NVIDIA's driver loader do, with
# Windows' crypt32/wintrust or with the secur32.dll named first.
"$VC/bin/Hostx64/x64/cl.exe" /nologo /O2 /W3 /MD /D_CRT_SECURE_NO_WARNINGS trust1.c /Fobuild/trust1.obj /Febuild/trust1.exe /link /SUBSYSTEM:CONSOLE
cp build/trust1.exe "$OUT/"
# tls1 loads tls1dll.dll (static C++ runtime, as NVIDIA builds) and checks
# its TLS slot and a thread-safe static.
"$VC/bin/Hostx64/x64/cl.exe" /nologo /O2 /MT /EHsc /LD tls1dll.cpp /Fobuild/tls1dll.obj /Febuild/tls1dll.dll
"$VC/bin/Hostx64/x64/cl.exe" /nologo /O2 /W3 /MD tls1.c /Fobuild/tls1.obj /Febuild/tls1.exe /link /SUBSYSTEM:CONSOLE
cp build/tls1.exe build/tls1dll.dll "$OUT/"
(cd build && ./tls1.exe | grep -q "tls1: pass") || { echo "tls1 fails on Windows"; exit 1; }
echo "built: kmt2.exe trust1.exe tls1.exe tls1dll.dll"
