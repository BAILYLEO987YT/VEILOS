#!/bin/sh
# Build secur32.dll, and crypt32.dll which forwards to it, on Linux and
# install them into storage/system. Needs clang, lld-link, llvm-lib,
# llvm-objdump and the pinned Rust nightly with the x86_64-pc-windows-msvc
# target; not the Windows SDK: the import libraries are made from VEILOS's
# own DLLs, so importing something VEILOS doesn't have fails here, and
# linux/ has the little that's needed of the C runtime.
#
#   sh win32/secur32/build_linux.sh          both DLLs, into storage/system
#   sh win32/secur32/build_linux.sh DIR      into DIR instead
#   sh win32/secur32/build_linux.sh --crate CRATE OUT.exe
#                                            a test program's crate, with the
#                                            same libraries
set -e
here=$(cd "$(dirname "$0")" && pwd)
system=$here/../../storage/system
work=${VEILOS_SECUR32_WORK:-${TMPDIR:-/tmp}/veilos-secur32}
toolchain=nightly-2026-05-11
target=x86_64-pc-windows-msvc
clangcl() { clang --driver-mode=cl --target=$target /nologo /Zl "$@"; }

mkdir -p "$work/lib"
lib=$work/lib
# Import libraries, from what each DLL exports. Not kernel32's stand-ins for
# Winsock functions (toolchain.rs), which Windows' kernel32 doesn't have: the
# linker would take those, whose last error isn't ws2_32's.
for d in ws2_32 kernel32 ntdll bcrypt advapi32 userenv dbghelp bcryptprimitives ucrtbase vcruntime140; do
    { printf 'LIBRARY %s.dll\nEXPORTS\n' $d
      llvm-objdump -p "$system/$d.dll" | awk '/^Export Table:/ { e = 1; next } e && /^ *[0-9]+ +(0x[0-9a-f]+)? *[^ ]/ { print "    " ($2 ~ /^0x/ ? $3 : $2) }'
    } > "$lib/$d.def"
    if [ $d = kernel32 ]; then
        grep '^    ' "$lib/ws2_32.def" > "$lib/winsock"
        grep -vxFf "$lib/winsock" "$lib/$d.def" > "$lib/$d.tmp"
        mv "$lib/$d.tmp" "$lib/$d.def"
    fi
    llvm-lib /nologo /machine:x64 /def:"$lib/$d.def" /out:"$lib/$d.lib"
done
for c in crt crt_exe; do clangcl /c /O2 /GS- "$here/linux/$c.c" /Fo"$lib/$c.obj"; done
: > "$lib/empty.c"
clangcl /c "$lib/empty.c" /Fo"$lib/empty.obj"
llvm-lib /nologo /machine:x64 /out:"$lib/msvcrt.lib" "$lib/crt.obj" "$lib/crt_exe.obj" "$lib/ucrtbase.lib" "$lib/vcruntime140.lib"
llvm-lib /nologo /machine:x64 /out:"$lib/oldnames.lib" "$lib/empty.obj"

# ring's C code, compiled as for Windows.
cat > "$work/clang-cl" <<EOF
#!/bin/sh
exec clang --driver-mode=cl "\$@"
EOF
chmod +x "$work/clang-cl"
export CC_x86_64_pc_windows_msvc="$work/clang-cl" AR_x86_64_pc_windows_msvc=llvm-lib
export CFLAGS_x86_64_pc_windows_msvc="/clang:-idirafter$here/linux/include"
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link
flags="-L native=$lib -C link-arg=/Brepro -C link-arg=/NODEFAULTLIB:libcmt --remap-path-prefix=$work=. --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo"

# Built outside the repository, whose .cargo/config.toml is for the kernel.
if [ "$1" = --crate ]; then
    name=$(basename "$2")
    rm -rf "$work/$name/src"
    mkdir -p "$work/$name"
    cp -r "$2"/Cargo.toml "$2"/Cargo.lock "$2"/src "$work/$name/"
    (cd "$work/$name" && RUSTFLAGS="$flags" CARGO_TARGET_DIR="$work/target-tests" cargo "+$toolchain" build --release --locked --target $target)
    cp "$work/target-tests/$target/release/$name.exe" "$3"
    exit
fi
out=${1:-$system}
rm -rf "$work/src" "$work/revocation"
cp -r "$here/Cargo.toml" "$here/Cargo.lock" "$here/src" "$here/revocation" "$work/"
(cd "$work" && RUSTFLAGS="$flags -C link-arg=/BASE:0x7e000a000000" cargo "+$toolchain" build --release --locked --target $target)
# Where Schannel lives under another name (sspicli.dll), it goes there.
name=secur32
[ ! -f "$system/sspicli.dll" ] || name=sspicli
cp "$work/target/$target/release/secur32.dll" "$out/$name.dll"

# crypt32.dll as build.sh describes it, at the address it had.
base=$(llvm-objdump -p "$system/crypt32.dll" | awk '$1 == "ImageBase" { print "0x" $2 }')
cd "$work"
mkdir -p target/forwarders
sed -n "/^printf 'LIBRARY crypt32.dll/,/^fwd_link crypt32.dll/p" "$here/../build.sh" | sed '$d' > crypt32.sh
. ./crypt32.sh
lld-link /nologo /Brepro /DLL /NOENTRY /NODEFAULTLIB /MACHINE:X64 "/BASE:$base" /DEF:target/forwarders/crypt32.dll.def "$lib/empty.obj" /OUT:"$out/crypt32.dll" /IMPLIB:"$work/crypt32.lib"
echo "built: $name.dll crypt32.dll"
