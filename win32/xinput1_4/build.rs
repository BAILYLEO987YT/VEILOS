// No C runtime: our own entry point, nothing linked by default.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all).
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0061000000");
    // Windows' ordinals: programs import xinput1_4.dll by number, and some
    // look the ones from 100 up, which have no names there, up by number.
    for (name, ordinal) in [
        ("XInputGetState", 2),
        ("XInputSetState", 3),
        ("XInputGetCapabilities", 4),
        ("XInputEnable", 5),
        ("XInputGetDSoundAudioDeviceGuids", 6),
        ("XInputGetBatteryInformation", 7),
        ("XInputGetKeystroke", 8),
        ("XInputGetAudioDeviceIds", 10),
        ("XInputGetStateEx", 100),
        ("XInputWaitForGuideButton", 101),
        ("XInputCancelGuideButtonWait", 102),
        ("XInputPowerOffController", 103),
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal}");
    }
}
