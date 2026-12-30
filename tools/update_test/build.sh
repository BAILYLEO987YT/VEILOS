#!/bin/sh
# build.sh OUT_DIR [NAME] -- the builds run.py needs, from this tree: "old"
# (aaaaaaa), "new" (bbbbbbb, later) and "panics" (ccccccc) and "stalls"
# (ddddddd), made to fail when they are tried. "signed" (bbbbbbb) and
# "signed2" (eeeeeee, later still) take only updates signed with a key made
# here for the test (OUT_DIR/keys), and so do the test builds "test"
# (fffffff) and "test2" (9999999). Or only NAME. About two minutes each.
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
keys="$out/keys"
if [ ! -f "$keys/root.txt" ]; then
  mkdir -p "$keys"
  python3 "$repo/tools/release_key.py" root "$keys/root.pem" --root-key "$keys/root.txt" >/dev/null
fi
export VEILOS_TEST_ROOT_KEY=none # from before signing, whatever key the source has
build panics ccccccc:1800000000:2027-01-15 --features update-test-panic
build stalls ddddddd:1800000000:2027-01-15 --features update-test-stall
build new bbbbbbb:1800000000:2027-01-15
build old aaaaaaa:1700000000:2023-11-14
export VEILOS_TEST_ROOT_KEY=$(cat "$keys/root.txt")
build signed bbbbbbb:1800000000:2027-01-15
build signed2 eeeeeee:1900000000:2030-03-17
export VEILOS_CHANNEL=test
build test fffffff:1850000000:2028-08-16
build test2 9999999:1860000000:2028-12-09
