#!/usr/bin/env bash
# tools/fscrash/run.sh [quick|full] -- cut the power on the kernel's FAT driver
# at every write it makes, in both modes, and have fsck.fat judge what is left
# (src/main.rs says how). quick: about a minute; full: more seeds, every cut.
# Needs dosfstools, mtools, python3 and the kernel's nightly.
set -u
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
level=${1:-quick}
export RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly-2026-05-11}
work=$(mktemp -d "$([ -w /dev/shm ] && echo /dev/shm || echo "${TMPDIR:-/tmp}")/fscrash.XXXXXX")
trap 'rm -rf "$work"' EXIT
# From outside the repository: its .cargo/config.toml is for the kernel.
(cd "$work" && cargo build --quiet --release --manifest-path "$here/Cargo.toml") || exit 2
export BIN="${CARGO_TARGET_DIR:-$here/target}/release/fscrash"

# The volumes: FAT32 as tools/mkdisk.py makes it, FAT16, FAT32 with 4 KiB
# clusters, a small one for the tight runs, one with about 1 MiB free besides its journal, and one with no
# room for a journal (there only what fsck.fat says counts: --unjournaled).
cd "$work" || exit 2
mkdir -p src/sub ball
cp "$repo/storage/VEILOS.VOL" src/
head -c 70000 /dev/urandom > "src/KEEP this file with a long name.bin"
echo hi > src/sub/inner.txt
cp -r src/. ball/
cp -r ball tiny
head -c 10950000 /dev/zero > ball/KEEP2.BIN
head -c 11500000 /dev/zero > tiny/KEEP2.BIN
export MTOOLS_SKIP_CHECK=1
{
    python3 "$repo/tools/mkdisk.py" f32.img --size 40M --from src
    truncate -s 20M f16.img && mkfs.fat -F16 -s 4 f16.img && mcopy -i f16.img -s src/* ::/
    truncate -s 8M small.img && mkfs.fat -F16 -s 2 small.img && mcopy -i small.img -s src/* ::/
    truncate -s 270M f4k.img && mkfs.fat -F32 -s 8 f4k.img && mcopy -i f4k.img -s src/* ::/
    truncate -s 12M full.img && mkfs.fat -F16 -s 2 full.img && mcopy -i full.img -s ball/* ::/
    truncate -s 12M tiny.img && mkfs.fat -F16 -s 2 tiny.img && mcopy -i tiny.img -s tiny/* ::/
} > make.log 2>&1 || { cat make.log; exit 2; }

jobs() {
    local seeds=$1 every=$2 s m
    # Cuts between the parts of one large operation (the journal's orphans):
    # this seed has many, most have none.
    echo "sim f32.img --seed 2 --ops 60 --big --perf --every $every"
    for s in $seeds; do
        for m in "" --perf; do
            echo "sim f32.img --seed ${s}1 --ops 250 --every $every $m"
            echo "sim f16.img --seed ${s}2 --ops 250 --every $every $m"
            echo "sim f32.img --seed ${s}3 --ops 60 --big --every $every $m"
            echo "sim full.img --seed ${s}4 --ops 200 --full --every $every $m"
            echo "sim small.img --seed ${s}7 --ops 300 --tight --samples 6 --every $every $m"
            echo "sim tiny.img --seed ${s}6 --ops 100 --full --unjournaled --every $every $m"
            echo "sim f4k.img --seed ${s}5 --ops 150 --every $every $m"
        done
        echo "log . --seed ${s} --samples 60"
        echo "log . --seed ${s}0 --samples 60"
        for i in f32 f16 small; do echo "fuzz $i.img --seed $s --rounds 3000"; done
        echo "damage f32.img --seed $s --rounds 1000"
        echo "damage f16.img --seed $s --rounds 1000"
    done
}
one() {
    # A crafted disk must not make the driver take all memory: a limit there.
    ([ "$1" != fuzz ] || ulimit -v 1000000; exec "$BIN" "$@") > "out.$$" 2>&1
    local r=$?
    [ $r = 0 ] || echo "FAILED ($r): fscrash $*"
    tail -c 4000 "out.$$"
    rm -f "out.$$"
    return $r
}
export -f one
if [ "$level" = full ]; then jobs "1 2 3 4 5 6" 1; else jobs "1" 2; fi |
    xargs -P "$(nproc)" -d '\n' -I{} bash -c 'one {}'
r=$?
[ $r = 0 ] && echo "All passed." || echo "Something failed."
exit $((r != 0))
