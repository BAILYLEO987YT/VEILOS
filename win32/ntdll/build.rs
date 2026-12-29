// No C runtime: our own entry point, nothing linked by default.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all): the same
    // address in every process, as Windows' system DLLs are.
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0000000000");
    // The C functions (crt.rs), whose names the compiler keeps for its own.
    for f in ["memcpy", "memmove", "memset", "memcmp", "strlen", "wcslen", "_strnicmp"] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{f}=ntdll_{f}");
    }
    // Written in global_asm! (they carry their own unwind info).
    for f in ["KiUserExceptionDispatcher", "RtlRestoreContext"] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{f}");
    }
}
