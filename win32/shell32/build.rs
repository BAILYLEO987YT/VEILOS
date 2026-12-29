// No C runtime: our own entry point, nothing linked by default.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all): the same
    // address in every process, as Windows' system DLLs are.
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0006000000");
    // Imported by number.
    for (name, ordinal) in [("SHChangeNotifyRegister", 2), ("SHChangeNotifyDeregister", 4), ("ILClone", 18), ("SHCloneSpecialIDList", 89), ("ILFree", 155), ("ILCreateFromPathW", 190), ("IsUserAnAdmin", 680)] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal}");
    }
}
