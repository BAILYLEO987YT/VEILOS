#!/usr/bin/env bash
# tools/hosttests/run.sh [test|fuzz|coverage|all] [fuzz options]
#
# The kernel's parsers on Linux: unit tests and kept regressions, fuzzing,
# and how much of each file that covers. `all` (the default) does the three.
#
#   run.sh                       everything, 20 s of fuzzing for each parser
#   run.sh fuzz --secs 600 ntfs  one parser, longer
#   run.sh test                  the unit tests and regressions
#
# Run from anywhere: cargo is started outside the repository, whose
# .cargo/config.toml is for the bare-metal kernel.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
toolchain=${HOSTTESTS_TOOLCHAIN:-nightly-2026-05-11}
host=x86_64-unknown-linux-gnu
out="$here/target"
mkdir -p "$out"
cd "${TMPDIR:-/tmp}"

what=all
case "${1:-}" in test|fuzz|coverage|all) what=$1; shift ;; esac

cargo_() { cargo "+$toolchain" "$@" --manifest-path "$here/Cargo.toml" --target "$host"; }

tests() {
  cargo_ test --quiet --target-dir "$out/test"
}

fuzz_build() {
  # Coverage and compare feedback as cargo-fuzz asks for them, and
  # AddressSanitizer: the kernel passes buffers by address, so a write past
  # one is only seen by it.
  RUSTFLAGS="-Zsanitizer=address -Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4 -Cllvm-args=-sanitizer-coverage-inline-8bit-counters -Cllvm-args=-sanitizer-coverage-pc-table -Cllvm-args=-sanitizer-coverage-trace-compares -Ccodegen-units=1" \
    cargo_ build --quiet --target-dir "$out/asan"
}

# AddressSanitizer needs one to say where; distributions add a version.
symbolizer() {
  local s
  command -v llvm-symbolizer >/dev/null && return
  s=$(compgen -c llvm-symbolizer- | sort -V | tail -1 || true)
  [ -n "$s" ] || { echo "no llvm-symbolizer: crashes are reported without places"; return 0; }
  mkdir -p "$out/bin"
  ln -sf "$(command -v "$s")" "$out/bin/llvm-symbolizer"
  export ASAN_SYMBOLIZER_PATH="$out/bin/llvm-symbolizer"
}

fuzz() {
  fuzz_build
  symbolizer
  "$out/asan/$host/debug/hosttests" --dir "$out/fuzz" "$@"
}

coverage() {
  local bins prof="$out/prof" tools
  tools="$(rustc "+$toolchain" --print sysroot)/lib/rustlib/$host/bin"
  rm -rf "$prof"
  export RUSTFLAGS="-Cinstrument-coverage" LLVM_PROFILE_FILE="$prof/%p-%m.profraw"
  cargo_ build --quiet --target-dir "$out/cov"
  cargo_ test --quiet --target-dir "$out/cov" >/dev/null
  "$out/cov/$host/debug/hosttests" --replay --dir "$out/fuzz"
  "$tools/llvm-profdata" merge -sparse "$prof"/*.profraw -o "$prof/all.profdata"
  # The test programs too: some functions only they call.
  bins=("$out/cov/$host/debug/hosttests")
  while read -r b; do bins+=(-object "$b"); done < <(cargo_ test --no-run --target-dir "$out/cov" 2>&1 | sed -n 's/^ *Executable .*(\(.*\))$/\1/p')
  [ ${#bins[@]} -gt 5 ] || { echo "the test programs weren't found" >&2; exit 1; }
  "$tools/llvm-cov" export -summary-only -instr-profile "$prof/all.profdata" "${bins[@]}" 2>/dev/null > "$prof/summary.json"
  "$out/cov/$host/debug/hosttests" --files > "$prof/files.txt"
  python3 -I "$here/coverage.py" "$prof/summary.json" "$prof/files.txt"
}

case $what in
  test) tests ;;
  fuzz) fuzz "$@" ;;
  coverage) coverage ;;
  all)
    tests
    found=0
    fuzz "$@" || found=1
    coverage
    exit $found
    ;;
esac
