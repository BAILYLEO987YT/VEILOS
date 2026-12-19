#!/bin/sh
# Builds step N3's sample app, ui_demo (Rust), packs it with veilpack and
# puts it in its own folder, storage/tests/ui_demo/, with the ui.vsh its
# manifest names and an example user override. Runs on Linux
# and in Git Bash on Windows, with Rust alone (rust-lld).
#
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
# and the pinned nightly (AGENTS.md) with rust-src.
set -e
cd "$(dirname "$0")"
ROOT=../../..
. "$ROOT/sdk/build_env.sh"
TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
OUT=$ROOT/storage/tests/ui_demo
mkdir -p "$OUT"

(cd rust && cargo "+$TOOLCHAIN" build --release)
"$VEILPACK" pack rust/target/x86_64-pc-windows-msvc/release/ui_demo.exe \
    --manifest rust/veil.toml -o "$OUT/ui_demo.exe"
cp ui.vsh example_override.vsh "$OUT/"
"$VEILPACK" check "$OUT/ui_demo.exe"
