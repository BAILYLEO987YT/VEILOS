fn main() {
    for a in ["/NODEFAULTLIB", "/ENTRY:start", "/SUBSYSTEM:CONSOLE", "/STACK:4194304", "/Brepro"] {
        println!("cargo:rustc-link-arg-bins={a}");
    }
}
