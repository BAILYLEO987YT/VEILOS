#!/bin/sh
# Builds app_calls and app_plain (C) into storage/tests/app_calls/, as
# `veilpack build` does it. Runs on Linux and in Git Bash on Windows, with
# LLVM. Needs veilpack, built once with: sh sdk/build_veilpack.sh
set -e
cd "$(dirname "$0")"
ROOT=../../..
. "$ROOT/sdk/build_env.sh"
CLANG=$(llvm_tool clang)
LLD_LINK=$(llvm_tool lld-link)
OUT=$ROOT/storage/tests/app_calls
SDK=$ROOT/sdk
mkdir -p "$OUT" build

for f in app_calls plain; do
    objects=
    for c in "$f.c" "$SDK/lib/veil_libc.c" "$SDK/lib/veil_app.c" "$SDK/lib/veil_text.c" "$SDK/lib/veil_sound.c"; do
        o=build/$f-$(basename "$c" .c).obj
        "$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -nostdlibinc -Wall \
            -ffunction-sections -fdata-sections -I"$SDK/include" -I"$SDK/include/libc" -I"$SDK/lib" -c "$c" -o "$o"
        objects="$objects $o"
    done
    "$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console $objects "$SDK/lib/veil.lib" -out:"build/$f.exe"
done
"$VEILPACK" pack build/app_calls.exe --manifest veil.toml -o "$OUT/app_calls.exe"
"$VEILPACK" pack build/plain.exe --manifest plain.toml -o "$OUT/app_plain.exe"
cp ui.vsh "$OUT/"
"$VEILPACK" check "$OUT/app_calls.exe"
"$VEILPACK" check "$OUT/app_plain.exe"
