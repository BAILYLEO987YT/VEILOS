#!/bin/sh
# Builds step N6's native test app, mesh_test (Rust), packs it with veilpack
# and copies it to storage/tests/mesh_test.exe. Runs on Linux (lld-link) and
# on Windows (Git Bash with LLVM on the PATH).
#
# Needs veilpack built first, from outside the repo (the repo's
# .cargo/config.toml targets the kernel):
#   cargo build --release --manifest-path tools/veilpack/Cargo.toml
# and the pinned nightly (AGENTS.md) with rust-src.
set -e
cd "$(dirname "$0")"
ROOT=../../..
VEILPACK=${VEILPACK:-$ROOT/tools/veilpack/target/release/veilpack}
TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
OUT=$ROOT/storage/tests
mkdir -p "$OUT"

(cd rust && cargo "+$TOOLCHAIN" build --release)
"$VEILPACK" pack rust/target/x86_64-pc-windows-msvc/release/mesh_test.exe \
    --manifest rust/veil.toml -o "$OUT/mesh_test.exe"
"$VEILPACK" check "$OUT/mesh_test.exe"
