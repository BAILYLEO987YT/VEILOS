#!/bin/sh
# Builds step N7's test program, win_bridge: a Windows console program (it
# imports kernel32.dll) that also uses veil.dll through the bridge
# (NATIVE_ABI_DESIGN.md §8). Packs it with `veilpack pack --windows` into
# storage/tests/win_bridge.exe, and copies it unpacked, with no manifest, to
# storage/tests/win_bridge_bare.exe. Runs on Linux (clang, lld-link,
# llvm-lib) and on Windows (Git Bash with LLVM on the PATH).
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

# The import library for the kernel32 functions it calls (no Windows SDK
# needed).
llvm-lib /nologo /def:kernel32.def /machine:x64 /out:build/kernel32.lib
clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
    -I"$SDK/include" -c win_bridge.c -o build/win_bridge.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:start /SUBSYSTEM:CONSOLE \
    build/win_bridge.obj build/kernel32.lib "$SDK/lib/veil.lib" /OUT:build/win_bridge.linked.exe
"$VEILPACK" pack --windows build/win_bridge.linked.exe --manifest veil.toml -o "$OUT/win_bridge.exe"
cp build/win_bridge.linked.exe "$OUT/win_bridge_bare.exe"
"$VEILPACK" check "$OUT/win_bridge.exe"
