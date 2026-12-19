#!/bin/sh
# Builds step N10's package test (NATIVE_ABI_DESIGN.md §11) into
# storage/tests/pkg_test/:
#   pkg_v1.vpk     version 1 (pkg_test.exe, notes.txt, data/old.txt), key A
#   pkg_v2.vpk     version 2 (pkg_test.exe, notes.txt, data/new.txt), key A
#   pkg_v3.vpk     version 3, its program renamed pkg_main.exe, key A
#   pkg_other.vpk  version 2 signed by key B: not an update of the app
#   pkg_bad.vpk    version 1 with one byte of notes.txt changed after signing
#   holder/        version 1 run from outside the app's folder, with a
#                  hold.txt naming the installed app's notes.txt (tester's):
#                  it keeps that file open for 60 s (see pkg_test.c)
# The two keys are made fresh in build/ each time (never committed: they
# are test keys, and a key is a secret). Runs on Linux (clang, lld-link)
# and on Windows (Git Bash with LLVM on the PATH).
#
# Needs veilpack built first, from outside the repo (the repo's
# .cargo/config.toml targets the kernel):
#   cargo build --release --manifest-path tools/veilpack/Cargo.toml
set -e
cd "$(dirname "$0")"
ROOT=../../..
SDK=$ROOT/sdk
VEILPACK=${VEILPACK:-$ROOT/tools/veilpack/target/release/veilpack}
OUT=$ROOT/storage/tests/pkg_test
CFLAGS="--target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin -Wall"
rm -rf build
mkdir -p build/v1 build/v2 build/v3 "$OUT"

for v in 1 2 3; do
    exe=pkg_test.exe
    [ $v = 3 ] && exe=pkg_main.exe
    clang $CFLAGS -DPKG_VERSION="\"$v.0\"" -DPKG_EXE="\"$exe\"" -I"$SDK/include" -c pkg_test.c -o build/v$v/pkg_test.obj
    lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
        build/v$v/pkg_test.obj "$SDK/lib/veil.lib" /OUT:build/v$v/linked.exe
done
"$VEILPACK" pack build/v1/linked.exe --manifest pkg_test_v1.toml -o build/v1/pkg_test.exe
"$VEILPACK" pack build/v2/linked.exe --manifest pkg_test_v2.toml -o build/v2/pkg_test.exe
"$VEILPACK" pack build/v3/linked.exe --manifest pkg_test_v3.toml -o build/v3/pkg_main.exe

"$VEILPACK" keygen -o build/a.key
"$VEILPACK" keygen -o build/b.key
"$VEILPACK" package --key build/a.key build/v1/pkg_test.exe --dir v1 -o "$OUT/pkg_v1.vpk"
"$VEILPACK" package --key build/a.key build/v2/pkg_test.exe --dir v2 -o "$OUT/pkg_v2.vpk"
"$VEILPACK" package --key build/a.key build/v3/pkg_main.exe --dir v2 -o "$OUT/pkg_v3.vpk"
"$VEILPACK" package --key build/b.key build/v2/pkg_test.exe --dir v2 -o "$OUT/pkg_other.vpk"

# notes.txt is the package's last file (veilpack lists --dir in name
# order: data/old.txt, notes.txt), so its last byte is the package's.
cp "$OUT/pkg_v1.vpk" "$OUT/pkg_bad.vpk"
size=$(wc -c < "$OUT/pkg_bad.vpk")
printf 'X' | dd of="$OUT/pkg_bad.vpk" bs=1 seek=$((size - 2)) conv=notrunc 2>/dev/null
mkdir -p "$OUT/holder"
cp build/v1/pkg_test.exe "$OUT/holder/pkg_test.exe"
printf '/home/tester/apps/org.veilos.tests.pkg_test/notes.txt\n' > "$OUT/holder/hold.txt"
for f in pkg_v1 pkg_v2 pkg_v3 pkg_other; do "$VEILPACK" inspect "$OUT/$f.vpk" > /dev/null; done
if "$VEILPACK" inspect "$OUT/pkg_bad.vpk" > /dev/null 2>&1; then
    echo "pkg_bad.vpk passed its check: the change didn't land" >&2
    exit 1
fi
echo "built: pkg_v1.vpk pkg_v2.vpk pkg_v3.vpk pkg_other.vpk pkg_bad.vpk holder/"
