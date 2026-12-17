#!/bin/sh
# Builds step N9's ring test (perf.rings, NATIVE_ABI_DESIGN.md §10) into
# storage/tests/ring_test.exe, a native app. Runs on Linux (clang, lld-link)
# and on Windows (Git Bash with LLVM on the PATH).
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

clang $CFLAGS -I"$SDK/include" -c ring_test.c -o build/ring_test.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    build/ring_test.obj "$SDK/lib/veil.lib" /OUT:build/ring_test.linked.exe
"$VEILPACK" pack build/ring_test.linked.exe --manifest ring_test.toml -o "$OUT/ring_test.exe"
"$VEILPACK" check "$OUT/ring_test.exe"
echo "built: ring_test.exe"
