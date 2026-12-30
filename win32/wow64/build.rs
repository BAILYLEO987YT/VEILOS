// No C runtime. A fixed place below 2 GiB, out of the way of the 32-bit
// program (0x400000), and of the 64-bit DLLs' data from 0x5F000000 on: both
// kinds of code reach it with 32-bit addresses.
fn main() {
    for a in ["/NODEFAULTLIB", "/ENTRY:start", "/SUBSYSTEM:WINDOWS", "/BASE:0x5E000000", "/FIXED", "/DYNAMICBASE:NO", "/LARGEADDRESSAWARE:NO", "/Brepro"] {
        println!("cargo:rustc-link-arg-bins={a}");
    }
}
