//! The kernel's parsers, compiled for Linux to be tested and fuzzed there.
//!
//! The modules below have the kernel's names, so that `crate::fs::vfs::...`
//! in a kernel file means the same here, and each `#[path]` is the kernel's
//! own file: nothing is copied. What those files need from the rest of the
//! kernel is in shims.rs, as little as makes them compile.
//!
//! run.sh runs it all; see README.md.

// As the kernel's crate root; the kernel's warnings are the kernel build's to give.
#![feature(alloc_error_hook)]
#![allow(dead_code, static_mut_refs, unused_unsafe, unused_imports, clippy::all)]

extern crate alloc;

#[macro_use]
pub mod shims;
mod kernel;

pub use shims::{arch, drivers, gui, mm, net, nt, sched, security, vsh};

pub mod engine;
pub mod images;
pub mod targets;

#[path = "../../../src/arch/usercopy.rs"]
pub mod usercopy;
pub mod gfx;
pub mod fs;
pub mod exec;
pub mod sys;
pub mod task;
pub mod userland;
pub mod hal;
pub mod msi;
/// What a time server answers.
#[path = "../../../src/net/ntp.rs"]
pub mod ntp;
/// The text of RTF documents, for rich edit controls.
#[path = "../../../win32/riched20/src/rtf.rs"]
pub mod rtf;
/// Command lines and batch files, for cmd.exe.
#[path = "../../../win32/cmd/src/lang.rs"]
pub mod cmd_lang;
/// Shortcuts' properties, in shell32.
#[path = "../../../win32/shell32/src/props.rs"]
pub mod props;
#[path = "../../../src/net/mesh_map.rs"]
pub mod mesh_map;
