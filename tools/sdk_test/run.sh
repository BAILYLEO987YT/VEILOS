#!/bin/sh
# Checks the C library and drawing calls native apps get (sdk/lib) against
# this computer's own C library: tools/sdk_test/run.sh. Linux, clang.
# They are compiled for this computer, every name with v_ in front, and
# test.c stands in for the kernel's calls.
set -e
cd "$(dirname "$0")"
sdk=../../sdk
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
for f in veil_libc veil_app veil_text veil_sound; do
    # The section's name is a Windows one: a Linux object has .rodata.
    sed 's/\.section \.rdata,\\"dr\\"/.section .rodata/' "$sdk/lib/$f.c" > "$out/$f.c"
    clang -O2 -g -ffreestanding -fno-builtin -nostdlibinc -Wall -Wextra -Werror -Wno-unused-parameter \
        -I$sdk/include -I$sdk/include/libc -I$sdk/lib -c "$out/$f.c" -o "$out/$f.o"
    objcopy --prefix-symbols=v_ "$out/$f.o"
done
clang -O1 -g -Wall -Wno-format -no-pie test.c "$out"/veil_libc.o "$out"/veil_app.o "$out"/veil_text.o "$out"/veil_sound.o -lm -o "$out/test"
"$out/test"
