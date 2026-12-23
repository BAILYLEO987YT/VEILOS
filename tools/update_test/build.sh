#!/bin/sh
# build.sh OUT_DIR [NAME] -- the builds run.py needs, from this tree: "old"
# (aaaaaaa), "new" (bbbbbbb, later) and "panics" (ccccccc) and "stalls"
# (ddddddd), made to fail when they are tried. Or only NAME. About two minutes each.
set -e
repo=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$1"
out=$(cd "$1" && pwd)
t="$repo/target/x86_64-unknown-none/debug"
only=$2
build() {
  [ -z "$only" ] || [ "$only" = "$1" ] || return 0
  mkdir -p "$out/$1"
  VEILOS_BUILD_ID=$2 sh "$repo/tools/build.sh" --uefi $3 $4
  cp "$t/VEIL-OS.boot" "$t/loader.efi" "$t/veilos-uefi.img" "$out/$1/"
}
build panics ccccccc:1800000000:2027-01-15 --features update-test-panic
build stalls ddddddd:1800000000:2027-01-15 --features update-test-stall
build new bbbbbbb:1800000000:2027-01-15
build old aaaaaaa:1700000000:2023-11-14
