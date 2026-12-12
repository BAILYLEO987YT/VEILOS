#!/bin/sh
# Builds step N2's native test apps, crew_bench in C and in Rust and
# tlb_probe in C, packs them with veilpack and copies them to storage/tests/
# (crew_bench_c.exe, crew_bench_rs.exe, tlb_probe.exe). Runs on Linux (clang, lld-link) and on Windows (Git
# Bash with LLVM on the PATH).
#
# Needs veilpack built first, from outside the repo (the repo's
# .cargo/config.toml targets the kernel):
#   cargo build --release --manifest-path tools/veilpack/Cargo.toml
# and the pinned nightly (AGENTS.md) with rust-src for the Rust build.
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
VEILPACK=${VEILPACK:-$ROOT/tools/veilpack/target/release/veilpack}
TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
OUT=$ROOT/storage/tests
mkdir -p build "$OUT"

# C
clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
    -I"$SDK/include" -c crew_bench.c -o build/crew_bench.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    build/crew_bench.obj "$SDK/lib/veil.lib" /OUT:build/crew_bench_c.linked.exe
"$VEILPACK" pack build/crew_bench_c.linked.exe --manifest veil-c.toml -o "$OUT/crew_bench_c.exe"
clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -Wall \
    -I"$SDK/include" -c tlb_probe.c -o build/tlb_probe.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    build/tlb_probe.obj "$SDK/lib/veil.lib" /OUT:build/tlb_probe.linked.exe
"$VEILPACK" pack build/tlb_probe.linked.exe --manifest tlb_probe.toml -o "$OUT/tlb_probe.exe"

# Rust
(cd rust && cargo "+$TOOLCHAIN" build --release)
"$VEILPACK" pack rust/target/x86_64-pc-windows-msvc/release/crew_bench_rs.exe \
    --manifest rust/veil.toml -o "$OUT/crew_bench_rs.exe"

"$VEILPACK" check "$OUT/crew_bench_c.exe"
"$VEILPACK" check "$OUT/crew_bench_rs.exe"
"$VEILPACK" check "$OUT/tlb_probe.exe"
