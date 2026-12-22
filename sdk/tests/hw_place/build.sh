#!/bin/sh
# Builds step N8's test app, hw_place (C), packs it with veilpack and copies
# it to storage/tests/hw_place.exe. Runs on Linux and in Git Bash on
# Windows, with LLVM (clang, lld-link).
#
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
. "$ROOT/sdk/build_env.sh"
CLANG=$(llvm_tool clang)
LLD_LINK=$(llvm_tool lld-link)
OUT=$ROOT/storage/tests
mkdir -p build "$OUT"

"$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
    -I"$SDK/include" -c hw_place.c -o build/hw_place.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
    build/hw_place.obj "$SDK/lib/veil.lib" -out:build/hw_place.linked.exe
"$VEILPACK" pack build/hw_place.linked.exe --manifest veil.toml -o "$OUT/hw_place.exe"
"$VEILPACK" check "$OUT/hw_place.exe"
