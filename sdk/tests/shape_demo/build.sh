#!/bin/sh
# Builds step N4's sample app, shape_demo (Rust), packs it with veilpack and
# puts it in its own folder, storage/tests/shape_demo/, with the ui.vsh its
# manifest names and the mask the script loads (mask.png, from
# make_mask.py). Runs on Linux and in Git Bash on Windows, with Rust alone
# (rust-lld).
#
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
# and the pinned nightly (AGENTS.md) with rust-src.
set -e
cd "$(dirname "$0")"
ROOT=../../..
. "$ROOT/sdk/build_env.sh"
TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
OUT=$ROOT/storage/tests/shape_demo
mkdir -p "$OUT"

(cd rust && cargo "+$TOOLCHAIN" build --release)
"$VEILPACK" pack rust/target/x86_64-pc-windows-msvc/release/shape_demo.exe \
    --manifest rust/veil.toml -o "$OUT/shape_demo.exe"
cp ui.vsh mask.png system_frame_override.vsh "$OUT/"
"$VEILPACK" check "$OUT/shape_demo.exe"
