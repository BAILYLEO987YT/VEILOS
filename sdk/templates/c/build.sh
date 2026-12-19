#!/bin/sh
# Builds the app into build/:
#   build/app/      the app's folder as it is installed: counter.exe and
#                   ui.vsh. Copy it to a VEILOS disk and RUN counter.exe
#                   to try a build without installing it.
#   build/counter.vpk  the signed package: what you give people to install.
#
# Needs clang and lld-link (LLVM) and veilpack, on Linux or in Git Bash on
# Windows. Settings, from the environment:
#   VEIL_SDK  the SDK folder (with include/ and lib/). Default: the one this
#             template came from.
#   VEILPACK  the veilpack program. Default: veilpack on the PATH, else the
#             one built in the VEILOS repository the SDK is in.
#   VEIL_KEY  your developer key, which signs the package. Default:
#             ~/.veilos/developer.key, made the first time. Keep it out of
#             your repository and keep a copy: every update of the app must
#             be signed with the same key.
set -e
cd "$(dirname "$0")"
APP=counter
VEIL_SDK=${VEIL_SDK:-../..}
VEIL_KEY=${VEIL_KEY:-$HOME/.veilos/developer.key}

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
clang --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector -fno-builtin \
    -Wall -I"$VEIL_SDK/include" -c app.c -o build/app.obj
lld-link /nologo /NODEFAULTLIB /ENTRY:veil_start /SUBSYSTEM:CONSOLE \
    build/app.obj "$VEIL_SDK/lib/veil.lib" /OUT:build/$APP.linked.exe

# 2. Pack: veil.toml goes into the program, which makes it a native app.
"$VEILPACK" pack build/$APP.linked.exe --manifest veil.toml -o build/app/$APP.exe
cp ui.vsh build/app/

# 3. Package: the program and the files its manifest names (ui.vsh), signed.
if [ ! -f "$VEIL_KEY" ]; then
    mkdir -p "$(dirname "$VEIL_KEY")"
    "$VEILPACK" keygen -o "$VEIL_KEY"
    echo "A new developer key is in $VEIL_KEY. Keep a copy somewhere safe:" >&2
    echo "updates of your apps must be signed with it." >&2
fi
"$VEILPACK" package --key "$VEIL_KEY" build/app/$APP.exe -o build/$APP.vpk
