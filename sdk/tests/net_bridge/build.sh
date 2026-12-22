#!/bin/sh
# Builds step N9's Windows network test, net_bridge: a Windows console
# program using Winsock (ws2_32.dll) and, through the bridge, veil.dll's
# veil_net_info (NATIVE_ABI_DESIGN.md §8, §10). Packs it with
# `veilpack pack --windows` into storage/tests/net_bridge.exe. Runs on Linux
# and in Git Bash on Windows, with LLVM (clang, lld-link, llvm-lib).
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

# Import libraries for the kernel32 and ws2_32 functions it calls (no
# Windows SDK needed).
"$LLVM_LIB" -nologo -def:kernel32.def -machine:x64 -out:build/kernel32.lib
"$LLVM_LIB" -nologo -def:ws2_32.def -machine:x64 -out:build/ws2_32.lib
"$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall \
    -I"$SDK/include" -c net_bridge.c -o build/net_bridge.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:start -subsystem:console \
    build/net_bridge.obj build/kernel32.lib build/ws2_32.lib "$SDK/lib/veil.lib" -out:build/net_bridge.linked.exe
"$VEILPACK" pack --windows build/net_bridge.linked.exe --manifest veil.toml -o "$OUT/net_bridge.exe"
"$VEILPACK" check "$OUT/net_bridge.exe"
echo "built: net_bridge.exe"
