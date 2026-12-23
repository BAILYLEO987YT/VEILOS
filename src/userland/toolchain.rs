// -----| VEILOS native app SDK |-----
//
// What the kernel knows about the SDK for native apps (NATIVE_ABI_DESIGN.md).
// Everything here comes from `veil_abi`, the crate veil.dll, veilpack and the
// SDK are built from, so what the OS says about the ABI is what it runs.
//
// Native apps are PE files built for x86_64-pc-windows-msvc by any compiler
// (Rust with sdk/veil, C or C++ with sdk/include/veil.h), linked against
// veil.dll only, and marked native by `veilpack pack`.

use alloc::string::String;
use alloc::vec::Vec;
use crate::println;

/// "major.minor" of the native ABI this kernel describes.
pub fn abi_version_text() -> String {
    alloc::format!("{}.{}", veil_abi::ABI_VERSION >> 16, veil_abi::ABI_VERSION & 0xFFFF)
}

/// Lines for the terminal's `SDK INFO`.
pub fn info_lines() -> Vec<String> {
    alloc::vec![
        alloc::format!("  Native app ABI {} ({} calls, numbers {:#x}..{:#x})",
            abi_version_text(), veil_abi::CALLS.len(), veil_abi::VEIL_BASE, veil_abi::VEIL_END),
        alloc::format!("  Apps import only {} and are PE files with subsystem {:#06x}",
            veil_abi::DLL_NAME, veil_abi::SUBSYSTEM_VEIL),
        String::from("  Build: any x86_64-pc-windows-msvc compiler (Rust: sdk/veil, C/C++: sdk/include/veil.h)"),
        String::from("  Pack:  veilpack pack APP.exe --manifest veil.toml -o APP.exe"),
        String::from("  Run: from the terminal like any program; APPLOG [app] shows what apps did"),
    ]
}

/// Lines for the terminal's `SDK CALLS`: every call, by number.
pub fn call_lines() -> Vec<String> {
    veil_abi::CALLS
        .iter()
        .map(|c| alloc::format!("  {:#x}  {} {}({})", c.number, c.ret, c.export, c.params))
        .collect()
}

pub fn init() {
    println!("[SDK] Native app ABI {}: {} calls in {}",
        abi_version_text(), veil_abi::CALLS.len(), veil_abi::DLL_NAME);
}
