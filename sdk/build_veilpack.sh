#!/bin/sh
# Builds veilpack, the VEILOS packaging tool, into
# tools/veilpack/target/release/ (veilpack.exe on Windows), where the build
# scripts look for it. Runs on Linux, and on Windows in Git Bash; needs Rust
# (any toolchain rustup has as its default, stable included).
#
# cargo reads .cargo/config.toml and rust-toolchain.toml from the folder it
# runs in and the folders above it, and the repository's are for the
# kernel: run inside the repository, cargo would build veilpack for the
# kernel's bare-metal target and fail ("can't find crate for `core`"). So
# this runs cargo from an empty folder outside it.
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if command -v cygpath >/dev/null 2>&1; then
    MANIFEST=$(cygpath -m "$ROOT/tools/veilpack/Cargo.toml")
else
    MANIFEST=$ROOT/tools/veilpack/Cargo.toml
fi
OUTSIDE=$(mktemp -d)
trap 'rmdir "$OUTSIDE" 2>/dev/null || true' EXIT
case "$OUTSIDE/" in
    "$ROOT"/*) echo "the temporary folder $OUTSIDE is inside the repository; set TMPDIR to a folder outside it" >&2; exit 1 ;;
esac
(cd "$OUTSIDE" && cargo build --release --manifest-path "$MANIFEST")
EXE=$ROOT/tools/veilpack/target/release/veilpack
[ -f "$EXE" ] || EXE=$EXE.exe
echo "built: $EXE"
