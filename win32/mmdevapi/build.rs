// No C runtime: our own entry point, nothing linked by default.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all).
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0064000000");
    // Programs import it by number, as Windows' mmdevapi exports it.
    println!("cargo:rustc-cdylib-link-arg=/EXPORT:ActivateAudioInterfaceAsync,@17");
}
