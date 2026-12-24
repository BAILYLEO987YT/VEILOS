#!/bin/sh
# Builds mesh_bench (Rust), which times shared work, packs it with veilpack
# and copies it to storage/tests/mesh_bench.exe. Runs on Linux and
# in Git Bash on Windows, with Rust alone (rust-lld).
#
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
# and the pinned nightly (AGENTS.md) with rust-src.
set -e
cd "$(dirname "$0")"
ROOT=../../..
. "$ROOT/sdk/build_env.sh"
TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
OUT=$ROOT/storage/tests
mkdir -p "$OUT"

(cd rust && cargo "+$TOOLCHAIN" build --release)
"$VEILPACK" pack rust/target/x86_64-pc-windows-msvc/release/mesh_bench.exe \
    --manifest rust/veil.toml -o "$OUT/mesh_bench.exe"
"$VEILPACK" check "$OUT/mesh_bench.exe"
