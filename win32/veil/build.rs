// No C runtime and no imports: veil.dll is all a native app links, and a
// native process has no kernel32 (NATIVE_ABI_DESIGN.md §2).
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:VeilDllMain");
    // Its own preferred base (win32/build.sh lists them all).
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e000f000000");
}
