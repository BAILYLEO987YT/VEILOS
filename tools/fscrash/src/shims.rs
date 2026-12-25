//! What the kernel's src/fs uses from the rest of the kernel.

pub static QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn log(a: std::fmt::Arguments) {
    if !QUIET.load(std::sync::atomic::Ordering::Relaxed) {
        eprintln!("{a}");
    }
}

#[macro_export]
macro_rules! serial_println { ($($a:tt)*) => { $crate::shims::log(format_args!($($a)*)) } }
#[macro_export]
macro_rules! println { ($($a:tt)*) => { $crate::shims::log(format_args!($($a)*)) } }

pub mod drivers {
    pub mod storage {
        pub mod ahci {
            use crate::mm::memory::Virt;
            /// Only so that `AhciTransport` compiles: never made here.
            pub struct HbaPort;
            impl HbaPort {
                pub fn read_sectors(&mut self, _: u64, _: u32, _: u64, _: Virt) -> bool { unreachable!() }
                pub fn write_sectors(&mut self, _: u64, _: u32, _: u64, _: Virt) -> bool { unreachable!() }
                pub fn flush_cache(&mut self, _: Virt) -> bool { unreachable!() }
            }
        }
    }
}
pub mod mm {
    pub mod allocator {
        /// A 4 GB PC's: the block cache at its full size.
        pub fn heap_size() -> usize { 512 << 20 }
    }
    pub mod memory {
        #[derive(Clone, Copy)]
        pub struct Virt;
        impl Virt {
            pub fn as_u64(self) -> u64 { unreachable!() }
        }
        pub fn get_phys_mem_offset() -> Virt { Virt }
        pub struct DmaRegion;
        impl DmaRegion {
            pub fn new(_: usize) -> Option<Self> { None }
            pub fn leak(self) -> (u64, *mut u8) { unreachable!() }
        }
    }
}
pub mod security {
    pub mod policy {
        use std::sync::atomic::{AtomicBool, Ordering};
        pub static PERFORMANCE: AtomicBool = AtomicBool::new(false);
        pub fn performance() -> bool { PERFORMANCE.load(Ordering::Relaxed) }
        pub fn performance_here() -> bool { performance() }
        pub fn any_performance() -> bool { performance() }
    }
    pub mod access {
        pub fn note_renamed(_: &str, _: &str) {}
        pub fn note_deleted(_: &str) {}
        pub const MESH_CACHE: &str = "/var/cache/mesh";
        pub const MESH_SHARED: &str = "/home/shared";
    }
}
pub mod arch {
    pub mod time {
        pub fn now_ms() -> u64 { 0 }
    }
}
pub mod sched {
    pub mod kthread {
        pub const WRITE_THROUGH: u8 = 1;
        pub const WRITE_BACK: u8 = 2;
        pub fn write_policy() -> u8 { 0 }
        pub fn mode_pid() -> u32 { 0 }
    }
}
pub mod net {
    pub mod mesh_sync {
        pub fn noted(_: &str) {}
    }
}
pub mod nt {
    pub mod file {
        pub fn before_rename(_: &str) {}
        pub fn follow_rename(_: &str, _: &str) {}
    }
    // Nobody watches a folder here.
    pub mod watch {
        pub const ADDED: u32 = 1;
        pub const REMOVED: u32 = 2;
        pub const SIZE: u32 = 0x08;
        pub const LAST_WRITE: u32 = 0x10;
        pub fn any() -> bool { false }
        pub fn named(_: u32, _: &str, _: bool) {}
        pub fn modified(_: &str, _: u32) {}
        pub fn renamed(_: &str, _: &str, _: bool) {}
    }
}
pub mod sys {
    pub mod timezone {
        pub fn local_to_utc(s: i64) -> i64 { s }
        pub fn utc_to_local(s: i64) -> i64 { s }
    }
}
pub mod vsh {
    pub mod shell {
        pub struct Clock { pub year: u16, pub month: u8, pub day: u8, pub hour: u8, pub minute: u8, pub second: u8 }
        pub fn wall_clock() -> Clock { Clock { year: 2026, month: 12, day: 22, hour: 12, minute: 0, second: 0 } }
    }
}
pub mod gui {
    pub mod desktop {
        pub enum NotifCategory { Warning }
        pub fn notify(_: NotifCategory, title: &str, body: &str) -> u64 {
            crate::shims::log(format_args!("({title}) {body}"));
            0
        }
    }
}
