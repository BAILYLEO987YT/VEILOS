// No C runtime: our own entry point, nothing linked by default.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all).
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0066000000");
    // Windows' ordinals: MSVC's dsound.lib imports by number.
    for (name, n) in [
        ("DirectSoundCreate", 1),
        ("DirectSoundEnumerateA", 2),
        ("DirectSoundEnumerateW", 3),
        ("DllCanUnloadNow", 4),
        ("DllGetClassObject", 5),
        ("DirectSoundCaptureCreate", 6),
        ("DirectSoundCaptureEnumerateA", 7),
        ("DirectSoundCaptureEnumerateW", 8),
        ("GetDeviceID", 9),
        ("DirectSoundFullDuplexCreate", 10),
        ("DirectSoundCreate8", 11),
        ("DirectSoundCaptureCreate8", 12),
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{n}");
    }
}
