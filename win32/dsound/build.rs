// No C runtime: our own entry point, nothing linked by default.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all): the same
    // address in every process, as Windows' system DLLs are.
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e00e2000000");
    // MSVC's dsound.lib imports these by number.
    for (name, n) in [
        ("DirectSoundCreate", 1), ("DirectSoundEnumerateA", 2), ("DirectSoundEnumerateW", 3), ("DllCanUnloadNow", 4),
        ("DllGetClassObject", 5), ("DirectSoundCaptureCreate", 6), ("DirectSoundCaptureEnumerateA", 7),
        ("DirectSoundCaptureEnumerateW", 8), ("GetDeviceID", 9), ("DirectSoundFullDuplexCreate", 10),
        ("DirectSoundCreate8", 11), ("DirectSoundCaptureCreate8", 12),
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{n}");
    }
}
