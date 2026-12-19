#!/bin/sh
# Builds step N1's native test app, hello_native, in C and in Rust, packs
# both with veilpack and copies them to storage/tests/ (hello_native_c.exe,
# hello_native_rs.exe). Runs on Linux (clang, lld-link) and on Windows
# (Git Bash with LLVM on the PATH).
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
    -I"$SDK/include" -c hello_native.c -o build/hello_native.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    build/hello_native.obj "$SDK/lib/veil.lib" /OUT:build/hello_native_c.linked.exe
"$VEILPACK" pack build/hello_native_c.linked.exe --manifest veil-c.toml -o "$OUT/hello_native_c.exe"

# Rust
(cd rust && cargo "+$TOOLCHAIN" build --release)
"$VEILPACK" pack rust/target/x86_64-pc-windows-msvc/release/hello_native_rs.exe \
    --manifest rust/veil.toml -o "$OUT/hello_native_rs.exe"

"$VEILPACK" check "$OUT/hello_native_c.exe"
"$VEILPACK" check "$OUT/hello_native_rs.exe"
