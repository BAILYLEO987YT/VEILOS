#!/bin/sh
# Builds step N9's grant test programs (NATIVE_ABI_DESIGN.md §10) into
# storage/tests/:
#  - grant_perf.exe: a native app; perf.cores (a crew on reserved CPUs),
#    perf.slice, perf.writeback and scratch folders, sec.drop;
#  - grant_secret.exe: a Windows program using the bridge; sec.secret,
#    sec.seal, sec.drop;
#  - secret_reader.exe: a plain Windows program that tries to read
#    grant_secret's memory.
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
mkdir -p build "$OUT" "$OUT/grants_scratch"
CFLAGS="--target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall"

"$CLANG" $CFLAGS -I"$SDK/include" -c grant_perf.c -o build/grant_perf.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
    build/grant_perf.obj "$SDK/lib/veil.lib" -out:build/grant_perf.linked.exe
"$VEILPACK" pack build/grant_perf.linked.exe --manifest grant_perf.toml -o "$OUT/grant_perf.exe"
"$VEILPACK" check "$OUT/grant_perf.exe"

# The import library for the kernel32 functions they call (no Windows SDK
# needed).
"$LLVM_LIB" -nologo -def:kernel32.def -machine:x64 -out:build/kernel32.lib
"$CLANG" $CFLAGS -I"$SDK/include" -c grant_secret.c -o build/grant_secret.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:start -subsystem:console \
    build/grant_secret.obj build/kernel32.lib "$SDK/lib/veil.lib" -out:build/grant_secret.linked.exe
"$VEILPACK" pack --windows build/grant_secret.linked.exe --manifest grant_secret.toml -o "$OUT/grant_secret.exe"
"$VEILPACK" check "$OUT/grant_secret.exe"

"$CLANG" $CFLAGS -c secret_reader.c -o build/secret_reader.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:start -subsystem:console \
    build/secret_reader.obj build/kernel32.lib -out:"$OUT/secret_reader.exe"
echo "built: grant_perf.exe grant_secret.exe secret_reader.exe"
