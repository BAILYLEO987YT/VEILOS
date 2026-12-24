// No C runtime: our own entry point, nothing linked by default.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all).
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0062000000");
    // The device's own functions are d3d11.dll's.
    for f in ["D3D10CreateDevice", "D3D10CreateDeviceAndSwapChain"] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{f}=d3d11.{f}");
    }
}
