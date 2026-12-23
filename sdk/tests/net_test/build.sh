#!/bin/sh
# Builds step N9's network test (perf.flows and sec.endpoints,
# NATIVE_ABI_DESIGN.md §10) into storage/tests/net_test.exe, a native app.
# Runs on Linux and in Git Bash on Windows, with LLVM (clang, lld-link).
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
CFLAGS="--target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall"

"$CLANG" $CFLAGS -I"$SDK/include" -c net_test.c -o build/net_test.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
    build/net_test.obj "$SDK/lib/veil.lib" -out:build/net_test.linked.exe
"$VEILPACK" pack build/net_test.linked.exe --manifest net_test.toml -o "$OUT/net_test.exe"
"$VEILPACK" check "$OUT/net_test.exe"
echo "built: net_test.exe"
