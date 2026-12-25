#!/bin/sh
# Builds step N2's native test apps, crew_bench in C and in Rust and
# tlb_probe in C, packs them with veilpack and copies them to storage/tests/
# (crew_bench_c.exe, crew_bench_rs.exe, tlb_probe.exe). Runs on Linux and in
# Git Bash on Windows, with LLVM (clang, lld-link) for the C build and Rust
# (rust-lld) for the Rust one.
#
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
# and the pinned nightly (AGENTS.md) with rust-src for the Rust build.
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
. "$ROOT/sdk/build_env.sh"
CLANG=$(llvm_tool clang)
LLD_LINK=$(llvm_tool lld-link)
TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
OUT=$ROOT/storage/tests
mkdir -p build "$OUT"

# C
"$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
    -I"$SDK/include" -c crew_bench.c -o build/crew_bench.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
    build/crew_bench.obj "$SDK/lib/veil.lib" -out:build/crew_bench_c.linked.exe
"$VEILPACK" pack build/crew_bench_c.linked.exe --manifest veil-c.toml -o "$OUT/crew_bench_c.exe"
"$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
    -I"$SDK/include" -c tlb_probe.c -o build/tlb_probe.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
    build/tlb_probe.obj "$SDK/lib/veil.lib" -out:build/tlb_probe.linked.exe
"$VEILPACK" pack build/tlb_probe.linked.exe --manifest tlb_probe.toml -o "$OUT/tlb_probe.exe"

# Rust
(cd rust && cargo "+$TOOLCHAIN" build --release)
"$VEILPACK" pack rust/target/x86_64-pc-windows-msvc/release/crew_bench_rs.exe \
    --manifest rust/veil.toml -o "$OUT/crew_bench_rs.exe"

"$VEILPACK" check "$OUT/crew_bench_c.exe"
"$VEILPACK" check "$OUT/crew_bench_rs.exe"
"$VEILPACK" check "$OUT/tlb_probe.exe"
