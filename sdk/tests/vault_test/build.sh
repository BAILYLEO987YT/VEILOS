#!/bin/sh
# Builds step N9's vault test (sec.vault, NATIVE_ABI_DESIGN.md §10) into
# storage/tests/vault_test/: vault_test.exe (the grant in its Security
# profile), other/vault_test.exe (the same program and manifest in another
# place: an exe claiming the id it isn't bound to) and vault_plain.exe (no
# grant). Runs on Linux and in Git Bash on Windows, with LLVM (clang, lld-link).
#
# Needs veilpack, built once with: sh sdk/build_veilpack.sh
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
. "$ROOT/sdk/build_env.sh"
CLANG=$(llvm_tool clang)
LLD_LINK=$(llvm_tool lld-link)
OUT=$ROOT/storage/tests/vault_test
mkdir -p build "$OUT/other"
CFLAGS="--target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall"

"$CLANG" $CFLAGS -I"$SDK/include" -c vault_test.c -o build/vault_test.obj
"$LLD_LINK" -nologo -Brepro -nodefaultlib -entry:veil_start -subsystem:console \
    build/vault_test.obj "$SDK/lib/veil.lib" -out:build/vault_test.linked.exe
"$VEILPACK" pack build/vault_test.linked.exe --manifest vault_test.toml -o "$OUT/vault_test.exe"
cp "$OUT/vault_test.exe" "$OUT/other/vault_test.exe"
"$VEILPACK" pack build/vault_test.linked.exe --manifest vault_plain.toml -o "$OUT/vault_plain.exe"
for f in vault_test.exe other/vault_test.exe vault_plain.exe; do "$VEILPACK" check "$OUT/$f"; done
echo "built: vault_test.exe, other/vault_test.exe, vault_plain.exe"
