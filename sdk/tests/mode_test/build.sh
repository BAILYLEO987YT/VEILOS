#!/bin/sh
# Builds step N9's test programs (NATIVE_ABI_DESIGN.md §10) into
# storage/tests/:
#  - mode_answer.exe and mode_late.exe: native apps, the switch protocol
#    (one answers a switch in time, the other never does);
#  - mode_win.exe: a plain Windows program, what its own mode gives it
#    (W^X, the firewall, write-through).
# Runs on Linux (clang, lld-link, llvm-lib) and on Windows (Git Bash with
# LLVM on the PATH).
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
CFLAGS="--target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall"

for v in answer late; do
    def=""
    [ $v = late ] && def="-DLATE"
    clang $CFLAGS $def -I"$SDK/include" -c mode_switch.c -o build/mode_$v.obj
    lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
        build/mode_$v.obj "$SDK/lib/veil.lib" /OUT:build/mode_$v.linked.exe
    "$VEILPACK" pack build/mode_$v.linked.exe --manifest veil_$v.toml -o "$OUT/mode_$v.exe"
    "$VEILPACK" check "$OUT/mode_$v.exe"
done

# The import libraries for what mode_win calls (no Windows SDK needed).
llvm-lib /nologo /def:kernel32.def /machine:x64 /out:build/kernel32.lib
llvm-lib /nologo /def:ws2_32.def /machine:x64 /out:build/ws2_32.lib
clang $CFLAGS -c mode_win.c -o build/mode_win.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:start /SUBSYSTEM:CONSOLE \
    build/mode_win.obj build/kernel32.lib build/ws2_32.lib /OUT:"$OUT/mode_win.exe"
echo "built: mode_answer.exe mode_late.exe mode_win.exe"
