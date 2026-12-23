#!/bin/sh
# Build pwr1.exe (GetSystemPowerStatus) into storage/tests, and run it on
# Windows. Needs MSVC and the Windows SDK. Run from anywhere.
set -e
export MSYS_NO_PATHCONV=1
cd "$(dirname "$0")"
KITS="C:/Program Files (x86)/Windows Kits/10"
VER=10.0.26100.0
VC="C:/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/14.51.36231"
mkdir -p build
export INCLUDE="$VC/include;$KITS/Include/$VER/ucrt;$KITS/Include/$VER/um;$KITS/Include/$VER/shared"
export LIB="$VC/lib/x64;$KITS/Lib/$VER/ucrt/x64;$KITS/Lib/$VER/um/x64"
"$VC/bin/Hostx64/x64/cl.exe" /nologo /O2 /W3 /MD pwr1.c /Fobuild/pwr1.obj /Febuild/pwr1.exe /link /SUBSYSTEM:CONSOLE
cp build/pwr1.exe ../../../storage/tests/
./build/pwr1.exe
