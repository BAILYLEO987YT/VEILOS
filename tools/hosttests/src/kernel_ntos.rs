#[path = "../../../src/nt/ntos/inf.rs"]
pub mod inf;
#[path = "../../../src/nt/ntos/ke.rs"]
pub mod ke;

// What ke.rs has from its parent and siblings.
pub type NtStatus = i32;
pub const STATUS_SUCCESS: NtStatus = 0;
pub const STATUS_TIMEOUT: NtStatus = 0x102;
pub fn tracing() -> bool {
    false
}
pub mod ob {
    /// No program's event is tied to a test's.
    pub struct Tied;
    impl Tied {
        pub fn set(&self) {}
        pub fn reset(&self) {}
    }
    pub fn tied_event(_k: *mut u8) -> Option<Tied> {
        None
    }
}
pub mod seh {
    pub fn scan_stack(_rsp: u64, _out: &mut [u64]) -> usize {
        0
    }
    pub fn write_address(w: &mut dyn core::fmt::Write, pc: u64) -> core::fmt::Result {
        write!(w, "{pc:#x}")
    }
}
