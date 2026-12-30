//! wow64.exe: runs a 32-bit Windows program (WIN32_DESIGN.md, "32-bit
//! programs").
//!
//! The kernel starts this in the program's place, with the program's image
//! mapped and everything in the process below 2 GiB. This loads the program's
//! own DLLs, and gives it stubs for the functions of Windows' DLLs, which
//! call the 64-bit ones: no translation of addresses, but structures that
//! hold any are remade (layout.rs), and so are window messages (message.rs).

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;

mod api;
mod callback;
mod com;
mod crt;
mod gate;
mod layout;
mod message;
mod module;
#[path = "../../dllrt.rs"]
mod rt;
mod seh;
mod special;
mod sys;
mod table;
mod thread;

/// Say why and end the program.
pub fn fail(why: &str) -> ! {
    say(why);
    let mut text = alloc::string::String::from(why);
    text.push('\0');
    unsafe {
        sys::MessageBoxA(0, text.as_ptr(), c"This 32-bit program can't go on".as_ptr() as *const u8, 0x10);
        sys::ExitProcess(0xC000_0139)
    }
}

pub fn say(what: &str) {
    let mut text = alloc::string::String::from(what);
    text.push_str("\n\0");
    unsafe { sys::OutputDebugStringA(text.as_ptr()) };
}

#[no_mangle]
pub extern "C" fn start() -> ! {
    let base: u64;
    unsafe {
        let peb: u64;
        core::arch::asm!("mov {}, gs:[0x60]", out(reg) peb);
        base = *((peb as usize + nt_abi::wow::PEB_IMAGE) as *const u64);
        sys::VeilWowExceptions(seh::from_native as *const () as u64);
        if base == 0 {
            sys::ExitProcess(1);
        }
        module::start(base as u32);
        let headers = module::Headers::at(base as u32);
        thread::enter(headers.stack_reserve());
        module::attach_all();
        let code = gate::call32(base as u32 + headers.entry(), &[thread::peb32()]) as u32;
        sys::ExitThread(code)
    }
}
