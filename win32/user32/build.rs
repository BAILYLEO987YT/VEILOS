// No C runtime: our own entry point, nothing linked by default.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all): the same
    // address in every process, as Windows' system DLLs are.
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0004000000");
    for f in ["LoadStringW", "LoadStringA"] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{f}=kernel32.{f}");
    }
    // Security descriptors on windows, desktops and window stations: these
    // fail plainly (FALSE, ERROR_NOT_SUPPORTED).
    // Nor are programs told of devices and of power coming and going.
    for f in [
        "GetUserObjectSecurity", "SetUserObjectSecurity", "RegisterDeviceNotificationW", "UnregisterDeviceNotification", "RegisterPowerSettingNotification",
        "UnregisterPowerSettingNotification", "RegisterSuspendResumeNotification", "UnregisterSuspendResumeNotification", "AllowSetForegroundWindow", "GetGuiResources",
        // Touch and pen devices: none.
        "GetPointerDevices",
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{f}=kernel32.VeilCryptUnsupported");
    }
}
