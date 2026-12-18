#!/bin/sh
# Builds step N9's sec.input test app, input_test (Rust), packs it twice
# with veilpack into storage/tests/input_test/: input_test.exe (sec.input in
# its Security profile) and input_plain.exe (no grant), with the input.vsh
# both manifests name. Runs on Linux (lld-link) and on Windows (Git Bash
# with LLVM on the PATH).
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
llvm-lib /nologo /def:win/kernel32.def /machine:x64 /out:build/kernel32.lib
llvm-lib /nologo /def:win/user32.def /machine:x64 /out:build/user32.lib
# winpoke calls ntdll's VeilUser* directly, as a hostile program would.
llvm-lib /nologo /def:win/ntdll.def /machine:x64 /out:build/ntdll.lib
for t in keyspy pwedit winpoke; do
    clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall \
        -c win/$t.c -o build/$t.obj
    lld-link /nologo /NODEFAULTLIB /ENTRY:start /SUBSYSTEM:CONSOLE \
        build/$t.obj build/kernel32.lib build/user32.lib build/ntdll.lib /OUT:"$OUT/$t.exe"
done
