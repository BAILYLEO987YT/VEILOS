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
    pub use crate::usercopy;
    pub mod smp {
        pub static CPU_ONLINE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        pub fn cpu_index() -> usize {
            0
        }
        /// KeGetCurrentThread: a number for each test thread.
        pub fn current_thread() -> u64 {
            crate::shims::cpu::THREAD.with(|t| *t)
        }
    }
    pub mod time {
        use std::cell::Cell;
        thread_local!(static NOW: Cell<u64> = const { Cell::new(0) });
        pub fn now_ms() -> u64 {
            NOW.get()
        }
        pub fn delay_ms(ms: u64) {
            NOW.set(NOW.get() + ms);
        }
        pub fn tsc_hz() -> u64 {
            1_000_000_000
        }
        pub fn spin_until(_us: u64, _done: impl Fn() -> bool) {}
    }
}

/// A CPU's IRQL (ntos/ke.rs): each test thread is a CPU of its own.
pub mod cpu {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    thread_local! {
        pub static IRQL: Cell<u8> = const { Cell::new(0) };
        pub static THREAD: u64 = NEXT.fetch_add(1, Ordering::Relaxed);
    }
}
pub fn irql() -> u8 {
    cpu::IRQL.get()
}
pub fn set_irql(l: u8) {
    cpu::IRQL.set(l)
}

pub mod drivers {
    pub mod storage {
        pub mod ahci {
            use crate::mm::memory::PhysOffset;
            /// Never made here: tests use block.rs's RamDisk.
            pub struct HbaPort;
            pub fn link_may_rest(_port: &mut HbaPort, _rest: bool) -> Result<(), String> {
                Ok(())
            }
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
    pub use crate::kernel::{net, touchpad, usb};
}

pub mod net {
    pub mod network {
        pub fn wall_clock_us() -> i64 {
            0
        }
    }
    pub mod mesh_sync {
        pub fn noted(_path: &str) {}
    }
}

pub mod gui {
    pub use crate::kernel::{icon_rules, lnk};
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
    pub mod allocator {
        /// A 4 GB PC's: the block cache at its full size.
        pub fn heap_size() -> usize {
            512 << 20
        }
    }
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
        /// The callers here pass their own buffers.
        pub fn user_ptr_ok(p: u64, len: usize) -> bool {
            p != 0 && len != 0
        }
        pub fn user_ptr_writable(p: u64, len: usize) -> bool {
            user_ptr_ok(p, len)
        }
        /// A 1 GB PC's, for file_cache.rs.
        pub fn total_frame_count() -> usize {
            1 << 18
        }
        /// Frames nobody has: a test takes some away.
        pub static FREE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(1 << 18);
        pub fn free_frame_count() -> usize {
            FREE.load(core::sync::atomic::Ordering::Relaxed)
        }
        pub struct SpareFrame(Box<[u8; 4096]>);
        impl SpareFrame {
            pub fn new(leave: usize) -> Option<Self> {
                use core::sync::atomic::Ordering::Relaxed;
                FREE.fetch_update(Relaxed, Relaxed, |n| (n > leave).then(|| n - 1)).ok()?;
                Some(Self(Box::new([0; 4096])))
            }
            pub fn bytes(&mut self) -> &mut [u8] {
                &mut self.0[..]
            }
        }
        impl Drop for SpareFrame {
            fn drop(&mut self) {
                FREE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            }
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
        pub fn out_ok(p: u64, len: usize) -> bool {
            ptr_ok(p, len)
        }
    }
    pub mod kusd {
        pub fn resync() {}
        pub fn system_time() -> u64 {
            1
        }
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
        /// A wait's pause: another thread's turn, and 1 ms on this one's clock.
        pub fn idle_yield() -> bool {
            crate::arch::time::delay_ms(1);
            std::thread::yield_now();
            true
        }
        pub fn yield_if_slice_used(_ms: u64) {}
        pub fn woke() {}
        pub fn halted(_tsc: u64) {}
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
