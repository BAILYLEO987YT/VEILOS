#!/bin/sh
# Builds step N9's memory test (perf.memory, NATIVE_ABI_DESIGN.md §10) into
# storage/tests/mem_test.exe, a native app. Runs on Linux (clang, lld-link)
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

clang $CFLAGS -I"$SDK/include" -c mem_test.c -o build/mem_test.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    build/mem_test.obj "$SDK/lib/veil.lib" /OUT:build/mem_test.linked.exe
"$VEILPACK" pack build/mem_test.linked.exe --manifest mem_test.toml -o "$OUT/mem_test.exe"
"$VEILPACK" check "$OUT/mem_test.exe"
echo "built: mem_test.exe"
