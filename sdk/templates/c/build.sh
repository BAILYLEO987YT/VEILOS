#!/bin/sh
# Builds the app into build/:
#   build/app/      the app's folder as it is installed: counter.exe and
#                   ui.vsh. Copy it to a VEILOS disk and RUN counter.exe
#                   to try a build without installing it.
#   build/counter.vpk  the signed package: what you give people to install.
#
# Runs on Linux, and on Windows in Git Bash. Needs LLVM (clang and
# lld-link) and veilpack. Settings, from the environment:
#   VEIL_SDK  the SDK folder (with include/ and lib/). Default: the one this
#             template came from.
#   VEILPACK  the veilpack program. Default: veilpack on the PATH, else the
#             one built in the VEILOS repository the SDK is in.
#   LLVM_BIN  the folder with clang and lld-link, if they aren't on the PATH
#             (on Windows, C:\Program Files\LLVM\bin is tried too).
#   VEIL_KEY  your developer key, which signs the package. Default:
#             ~/.veilos/developer.key, made the first time. Keep it out of
#             your repository and keep a copy: every update of the app must
#             be signed with the same key.
set -e
cd "$(dirname "$0")"
APP=counter
VEIL_SDK=${VEIL_SDK:-../..}
VEIL_KEY=${VEIL_KEY:-$HOME/.veilos/developer.key}

# Git Bash (MSYS) rewrites arguments that look like Unix paths when it runs
# a Windows program, a flag like /nologo included. Turn that off; the script
# keeps its own paths in Unix form and hands Windows programs theirs in
# Windows form (winpath: C:/...). Elsewhere winpath changes nothing.
if command -v cygpath >/dev/null 2>&1; then
    export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'
    winpath() { cygpath -m "$1"; }
else
    winpath() { printf '%s' "$1"; }
fi

# An LLVM tool: on the PATH, in LLVM_BIN, or where LLVM's Windows installer
# puts it (which it leaves off the PATH unless asked).
llvm_tool() {
    if [ -n "$LLVM_BIN" ]; then
        for t in "$LLVM_BIN/$1" "$LLVM_BIN/$1.exe"; do
            [ -x "$t" ] && { echo "$t"; return; }
        done
    fi
    if command -v "$1" >/dev/null 2>&1; then
        echo "$1"
        return
    fi
    for d in "${PROGRAMFILES:+$(cygpath -u "$PROGRAMFILES" 2>/dev/null)/LLVM/bin}" "/c/Program Files/LLVM/bin"; do
        [ -n "$d" ] && [ -x "$d/$1.exe" ] && { echo "$d/$1.exe"; return; }
    done
    echo "$1 wasn't found. Install LLVM (on Windows: winget install LLVM.LLVM, or" >&2
    echo "the installer from https://github.com/llvm/llvm-project/releases), or set LLVM_BIN." >&2
    exit 1
}
CLANG=$(llvm_tool clang)
LLD_LINK=$(llvm_tool lld-link)

if [ -z "$VEILPACK" ]; then
    if command -v veilpack >/dev/null 2>&1; then
        VEILPACK=veilpack
    else
        VEILPACK=$VEIL_SDK/../tools/veilpack/target/release/veilpack
        [ -x "$VEILPACK" ] || [ ! -x "$VEILPACK.exe" ] || VEILPACK=$VEILPACK.exe
    fi
fi
if ! command -v "$VEILPACK" >/dev/null 2>&1; then
    echo "veilpack wasn't found. Build it from the VEILOS repository (from outside it):" >&2
    echo "  cargo build --release --manifest-path <VEILOS>/tools/veilpack/Cargo.toml" >&2
    echo "or set VEILPACK to it." >&2
    exit 1
fi

rm -rf build/app
mkdir -p build/app

# 1. Compile and link: a PE for x86_64 Windows, with no C runtime, whose entry
#    point is veil_start (VEIL_APP_MAIN defines it) and which imports veil.dll.
#    (lld-link takes -flag as well as /flag.)
"$CLANG" --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin \
    -Wall -I"$(winpath "$VEIL_SDK/include")" -c app.c -o build/app.obj
"$LLD_LINK" -nologo -nodefaultlib -entry:veil_start -subsystem:console \
    build/app.obj "$(winpath "$VEIL_SDK/lib/veil.lib")" -out:build/$APP.linked.exe

# 2. Pack: veil.toml goes into the program, which makes it a native app.
"$VEILPACK" pack build/$APP.linked.exe --manifest veil.toml -o build/app/$APP.exe
cp ui.vsh build/app/

# 3. Package: the program and the files its manifest names (ui.vsh), signed.
if [ ! -f "$VEIL_KEY" ]; then
    mkdir -p "$(dirname "$VEIL_KEY")"
    "$VEILPACK" keygen -o "$(winpath "$VEIL_KEY")"
    echo "A new developer key is in $VEIL_KEY. Keep a copy somewhere safe:" >&2
    echo "updates of your apps must be signed with it." >&2
fi
"$VEILPACK" package --key "$(winpath "$VEIL_KEY")" build/app/$APP.exe -o build/$APP.vpk
