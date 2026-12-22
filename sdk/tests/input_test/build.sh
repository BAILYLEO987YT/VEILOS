#!/bin/sh
# Builds step N9's sec.input test app, input_test (Rust), packs it twice
# with veilpack into storage/tests/input_test/: input_test.exe (sec.input in
# its Security profile) and input_plain.exe (no grant), with the input.vsh
# both manifests name, and the Windows programs below. Runs on Linux and in
# Git Bash on Windows, with Rust (the app links with rust-lld) and LLVM
# (clang, lld-link, llvm-lib, for the Windows programs).
#
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
# and the pinned nightly (AGENTS.md) with rust-src.
set -e
cd "$(dirname "$0")"
ROOT=../../..
. "$ROOT/sdk/build_env.sh"
CLANG=$(llvm_tool clang)
LLD_LINK=$(llvm_tool lld-link)
LLVM_LIB=$(llvm_tool llvm-lib)
TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
OUT=$ROOT/storage/tests/input_test
mkdir -p "$OUT"

(cd rust && cargo "+$TOOLCHAIN" build --release)
EXE=rust/target/x86_64-pc-windows-msvc/release/input_test.exe
"$VEILPACK" pack "$EXE" --manifest rust/veil.toml -o "$OUT/input_test.exe"
"$VEILPACK" pack "$EXE" --manifest plain.toml -o "$OUT/input_plain.exe"
cp input.vsh "$OUT/"
"$VEILPACK" check "$OUT/input_test.exe"
"$VEILPACK" check "$OUT/input_plain.exe"

# The Windows programs that try what a key logger would (keyspy), use a
# Windows password edit (pwedit) and go for another program's window
# (winpoke): freestanding C, no Windows SDK (win/win.h has what they use),
# import libraries from win/*.def.
mkdir -p build
"$LLVM_LIB" -nologo -def:win/kernel32.def -machine:x64 -out:build/kernel32.lib
"$LLVM_LIB" -nologo -def:win/user32.def -machine:x64 -out:build/user32.lib
# winpoke calls ntdll's VeilUser* directly, as a hostile program would.
"$LLVM_LIB" -nologo -def:win/ntdll.def -machine:x64 -out:build/ntdll.lib
for t in keyspy pwedit winpoke; do
    "$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall \
        -c win/$t.c -o build/$t.obj
    "$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:start -subsystem:console \
        build/$t.obj build/kernel32.lib build/user32.lib build/ntdll.lib -out:"$OUT/$t.exe"
done
