# Sourced by the build scripts under sdk/tests and sdk/examples (not run on
# its own), after they set ROOT to the VEILOS repository, so that they run
# the same on Linux and in Git Bash on Windows. It defines:
#   winpath PATH    PATH as a Windows program takes it (C:/...) in Git Bash;
#                   unchanged elsewhere.
#   llvm_tool NAME  the LLVM program NAME (clang, lld-link, llvm-lib): in
#                   LLVM_BIN, on the PATH, or where LLVM's Windows installer
#                   puts it. Stops the build, saying how to get LLVM, if
#                   none has it.
#   VEILPACK        the veilpack program (unless already set): veilpack on
#                   the PATH, else the one sdk/build_veilpack.sh builds.
#                   Stops the build, saying how to build it, if neither is
#                   there.
# The templates (sdk/templates) carry their own copy of this, so that a
# template copied out of the repository still builds.

# Git Bash (MSYS) rewrites arguments that look like Unix paths when it runs
# a Windows program, a flag like /nologo included. Turn that off; scripts
# keep their own paths in Unix form (or relative, which Windows programs
# take as they are) and hand Windows programs absolute ones through winpath.
if command -v cygpath >/dev/null 2>&1; then
    export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'
    winpath() { cygpath -m "$1"; }
else
    winpath() { printf '%s' "$1"; }
fi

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
    echo "$1 wasn't found. Install LLVM (on Windows: winget install LLVM.LLVM, or the" >&2
    echo "installer from https://github.com/llvm/llvm-project/releases), or set LLVM_BIN" >&2
    echo "to the folder that has $1." >&2
    exit 1
}

if [ -z "$VEILPACK" ]; then
    if command -v veilpack >/dev/null 2>&1; then
        VEILPACK=veilpack
    else
        VEILPACK=$ROOT/tools/veilpack/target/release/veilpack
        [ -x "$VEILPACK" ] || [ ! -x "$VEILPACK.exe" ] || VEILPACK=$VEILPACK.exe
    fi
fi
if ! command -v "$VEILPACK" >/dev/null 2>&1; then
    echo "veilpack wasn't found. Build it with:  sh $(cd "$ROOT" && pwd)/sdk/build_veilpack.sh" >&2
    echo "or set VEILPACK to it." >&2
    exit 1
fi
