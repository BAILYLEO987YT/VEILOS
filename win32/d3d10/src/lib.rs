//! VEILOS `d3d10.dll`: what Direct3D 10 has beside its device, which is
//! d3d11.dll's (win32/d3d11/src/ten.rs) and which this DLL uses only through
//! ID3D10Device. d3d10_1.dll forwards here.
//!
//!   com.rs     calling COM objects; blobs
//!   dxbc.rs    the container shaders and effects come in: its parts,
//!              signatures, resource bindings, and its checksum
//!   load.rs    compiled effects (fx_4_0, fx_4_1) read
//!   effect.rs  ID3D10Effect, its pool, techniques and passes
//!   var.rs     ID3D10EffectVariable and its kinds, ID3D10EffectType
//!   state.rs   state block masks and ID3D10StateBlock
//!   tools.rs   compiling, preprocessing, disassembling and reflecting:
//!              Microsoft's compiler DLL does these if the program brings it
//!
//! An effect whose states depend on expressions (`vsArray[quality * 2]`,
//! compiled with "slow operations" allowed) isn't loaded: E_NOTIMPL.

#![no_std]
#![allow(non_snake_case, clippy::missing_safety_doc, clippy::too_many_arguments)]

extern crate alloc;

#[path = "../../dllrt.rs"]
#[allow(dead_code)] // its lock
mod dllrt;
mod com;
mod dxbc;
mod effect;
mod load;
mod state;
mod tools;
mod var;

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

// The device's own functions, in d3d11.dll.

#[link(name = "d3d11", kind = "raw-dylib")]
unsafe extern "system" {
    #[link_name = "D3D10CreateDevice"]
    fn create_device(adapter: usize, driver: u32, software: usize, flags: u32, sdk: u32, out: *mut usize) -> i32;
    #[link_name = "D3D10CreateDeviceAndSwapChain"]
    fn create_device_and_swap_chain(adapter: usize, driver: u32, software: usize, flags: u32, sdk: u32, desc: usize, swap: *mut usize, out: *mut usize) -> i32;
}

#[no_mangle]
pub unsafe extern "system" fn D3D10CreateDevice(adapter: usize, driver: u32, software: usize, flags: u32, sdk: u32, out: *mut usize) -> i32 {
    unsafe { create_device(adapter, driver, software, flags, sdk, out) }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10CreateDeviceAndSwapChain(
    adapter: usize,
    driver: u32,
    software: usize,
    flags: u32,
    sdk: u32,
    desc: usize,
    swap: *mut usize,
    out: *mut usize,
) -> i32 {
    unsafe { create_device_and_swap_chain(adapter, driver, software, flags, sdk, desc, swap, out) }
}
