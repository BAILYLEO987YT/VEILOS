//! The smallest native VEILOS app: prints, reads a file, uses the heap.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;

veil::main!(main);

fn main() -> i32 {
    veil::println!("hello from a native VEILOS app");
    match veil::sys::version() {
        Ok(v) => veil::println!("kernel ABI {}.{}", v >> 16, v & 0xFFFF),
        Err(e) => veil::println!("veil_sys_version: {}", e),
    }
    let squares: Vec<u64> = (1..=5).map(|i| i * i).collect();
    veil::println!("squares from the heap: {:?}", squares);
    match veil::fs::File::open("/config.vsh", veil::fs::open::READ) {
        Ok(f) => match f.read_all() {
            Ok(bytes) => veil::println!("/config.vsh: {} bytes", bytes.len()),
            Err(e) => veil::println!("reading /config.vsh: {}", e),
        },
        Err(e) => veil::println!("opening /config.vsh: {}", e),
    }
    0
}
