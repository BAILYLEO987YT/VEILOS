//! W36: what a program is told about the network: GetNetworkParams (the
//! host name and the DNS servers, as Cygwin and resolvers ask).

#![no_std]
#![no_main]

extern crate alloc;

#[path = "../../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;

use alloc::format;
use alloc::string::String;
use alloc::vec;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> u64;
    fn WriteFile(h: u64, buf: *const u8, len: u32, written: *mut u32, ov: usize) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "iphlpapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetNetworkParams(info: *mut u8, len: *mut u32) -> u32;
}

fn say(s: &str) {
    let mut n = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), s.as_ptr(), s.len() as u32, &mut n, 0);
        WriteFile(GetStdHandle(-11i32 as u32), b"\r\n".as_ptr(), 2, &mut n, 0);
    }
}

fn cstr(p: *const u8, max: usize) -> String {
    let mut s = String::new();
    for i in 0..max {
        let c = unsafe { *p.add(i) };
        if c == 0 {
            break;
        }
        s.push(c as char);
    }
    s
}

#[no_mangle]
pub extern "system" fn start() -> ! {
    let mut len = 0u32;
    let r = unsafe { GetNetworkParams(core::ptr::null_mut(), &mut len) };
    say(&format!("net1: GetNetworkParams wants {} bytes (error {})", len, r));
    let mut buf = vec![0u8; len as usize];
    let r = unsafe { GetNetworkParams(buf.as_mut_ptr(), &mut len) };
    if r != 0 {
        say(&format!("net1: GetNetworkParams failed: {}", r));
        unsafe { ExitProcess(1) }
    }
    let p = buf.as_ptr();
    say(&format!("net1: host name {}", cstr(p, 132)));
    // DnsServerList at 272: Next, IpAddress (+8).
    let mut node = unsafe { p.add(272) };
    let mut i = 0;
    loop {
        let ip = cstr(unsafe { node.add(8) }, 16);
        if ip.is_empty() {
            break;
        }
        i += 1;
        say(&format!("net1: DNS server {}: {}", i, ip));
        let next = unsafe { core::ptr::read_unaligned(node as *const u64) };
        if next == 0 || i > 8 {
            break;
        }
        node = next as *const u8;
    }
    if i == 0 {
        say("net1: no DNS servers");
    }
    unsafe { ExitProcess(0) }
}
