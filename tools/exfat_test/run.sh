#!/bin/sh
# tools/exfat_test/run.sh [SEED] -- test the exFAT driver (src/fs/exfat.rs) on
# this machine, without VEILOS: random changes against a model, disks cut off
# at every write, damaged volumes. Each volume must then pass fsck.exfat and
# tools/exfat_test/check.py. Needs exfatprogs (mkfs.exfat, fsck.exfat),
# Python 3 and a host Rust toolchain. Takes about a minute.
set -e
here=$(cd "$(dirname "$0")" && pwd)
out="$here/../../target/exfat_test"
mkdir -p "$out"
# From outside the repo, so the kernel's .cargo/config.toml doesn't apply.
cd "${TMPDIR:-/tmp}"
host=$(rustc -vV | sed -n 's/^host: //p')
cargo run --quiet --manifest-path "$here/Cargo.toml" --target-dir "$out/cargo" --target "$host" -- "$here/check.py" "$out" "$@"
