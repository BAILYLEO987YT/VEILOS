#!/bin/sh
# Builds step N8's test app, hw_place (C), packs it with veilpack and copies
# it to storage/tests/hw_place.exe. Runs on Linux (clang, lld-link) and on
# Windows (Git Bash with LLVM on the PATH).
#
# Needs veilpack built first, from outside the repo (the repo's
# .cargo/config.toml targets the kernel):
#   cargo build --release --manifest-path tools/veilpack/Cargo.toml
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
VEILPACK=${VEILPACK:-$ROOT/tools/veilpack/target/release/veilpack}
OUT=$ROOT/storage/tests
mkdir -p build "$OUT"

clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
    -I"$SDK/include" -c hw_place.c -o build/hw_place.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    build/hw_place.obj "$SDK/lib/veil.lib" /OUT:build/hw_place.linked.exe
"$VEILPACK" pack build/hw_place.linked.exe --manifest veil.toml -o "$OUT/hw_place.exe"
"$VEILPACK" check "$OUT/hw_place.exe"
