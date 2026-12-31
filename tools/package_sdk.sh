#!/usr/bin/env bash
# package_sdk.sh -- build dist/VEILOS-SDK.zip, what someone needs to make
# Native apps without a copy of this repository: veilpack for Linux and
# Windows, sdk/ (documentation, headers, libraries, templates, tests) and the
# crate sdk/veil needs. Runs on Linux, with the Rust targets
# x86_64-unknown-linux-musl and x86_64-pc-windows-gnu and mingw-w64 (Ubuntu:
# gcc-mingw-w64-x86-64). GitHub Actions runs it (release.yml, sdk.yml).
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"
out=dist/VEILOS-SDK
rm -rf "$out" "$out.zip"
mkdir -p "$out/win32"

# From outside the repository, whose cargo settings are for the kernel.
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
(cd "$work" && cargo build --release --manifest-path "$repo/tools/veilpack/Cargo.toml" \
    --target x86_64-unknown-linux-musl --target x86_64-pc-windows-gnu)
built=tools/veilpack/target
cp "$built/x86_64-unknown-linux-musl/release/veilpack" "$built/x86_64-pc-windows-gnu/release/veilpack.exe" "$out/"

# Only what git has: no build folders, no keys.
git ls-files -z --cached --others --exclude-standard sdk win32/veil_abi | while IFS= read -r -d '' f; do
    [ -f "$f" ] || continue # removed, and not committed yet
    mkdir -p "$out/$(dirname "$f")"
    cp "$f" "$out/$f"
done
rm "$out"/sdk/build_veilpack.* "$out/sdk/new_app.sh" # for a clone
cat > "$out/README.txt" <<'EOF'
VEILOS SDK: make apps and games for VEILOS

  Start with sdk/README.md. The same guide, easier to read, is at
  https://github.com/BAILYLEO987YT/VEILOS/blob/main/sdk/README.md

  Windows, in a terminal in this folder:  .\veilpack doctor
  Linux:                                  ./veilpack doctor
EOF
{
    echo "VEILOS SDK $(git rev-parse --short HEAD)"
    git log -1 --format='%s%n%cd' --date=iso
} > "$out/VERSION.txt"

# With Python for the executable bit and the same zip each time.
python3 - "$out" <<'EOF'
import os, sys, zipfile
top = sys.argv[1]
with zipfile.ZipFile(top + ".zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for path in sorted(os.path.join(r, f) for r, _, fs in os.walk(top) for f in fs):
        info = zipfile.ZipInfo(os.path.relpath(path, "dist"), (2020, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        run = path.endswith((".sh", ".exe")) or os.path.basename(path) == "veilpack"
        info.external_attr = (0o755 if run else 0o644) << 16
        with open(path, "rb") as f:
            z.writestr(info, f.read())
EOF
ls -l "$out.zip"
