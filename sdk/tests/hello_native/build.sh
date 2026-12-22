#!/bin/sh
# Builds step N1's native test app, hello_native, in C and in Rust, packs
# both with veilpack and copies them to storage/tests/ (hello_native_c.exe,
# hello_native_rs.exe). Runs on Linux and in Git Bash on Windows, with LLVM
# (clang, lld-link) for the C build and Rust (rust-lld) for the Rust one.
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
    -I"$SDK/include" -c hello_native.c -o build/hello_native.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
    build/hello_native.obj "$SDK/lib/veil.lib" -out:build/hello_native_c.linked.exe
"$VEILPACK" pack build/hello_native_c.linked.exe --manifest veil-c.toml -o "$OUT/hello_native_c.exe"

# Rust
(cd rust && cargo "+$TOOLCHAIN" build --release)
"$VEILPACK" pack rust/target/x86_64-pc-windows-msvc/release/hello_native_rs.exe \
    --manifest rust/veil.toml -o "$OUT/hello_native_rs.exe"

"$VEILPACK" check "$OUT/hello_native_c.exe"
"$VEILPACK" check "$OUT/hello_native_rs.exe"
