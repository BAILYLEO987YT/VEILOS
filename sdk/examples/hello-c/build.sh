#!/bin/sh
# Builds hello-c.exe with clang and lld-link (Linux or Windows), then packs it.
# Needs veilpack built: cargo build --release --manifest-path tools/veilpack/Cargo.toml
# (run that from outside the repo: the repo's .cargo/config.toml targets the kernel).
set -e
cd "$(dirname "$0")"
SDK=../..
VEILPACK=${VEILPACK:-$SDK/../tools/veilpack/target/release/veilpack}
mkdir -p out
clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector \
    -I"$SDK/include" -c hello.c -o out/hello.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    out/hello.obj "$SDK/lib/veil.lib" /OUT:out/hello-c.linked.exe
"$VEILPACK" pack out/hello-c.linked.exe --manifest veil.toml -o out/hello-c.exe
