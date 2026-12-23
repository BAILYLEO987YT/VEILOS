#!/bin/sh
# Builds step N7's test program, win_bridge: a Windows console program (it
# imports kernel32.dll) that also uses veil.dll through the bridge
# (NATIVE_ABI_DESIGN.md §8). Packs it with `veilpack pack --windows` into
# storage/tests/win_bridge.exe, and copies it unpacked, with no manifest, to
# storage/tests/win_bridge_bare.exe. Runs on Linux and in Git Bash on
# Windows, with LLVM (clang, lld-link, llvm-lib).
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

# The import library for the kernel32 functions it calls (no Windows SDK
# needed).
"$LLVM_LIB" -nologo -def:kernel32.def -machine:x64 -out:build/kernel32.lib
"$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
    -I"$SDK/include" -c win_bridge.c -o build/win_bridge.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:start -subsystem:console \
    build/win_bridge.obj build/kernel32.lib "$SDK/lib/veil.lib" -out:build/win_bridge.linked.exe
"$VEILPACK" pack --windows build/win_bridge.linked.exe --manifest veil.toml -o "$OUT/win_bridge.exe"
cp build/win_bridge.linked.exe "$OUT/win_bridge_bare.exe"
"$VEILPACK" check "$OUT/win_bridge.exe"
