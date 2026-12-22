#!/bin/sh
# Builds step N9's test programs (NATIVE_ABI_DESIGN.md §10) into
# storage/tests/:
#  - mode_answer.exe and mode_late.exe: native apps, the switch protocol
#    (one answers a switch in time, the other never does);
#  - mode_win.exe: a plain Windows program, what its own mode gives it
#    (W^X, the firewall, write-through).
# Runs on Linux and in Git Bash on Windows, with LLVM (clang, lld-link,
# llvm-lib).
#
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
. "$ROOT/sdk/build_env.sh"
CLANG=$(llvm_tool clang)
LLD_LINK=$(llvm_tool lld-link)
LLVM_LIB=$(llvm_tool llvm-lib)
OUT=$ROOT/storage/tests
mkdir -p build "$OUT"
CFLAGS="--target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall"

for v in answer late; do
    def=""
    [ $v = late ] && def="-DLATE"
    "$CLANG" $CFLAGS $def -I"$SDK/include" -c mode_switch.c -o build/mode_$v.obj
    "$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
        build/mode_$v.obj "$SDK/lib/veil.lib" -out:build/mode_$v.linked.exe
    "$VEILPACK" pack build/mode_$v.linked.exe --manifest veil_$v.toml -o "$OUT/mode_$v.exe"
    "$VEILPACK" check "$OUT/mode_$v.exe"
done

# The import libraries for what mode_win calls (no Windows SDK needed).
"$LLVM_LIB" -nologo -def:kernel32.def -machine:x64 -out:build/kernel32.lib
"$LLVM_LIB" -nologo -def:ws2_32.def -machine:x64 -out:build/ws2_32.lib
"$CLANG" $CFLAGS -c mode_win.c -o build/mode_win.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:start -subsystem:console \
    build/mode_win.obj build/kernel32.lib build/ws2_32.lib -out:"$OUT/mode_win.exe"
echo "built: mode_answer.exe mode_late.exe mode_win.exe"
