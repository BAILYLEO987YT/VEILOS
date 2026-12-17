#!/bin/sh
# Write ../src/hw/layout.rs: the Windows structures d3d11.dll's GPU path
# passes to user-mode display drivers and D3DKMT, laid out by MSVC from the
# WDK's headers (layout.c). Needs MSVC and the WDK (10.0.26100), so it runs
# on Windows (Git Bash); the generated file is committed.
set -e
export MSYS_NO_PATHCONV=1
cd "$(dirname "$0")"
KITS="C:/Program Files (x86)/Windows Kits/10"
VER=10.0.26100.0
VC="C:/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/14.51.36231"
export INCLUDE="$VC/include;$KITS/Include/$VER/ucrt;$KITS/Include/$VER/um;$KITS/Include/$VER/shared"
export LIB="$VC/lib/x64;$KITS/Lib/$VER/ucrt/x64;$KITS/Lib/$VER/um/x64"
mkdir -p build
"$VC/bin/Hostx64/x64/cl.exe" /nologo /W3 /MD layout.c /Fobuild/layout.obj /Febuild/layout.exe >build/cl.log || { cat build/cl.log; exit 1; }
./build/layout.exe | tr -d '\r' >../src/hw/layout.rs
echo "wrote src/hw/layout.rs ($(wc -l <../src/hw/layout.rs) lines)"
