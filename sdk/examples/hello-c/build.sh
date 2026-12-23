#!/bin/sh
# Builds hello-c.exe with clang and lld-link (Linux or Windows), then packs it.
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
. "$ROOT/sdk/build_env.sh"
CLANG=$(llvm_tool clang)
LLD_LINK=$(llvm_tool lld-link)
mkdir -p out
"$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector \
    -I"$SDK/include" -c hello.c -o out/hello.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
    out/hello.obj "$SDK/lib/veil.lib" -out:out/hello-c.linked.exe
"$VEILPACK" pack out/hello-c.linked.exe --manifest veil.toml -o out/hello-c.exe
