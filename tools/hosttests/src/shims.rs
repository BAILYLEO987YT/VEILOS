//! What the kernel files compiled here need from the rest of the kernel.

/// The kernel's log macros: the text is formatted (so a Display that panics
/// is found) and dropped, or printed with HOSTTESTS_LOG set.
#[macro_export]
macro_rules! serial_println {
    ($($t:tt)*) => { $crate::shims::log(format_args!($($t)*)) };
}
#[macro_export]
macro_rules! println {
    ($($t:tt)*) => { $crate::shims::log(format_args!($($t)*)) };
}
#[macro_export]
macro_rules! trace_println {
    ($($t:tt)*) => { $crate::shims::log(format_args!($($t)*)) };
}

pub fn log(a: core::fmt::Arguments) {
    struct Null;
    impl core::fmt::Write for Null {
        fn write_str(&mut self, _: &str) -> core::fmt::Result {
            Ok(())
        }
    }
    static SHOW: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("HOSTTESTS_LOG").is_some());
    if *SHOW {
        std::eprintln!("{a}");
    } else {
        let _ = core::fmt::Write::write_fmt(&mut Null, a);
    }
}

pub mod arch {
    pub mod time {
        use std::cell::Cell;
        thread_local!(static NOW: Cell<u64> = const { Cell::new(0) });
        pub fn now_ms() -> u64 {
            NOW.get()
        }
        pub fn delay_ms(ms: u64) {
            NOW.set(NOW.get() + ms);
        }
    }
}

pub mod drivers {
    pub mod storage {
        pub mod ahci {
            use crate::mm::memory::PhysOffset;
            /// Never made here: tests use block.rs's RamDisk.
            pub struct HbaPort;
            impl HbaPort {
                pub fn read_sectors(&mut self, _lba: u64, _count: u32, _phys: u64, _offset: PhysOffset) -> bool {
                    false
                }
                pub fn write_sectors(&mut self, _lba: u64, _count: u32, _phys: u64, _offset: PhysOffset) -> bool {
                    false
                }
                pub fn flush_cache(&mut self, _offset: PhysOffset) -> bool {
                    false
                }
            }
        }
    }
    pub use crate::kernel::{net, usb};
}

pub mod net {
    pub mod mesh_sync {
        pub fn noted(_path: &str) {}
    }
}

pub mod gui {
    pub mod desktop {
        pub enum NotifCategory {
            Warning,
        }
        pub fn notify(_category: NotifCategory, _title: &str, _text: &str) {}
    }
    pub mod ui_runtime {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
        pub struct DateTime {
            pub year: u16,
            pub month: u8,
            pub day: u8,
            pub hour: u8,
            pub minute: u8,
            pub second: u8,
        }
    }
}

pub mod mm {
    pub mod memory {
        #[derive(Clone, Copy)]
        pub struct PhysOffset;
        impl PhysOffset {
            pub fn as_u64(self) -> u64 {
                0
            }
        }
        pub fn get_phys_mem_offset() -> PhysOffset {
            PhysOffset
        }
        pub struct DmaRegion;
        impl DmaRegion {
            pub fn new(_bytes: usize) -> Option<Self> {
                None
            }
            pub fn leak(self) -> (u64, *mut u8) {
                (0, core::ptr::null_mut())
            }
        }
    }
}

pub mod nt {
    pub mod file {
        pub fn before_rename(_from: &str) {}
        pub fn follow_rename(_from: &str, _to: &str) {}
        /// The callers here pass their own buffers.
        pub fn ptr_ok(p: u64, len: usize) -> bool {
            len == 0 || p != 0
        }
    }
    pub mod kusd {
        pub fn resync() {}
    }
    pub use crate::kernel::{ntos, registry};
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

pub mod sched {
    pub mod kthread {
        pub const WRITE_THROUGH: u8 = 1;
        pub const WRITE_BACK: u8 = 2;
        pub fn write_policy() -> u8 {
            WRITE_THROUGH
        }
        pub fn mode_pid() -> u32 {
            0
        }
    }
}

pub mod security {
    pub use crate::sys::kept;
    pub mod access {
        pub const MESH_SHARED: &str = "/mesh";
        pub const MESH_CACHE: &str = "/var/cache/mesh";
        pub fn note_deleted(_path: &str) {}
        pub fn note_renamed(_from: &str, _to: &str) {}
        pub fn seclog(_what: &str) {}
    }
    pub mod policy {
        pub fn any_performance() -> bool {
            false
        }
        pub fn performance_here() -> bool {
            false
        }
    }
    pub mod users {
        pub enum Action {
            AdminTask,
        }
        pub fn authorize(_action: Action) -> Result<(), &'static str> {
            Ok(())
        }
    }
}

pub mod vsh {
    pub use crate::kernel::vsh_lang;
    pub mod shell {
        use crate::gui::ui_runtime::DateTime;
        /// A fixed time, so that what is written is the same each run.
        pub fn wall_clock() -> DateTime {
            DateTime { year: 2026, month: 12, day: 23, hour: 12, minute: 34, second: 56 }
        }
        pub fn rtc_now() -> DateTime {
            wall_clock()
        }
        pub fn write_rtc(_t: &DateTime) {}
    }
}
