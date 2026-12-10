// No C runtime of its own: our entry point; the system's DLLs only.
fn main() {
    println!("cargo:rustc-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-link-arg=/ENTRY:start");
    println!("cargo:rustc-link-arg=/SUBSYSTEM:CONSOLE");
}
