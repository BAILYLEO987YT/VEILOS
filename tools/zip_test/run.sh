#!/usr/bin/env bash
# run.sh [WORK] -- test the kernel's zip code (src/sys/archive) on this
# machine, against Info-ZIP, 7-Zip and Python, and with hostile and damaged
# archives. Needs a host Rust toolchain, zip, unzip, 7z and python3. WORK, a
# folder that isn't there yet, keeps the archives (samples.py).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=${1:-$(mktemp -d)/zip}
mkdir -p "$work"
cd "$work"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target}
cargo "+${HOST_TOOLCHAIN:-stable}" build --quiet --release --manifest-path "$here/Cargo.toml"
t=$CARGO_TARGET_DIR/release/zip_test
python3 "$here/samples.py" s

failed=0
fail() { echo "FAILED: $*"; failed=1; }

echo "== theirs, read by VEILOS's code"
for z in s/good/*.zip; do
    d=x/$(basename "$z" .zip)
    "$t" extract "$z" "$d" && diff -r s/tree "$d" || fail "$z"
done
for z in s/other/*.zip; do
    "$t" test "$z" || fail "$z"
done

echo "== hostile and damaged ones"
for z in s/bad/*.zip; do
    code=0
    said=$("$t" test "$z" 2>&1) || code=$?
    # The one that only lies about needing space is the disk's to refuse.
    [ "$code" = 1 ] || fail "$z: exit $code: $said"
    printf '%-40s %s\n' "$(basename "$z")" "$(echo "$said" | head -1 | cut -c1-110)"
done

echo "== VEILOS's, read by theirs"
"$t" create ours.zip s/tree
unzip -tq ours.zip || fail "unzip -t"
7z t -bd ours.zip > 7z.txt || { cat 7z.txt; fail "7z t"; }
python3 -c 'import sys, zipfile; sys.exit(zipfile.ZipFile("ours.zip").testzip() is not None)' || fail "Python"
unzip -q ours.zip -d unzipped && diff -r s/tree unzipped || fail "unzip"
7z x -bd -o7zipped ours.zip > /dev/null && diff -r s/tree 7zipped || fail "7z x"
TZ=UTC find s/tree -type f -printf '%P %Ts\n' | sort > want
(cd unzipped && find . -type f -printf '%P %Ts\n' | sort) | diff want - || fail "times"
ls -l ours.zip s/good/infozip6.zip

echo "== at random"
"$t" times &
"$t" deflate 300 &
"$t" fuzz "${ROUNDS:-20000}" s/other/*.zip s/bad/*.zip s/good/7zip9.zip s/good/infozip-pipe.zip || fail "fuzz"
wait -n && wait -n || fail "times or deflate"
[ $failed = 0 ] && echo "All right."
exit $failed
