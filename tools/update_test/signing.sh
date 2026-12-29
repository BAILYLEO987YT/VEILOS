#!/usr/bin/env bash
# signing.sh -- tools/release_key.py's signatures against VEILOS's own check,
# with keys made for this and thrown away.
set -euo pipefail
repo="$(cd "$(dirname "$0")/../.." && pwd)"
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
cd "$d"
cargo build -q --manifest-path "$repo/tools/update_test/signing/Cargo.toml" --target-dir "$repo/tools/update_test/signing/target"
check="$repo/tools/update_test/signing/target/debug/signing-test"
key() { python3 "$repo/tools/release_key.py" "$@" --approval approval.txt --root-key root.txt; }

key root root.pem > /dev/null
root=$(cat root.txt)
key release root.pem release.pem > /dev/null
printf 'VEILOS UPDATE 1\ncommit=abc1234\nbuilt=5\ndate=2026-01-01\nfile=x.zip\nsize=1\nunpacked=1\nsha256=%064d\n' 0 > VEILOS-update.txt
VEILOS_RELEASE_KEY=$(cat release.pem) key sign VEILOS-update.txt > /dev/null
key verify VEILOS-update.txt

fail=0
takes() { "$check" "$@" || { echo "SHOULD HAVE BEEN TAKEN"; fail=1; }; }
refuses() { if "$check" "$@"; then echo "SHOULD HAVE BEEN REFUSED"; fail=1; fi; }
takes "$root" VEILOS-update.txt VEILOS-update.sig
sed 's/built=5/built=6/' VEILOS-update.txt > changed.txt
refuses "$root" changed.txt VEILOS-update.sig                       # changed after signing
refuses "$root" VEILOS-update.txt VEILOS-update.sig 9999999999      # the release key expired
sed 's/^until=.*/until=9999999999/' VEILOS-update.sig > longer.sig
refuses "$root" VEILOS-update.txt longer.sig                        # its time made longer
grep -v '^sig=' VEILOS-update.sig > short.sig
refuses "$root" VEILOS-update.txt short.sig                         # incomplete
if key root again.pem 2>/dev/null; then echo "REPLACED THE ROOT KEY"; fail=1; fi
if python3 "$repo/tools/release_key.py" root "$repo/tools/inside.pem" --root-key none.txt 2>/dev/null; then echo "MADE A KEY IN THE REPOSITORY"; rm -f "$repo/tools/inside.pem"; fail=1; fi
rm root.txt
key root other.pem > /dev/null
if key release root.pem wrong.pem 2>/dev/null; then echo "APPROVED WITH ANOTHER ROOT KEY"; fail=1; fi
refuses "$(cat root.txt)" VEILOS-update.txt VEILOS-update.sig       # another root key
key release other.pem release2.pem > /dev/null
VEILOS_RELEASE_KEY=$(cat release2.pem) key sign VEILOS-update.txt > /dev/null
refuses "$root" VEILOS-update.txt VEILOS-update.sig                 # a release key ours didn't approve
if VEILOS_RELEASE_KEY=$(cat release.pem) key sign VEILOS-update.txt 2>/dev/null; then echo "SIGNED WITH THE WRONG KEY"; fail=1; fi
[ "$fail" = 0 ] && echo "signing: pass"
exit "$fail"
