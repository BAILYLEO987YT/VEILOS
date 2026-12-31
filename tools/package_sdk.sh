#!/usr/bin/env bash
# package_sdk.sh -- build dist/VEILOS-SDK-Windows.zip and -Linux.zip, what
# someone needs to make Native apps without a copy of this repository:
# veilpack, sdk/ (documentation, headers, libraries, templates, tests) and the
# crate sdk/veil needs. One zip for each system: with `veilpack` beside
# `veilpack.exe`, PowerShell takes the one without .exe and Windows then opens
# the program apart from the terminal, its output lost. Runs on Linux, with the Rust targets
# x86_64-unknown-linux-musl and x86_64-pc-windows-gnu and mingw-w64 (Ubuntu:
# gcc-mingw-w64-x86-64). GitHub Actions runs it (release.yml, sdk.yml).
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"
out=dist/VEILOS-SDK
rm -rf "$out" "$out"*.zip
mkdir -p "$out/win32"

# From outside the repository, whose cargo settings are for the kernel.
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
(cd "$work" && cargo build --release --manifest-path "$repo/tools/veilpack/Cargo.toml" \
    --target x86_64-unknown-linux-musl --target x86_64-pc-windows-gnu)
built=tools/veilpack/target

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
python3 - "$out" "$built" <<'EOF'
import os, sys, zipfile
top, built = sys.argv[1:]
files = sorted(os.path.join(r, f) for r, _, fs in os.walk(top) for f in fs)
files = [(os.path.relpath(p, "dist"), p) for p in files]
for system, tool, target in [("Windows", "veilpack.exe", "x86_64-pc-windows-gnu"), ("Linux", "veilpack", "x86_64-unknown-linux-musl")]:
    with zipfile.ZipFile(f"{top}-{system}.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name, path in [(f"VEILOS-SDK/{tool}", f"{built}/{target}/release/{tool}"), *files]:
            info = zipfile.ZipInfo(name, (2020, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = (0o755 if name.endswith(".sh") or path.endswith(tool) else 0o644) << 16
            with open(path, "rb") as f:
                z.writestr(info, f.read())
EOF
ls -l "$out"-*.zip
