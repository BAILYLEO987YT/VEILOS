//! VEILOS `msi.dll`: Windows Installer (WIN32_DESIGN.md). A package (.msi) is
//! a database in an OLE compound file (cfb.rs, table.rs), with the files in
//! cabinets (cab.rs; mszip.rs, lzx.rs) and what's to be done with them as
//! tables: features made of components, folders, registry values, shortcuts,
//! and the order of the actions that install them (engine.rs, actions.rs).
//! What it did is undone if something fails (session.rs), and kept in the
//! registry so that it can be taken away again (products.rs). msiexec.exe
//! (msiexec.c) hands its command line to run.rs.

#![no_std]

extern crate alloc;

#[path = "../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;
mod actions;
mod api;
mod cab;
mod cfb;
mod custom;
mod engine;
mod expr;
mod huffman;
mod lzx;
mod mszip;
mod products;
mod run;
mod search;
mod session;
mod sql;
mod table;
mod ui;
mod win;

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

/// msiexec.exe's work: do what this command line says.
#[no_mangle]
pub unsafe extern "system" fn VeilMsiExec(line: *const u16) -> u32 {
    run::command_line(&unsafe { win::from_ptr(line) })
}
