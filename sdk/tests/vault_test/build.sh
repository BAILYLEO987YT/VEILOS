#!/bin/sh
# Builds step N9's vault test (sec.vault, NATIVE_ABI_DESIGN.md §10) into
# storage/tests/vault_test/: vault_test.exe (the grant in its Security
# profile), other/vault_test.exe (the same program and manifest in another
# place: an exe claiming the id it isn't bound to) and vault_plain.exe (no
# grant). Runs on Linux (clang, lld-link) and on Windows (Git Bash with LLVM
# on the PATH).
#
# Needs veilpack built first, from outside the repo (the repo's
# .cargo/config.toml targets the kernel):
#   cargo build --release --manifest-path tools/veilpack/Cargo.toml
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
VEILPACK=${VEILPACK:-$ROOT/tools/veilpack/target/release/veilpack}
OUT=$ROOT/storage/tests/vault_test
mkdir -p build "$OUT/other"
CFLAGS="--target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall"

clang $CFLAGS -I"$SDK/include" -c vault_test.c -o build/vault_test.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    build/vault_test.obj "$SDK/lib/veil.lib" /OUT:build/vault_test.linked.exe
"$VEILPACK" pack build/vault_test.linked.exe --manifest vault_test.toml -o "$OUT/vault_test.exe"
cp "$OUT/vault_test.exe" "$OUT/other/vault_test.exe"
"$VEILPACK" pack build/vault_test.linked.exe --manifest vault_plain.toml -o "$OUT/vault_plain.exe"
for f in vault_test.exe other/vault_test.exe vault_plain.exe; do "$VEILPACK" check "$OUT/$f"; done
echo "built: vault_test.exe, other/vault_test.exe, vault_plain.exe"
