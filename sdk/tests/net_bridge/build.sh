#!/bin/sh
# Builds step N9's Windows network test, net_bridge: a Windows console
# program using Winsock (ws2_32.dll) and, through the bridge, veil.dll's
# veil_net_info (NATIVE_ABI_DESIGN.md §8, §10). Packs it with
# `veilpack pack --windows` into storage/tests/net_bridge.exe. Runs on Linux
# (clang, lld-link, llvm-lib) and on Windows (Git Bash with LLVM on the
# PATH).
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

# Import libraries for the kernel32 and ws2_32 functions it calls (no
# Windows SDK needed).
llvm-lib /nologo /def:kernel32.def /machine:x64 /out:build/kernel32.lib
llvm-lib /nologo /def:ws2_32.def /machine:x64 /out:build/ws2_32.lib
clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall \
    -I"$SDK/include" -c net_bridge.c -o build/net_bridge.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:start /SUBSYSTEM:CONSOLE \
    build/net_bridge.obj build/kernel32.lib build/ws2_32.lib "$SDK/lib/veil.lib" /OUT:build/net_bridge.linked.exe
"$VEILPACK" pack --windows build/net_bridge.linked.exe --manifest veil.toml -o "$OUT/net_bridge.exe"
"$VEILPACK" check "$OUT/net_bridge.exe"
echo "built: net_bridge.exe"
