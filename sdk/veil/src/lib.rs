//! Native VEILOS apps in Rust (NATIVE_ABI_DESIGN.md).
//!
//! A native app is `#![no_std]` + `alloc`: Rust's `std` for the Windows
//! target calls kernel32, which a native process doesn't have. This crate
//! gives it what it needs instead:
//!
//! - safe wrappers over every function in `veil.dll` ([`console`], [`fs`],
//!   [`mem`], [`process`], [`sys`], [`thread`], [`sync`], [`hw`] for the
//!   hardware view and placement, [`mode`] for Security/Performance Mode
//!   and its switches, [`ability`] for giving abilities up, [`ring`] for
//!   many requests in one system call or none, [`cell`] for running part
//!   of the app as a process with fewer abilities, [`net`] for sockets,
//!   [`crew`] for running work on every CPU, [`ui`] for windows, [`draw`]
//!   for shapes and text in a canvas, [`clipboard`], and [`sound`]);
//! - with the default `runtime` feature, a heap allocator (so `alloc`'s
//!   `Vec`, `String` and `Box` work) and a panic handler that prints the
//!   panic and ends the app;
//! - [`main!`], which defines the app's entry point.
//!
//! ```ignore
//! #![no_std]
//! #![no_main]
//! veil::main!(main);
//! fn main() -> i32 {
//!     veil::println!("hello from a native app");
//!     0
//! }
//! ```
//!
//! Build for `x86_64-pc-windows-msvc` with `-Z build-std=core,alloc`, link
//! with `/ENTRY:veil_start /NODEFAULTLIB`, then run `veilpack pack` on the
//! result to make it a native app. `sdk/README.md` has the details.

#![no_std]

extern crate alloc;

pub use veil_abi as abi;
use veil_abi::{status, Handle, Status};

pub mod draw;
#[cfg(feature = "runtime")]
mod runtime;
pub mod sound;

/// The functions `veil.dll` exports (`veil.h` declares the same ones for C).
pub mod ffi {
    use veil_abi::{Bytes, CanvasInfo, CellChannel, CellInfo, CellSpec, CrewGroup, CrewSpec, FileEntry, FileInfo, Handle, HwDevice, Image, MemStats, MeshJob, MeshResult, MeshSink, ModeEvent, ModeInfo, NetAddr, NetInfo, NetPoll, PlaceRequest, Placement, RingInfo, RingSpec, SelfCheck, SoundClip, SoundInfo, SoundSpec, Status, Topology, UiEvent, Value, WindowSpec};

    /// `uint32_t entry(void *arg, uint32_t worker)`.
    pub type ThreadFn = unsafe extern "C" fn(*mut u8, u32) -> u32;
    /// `void body(void *ctx, uint64_t begin, uint64_t end)`.
    pub type RangeFn = unsafe extern "C" fn(*mut u8, u64, u64);
    /// `void task(void *ctx)`.
    pub type TaskFn = unsafe extern "C" fn(*mut u8);
    /// `int32_t kernel(const uint8_t *input, uint64_t len, VeilMeshSink *sink)`.
    pub type MeshKernelFn = unsafe extern "C" fn(*const u8, u64, *mut MeshSink) -> i32;
    /// `void done(void *ctx, uint64_t index, int32_t code, const uint8_t
    /// *output, uint64_t len, uint32_t remote)`.
    pub type MeshDoneFn = unsafe extern "C" fn(*mut u8, u64, i32, *const u8, u64, u32);

    #[link(name = "veil", kind = "raw-dylib")]
    unsafe extern "C" {
        pub fn veil_exit(code: i32) -> Status;
        pub fn veil_mem_alloc(size: u64, protect: u32, out: *mut *mut u8) -> Status;
        pub fn veil_mem_free(base: *mut u8) -> Status;
        pub fn veil_mem_protect(base: *mut u8, size: u64, protect: u32) -> Status;
        pub fn veil_mem_seal(base: *mut u8, size: u64) -> Status;
        pub fn veil_mem_stats(out: *mut MemStats) -> Status;
        pub fn veil_file_open(path: *const u8, path_len: u64, flags: u32, out: *mut Handle) -> Status;
        pub fn veil_file_read(file: Handle, offset: u64, buf: *mut u8, len: u64, done: *mut u64) -> Status;
        pub fn veil_file_write(file: Handle, offset: u64, buf: *const u8, len: u64, done: *mut u64) -> Status;
        pub fn veil_file_close(file: Handle) -> Status;
        pub fn veil_file_stat(path: *const u8, path_len: u64, info: *mut FileInfo) -> Status;
        pub fn veil_file_sync(file: Handle) -> Status;
        pub fn veil_file_scratch(path: *const u8, path_len: u64) -> Status;
        pub fn veil_file_list(path: *const u8, path_len: u64, first: u64, out: *mut FileEntry, max: u64) -> Status;
        pub fn veil_ability_drop(abilities: u64) -> Status;
        pub fn veil_self_check(out: *mut SelfCheck) -> Status;
        pub fn veil_ring_create(spec: *const RingSpec, out: *mut RingInfo) -> Status;
        pub fn veil_ring_enter(ring: Handle, min_complete: u32, timeout_ms: u64) -> Status;
        pub fn veil_ring_destroy(ring: Handle) -> Status;
        pub fn veil_cell_start(spec: *const CellSpec, out: *mut CellInfo) -> Status;
        pub fn veil_cell_wait(cell: Handle, timeout_ms: u64, code: *mut i32) -> Status;
        pub fn veil_cell_close(cell: Handle) -> Status;
        pub fn veil_cell_send(channel: *mut CellChannel, tag: u32, data: *const u8, len: u64, timeout_ms: u64) -> Status;
        pub fn veil_cell_recv(channel: *mut CellChannel, tag: *mut u32, buf: *mut u8, cap: u64, len: *mut u64, timeout_ms: u64) -> Status;
        pub fn veil_net_open(kind: u32, out: *mut Handle) -> Status;
        pub fn veil_net_bind(sock: Handle, addr: *const NetAddr) -> Status;
        pub fn veil_net_connect(sock: Handle, addr: *const NetAddr, timeout_ms: u64) -> Status;
        pub fn veil_net_listen(sock: Handle, backlog: u32) -> Status;
        pub fn veil_net_accept(sock: Handle, timeout_ms: u64, out: *mut Handle, peer: *mut NetAddr) -> Status;
        pub fn veil_net_send(sock: Handle, data: *const u8, len: u64, timeout_ms: u64) -> Status;
        pub fn veil_net_send_to(sock: Handle, data: *const u8, len: u64, to: *const NetAddr) -> Status;
        pub fn veil_net_recv(sock: Handle, buf: *mut u8, cap: u64, timeout_ms: u64, from: *mut NetAddr) -> Status;
        pub fn veil_net_shutdown(sock: Handle, how: u32) -> Status;
        pub fn veil_net_close(sock: Handle) -> Status;
        pub fn veil_net_address(sock: Handle, which: u32, out: *mut NetAddr) -> Status;
        pub fn veil_net_resolve(name: *const u8, name_len: u64, out: *mut NetAddr, max: u32) -> Status;
        pub fn veil_net_poll(list: *mut NetPoll, count: u32, timeout_ms: u64) -> Status;
        pub fn veil_net_info(out: *mut NetInfo) -> Status;
        pub fn veil_console_write(text: *const u8, len: u64) -> Status;
        pub fn veil_thread_start(entry: ThreadFn, arg: *mut u8, cpu: u32, out: *mut Handle) -> Status;
        pub fn veil_thread_exit(code: u32) -> Status;
        pub fn veil_thread_join(thread: Handle, timeout_ms: u64, code: *mut u32) -> Status;
        pub fn veil_thread_detach(thread: Handle) -> Status;
        pub fn veil_thread_cpu() -> Status;
        pub fn veil_thread_yield() -> Status;
        pub fn veil_crew_create(spec: *const CrewSpec, out: *mut Handle) -> Status;
        pub fn veil_crew_destroy(crew: Handle) -> Status;
        pub fn veil_wait(addr: *const u32, expected: u32, timeout_ms: u64) -> Status;
        pub fn veil_wake(addr: *const u32, count: u32) -> Status;
        pub fn veil_sys_version(out: *mut u32) -> Status;
        pub fn veil_sys_has(number: u64) -> Status;
        pub fn veil_sys_topology(out: *mut Topology) -> Status;
        pub fn veil_sys_clock(ns: *mut u64) -> Status;
        pub fn veil_hw_list(hw_class: u32, out: *mut HwDevice, capacity: u64, count: *mut u64) -> Status;
        pub fn veil_hw_place(request: *const PlaceRequest, granted: *mut Placement) -> Status;
        pub fn veil_hw_placement(hw_class: u32, out: *mut Placement) -> Status;
        pub fn veil_mode_get(out: *mut ModeInfo) -> Status;
        pub fn veil_mode_next_event(out: *mut ModeEvent, timeout_ms: u64) -> Status;
        pub fn veil_mode_ready() -> Status;
        pub fn veil_crew_for_each(count: u64, grain: u64, body: RangeFn, ctx: *mut u8);
        pub fn veil_crew_spawn(group: *mut CrewGroup, task: TaskFn, ctx: *mut u8);
        pub fn veil_crew_wait(group: *mut CrewGroup);
        pub fn veil_crew_workers() -> u32;
        pub fn veil_crew_shutdown() -> Status;
        pub fn veil_crew_for_each_mesh(export: *const u8, export_len: u64, kernel: MeshKernelFn, pieces: *const Bytes, count: u64, done: MeshDoneFn, ctx: *mut u8) -> Status;
        pub fn veil_mesh_submit(job: *const MeshJob, out: *mut Handle) -> Status;
        pub fn veil_mesh_wait(job: Handle, timeout_ms: u64, result: *mut MeshResult) -> Status;
        pub fn veil_mesh_read(job: Handle, buf: *mut u8, len: u64) -> Status;
        pub fn veil_mesh_close(job: Handle) -> Status;
        pub fn veil_mesh_output(data: *const u8, len: u64) -> Status;
        pub fn veil_mesh_prepare(timeout_ms: u64, ready: *mut u32) -> Status;
        pub fn veil_ui_open(spec: *const WindowSpec, out: *mut Handle) -> Status;
        pub fn veil_ui_close(window: Handle) -> Status;
        pub fn veil_ui_set(window: Handle, name: *const u8, name_len: u64, value: *const Value) -> Status;
        pub fn veil_ui_next_event(window: Handle, event: *mut UiEvent, timeout_ms: u64) -> Status;
        pub fn veil_ui_reload(window: Handle) -> Status;
        pub fn veil_ui_canvas_info(window: Handle, id: *const u8, id_len: u64, info: *mut CanvasInfo) -> Status;
        pub fn veil_ui_canvas_present(window: Handle, id: *const u8, id_len: u64, image: *const Image) -> Status;
        pub fn veil_ui_field_set(window: Handle, id: *const u8, id_len: u64, text: *const u8, text_len: u64) -> Status;
        pub fn veil_clipboard_get(buf: *mut u8, cap: u64, len: *mut u64) -> Status;
        pub fn veil_clipboard_set(text: *const u8, len: u64) -> Status;
        pub fn veil_sound_open(spec: *const SoundSpec, out: *mut Handle) -> Status;
        pub fn veil_sound_write(stream: Handle, data: *const u8, len: u64, timeout_ms: u64, done: *mut u64) -> Status;
        pub fn veil_sound_info(stream: Handle, out: *mut SoundInfo) -> Status;
        pub fn veil_sound_control(stream: Handle, what: u32, value: u64) -> Status;
        pub fn veil_sound_close(stream: Handle) -> Status;
        pub fn veil_voice_play(clip: *const SoundClip, left: u32, right: u32, flags: u32) -> Status;
        pub fn veil_voice_stop(voice: u64);
        pub fn veil_voice_forget(samples: *const u8);
        pub fn veil_voice_volume(voice: u64, left: u32, right: u32);
        pub fn veil_voice_playing(voice: u64) -> u32;
        /// The stack probe compilers call for frames of 4 KiB or more
        /// (declared so the import is there; never called from Rust code).
        pub fn __chkstk();
    }
}

/// The marker MSVC-style compilers reference when a program uses floating
/// point, normally defined by the C runtime a native app doesn't have.
#[no_mangle]
#[used]
static _fltused: i32 = 0;

// =====================================================================
// -----| errors |-----
// =====================================================================

/// A call's error: one of `veil_abi::status`, always negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub Status);

impl Error {
    /// The status constant's name, e.g. `VEIL_DENIED`.
    pub fn name(&self) -> &'static str {
        status::name(self.0)
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({})", self.name(), self.0)
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// A status as a result: the value itself when 0 or more.
fn check(s: Status) -> Result<u64> {
    if s < 0 { Err(Error(s)) } else { Ok(s as u64) }
}

// =====================================================================
// -----| the app's entry point |-----
// =====================================================================

/// Defines the app's entry point, `veil_start` (link with
/// `/ENTRY:veil_start`): it calls `$main`, a `fn() -> i32`, and ends the app
/// with what it returns.
#[macro_export]
macro_rules! main {
    ($main:path) => {
        #[no_mangle]
        pub extern "C" fn veil_start() -> ! {
            let code: i32 = $main();
            $crate::process::exit(code)
        }
    };
}

// =====================================================================
// -----| the calls |-----
// =====================================================================

pub mod process {
    /// Ends the app with `code`.
    pub fn exit(code: i32) -> ! {
        unsafe { super::ffi::veil_exit(code) };
        // A kernel without the native personality answers instead of ending
        // the process; there is nothing sensible left to run.
        loop {
            core::hint::spin_loop();
        }
    }
}

pub mod sys {
    use super::{check, Result};

    /// The kernel's ABI version: major << 16 | minor.
    pub fn version() -> Result<u32> {
        let mut v = 0u32;
        check(unsafe { super::ffi::veil_sys_version(&mut v) })?;
        Ok(v)
    }

    /// Whether the kernel does call `number` (a `veil::abi::call` value).
    pub fn has(number: u64) -> bool {
        matches!(check(unsafe { super::ffi::veil_sys_has(number) }), Ok(1))
    }

    /// Nanoseconds since the machine started (only goes forward).
    pub fn clock_ns() -> u64 {
        let mut ns = 0u64;
        let _ = check(unsafe { super::ffi::veil_sys_clock(&mut ns) });
        ns
    }

    /// Milliseconds since the machine started.
    pub fn now_ms() -> u64 {
        clock_ns() / 1_000_000
    }

    /// The CPUs, and which the app may pin threads to.
    pub fn topology() -> Result<veil_abi::Topology> {
        let mut t = veil_abi::Topology::default();
        check(unsafe { super::ffi::veil_sys_topology(&mut t) })?;
        Ok(t)
    }
}

pub mod hw {
    //! The hardware behind the logical devices (NATIVE_ABI_DESIGN.md §9):
    //! what it is ([`list`], with the `hw.inspect` ability) and where the
    //! app runs ([`place`], [`placement`]).
    use super::{check, Result};
    use alloc::vec::Vec;
    use veil_abi::{hw_class, HwDevice, PlaceRequest, Placement};

    /// Every CPU, with its kind (performance or efficiency core), SMT and
    /// cache siblings, clock and features.
    pub fn cpus() -> Result<Vec<HwDevice>> {
        list(hw_class::CPU)
    }

    /// Every device of `class`.
    pub fn list(class: u32) -> Result<Vec<HwDevice>> {
        let mut count = 0u64;
        check(unsafe { super::ffi::veil_hw_list(class, core::ptr::null_mut(), 0, &mut count) }).or_else(|e| {
            if e.0 == veil_abi::status::TOO_SMALL { Ok(0) } else { Err(e) }
        })?;
        let mut out = alloc::vec![HwDevice::default(); count as usize];
        if out.is_empty() {
            return Ok(out);
        }
        let mut written = 0u64;
        check(unsafe { super::ffi::veil_hw_list(class, out.as_mut_ptr(), out.len() as u64, &mut written) })?;
        out.truncate(written as usize);
        Ok(out)
    }

    /// Asks to run where `request` says; the set granted (the user's
    /// APP_PLACEMENT may make it different).
    pub fn place(request: &PlaceRequest) -> Result<Placement> {
        let mut granted = Placement::default();
        check(unsafe { super::ffi::veil_hw_place(request, &mut granted) })?;
        Ok(granted)
    }

    /// Where the app runs now.
    pub fn placement() -> Result<Placement> {
        let mut p = Placement::default();
        check(unsafe { super::ffi::veil_hw_placement(hw_class::CPU, &mut p) })?;
        Ok(p)
    }
}

pub mod ability {
    //! The app's abilities (NATIVE_ABI_DESIGN.md §7, §10).
    use super::{check, Result};
    pub use veil_abi::ability::*;

    /// Gives up `abilities` (`veil::abi::ability` bits) for good, in both
    /// modes: for example `FILES_READ | FILES_WRITE` once its files are
    /// loaded. Needs the `sec.drop` grant (which can drop itself).
    pub fn drop(abilities: u64) -> Result<()> {
        check(unsafe { super::ffi::veil_ability_drop(abilities) }).map(|_| ())
    }

    pub use veil_abi::{self_check, SelfCheck};

    /// Asks the kernel whether the app is the package it was installed
    /// from: `result` is `self_check::INTACT`, `CHANGED` or
    /// `NOT_INSTALLED`. An app that keeps secrets refuses them unless it is
    /// INTACT. Needs the `sec.self_check` grant.
    pub fn self_check() -> Result<SelfCheck> {
        let mut s = SelfCheck { size: core::mem::size_of::<SelfCheck>() as u32, ..SelfCheck::default() };
        check(unsafe { super::ffi::veil_self_check(&mut s) })?;
        Ok(s)
    }
}

pub mod ring {
    //! A submission and completion ring shared with the kernel (the
    //! `perf.rings` grant, NATIVE_ABI_DESIGN.md §10): many requests (file
    //! reads and writes, window updates, wake-ups) for one system call, or,
    //! with a poller, none. Only in Performance Mode: in Security Mode the
    //! ring is suspended and [`Ring::enter`] fails with DENIED.
    //!
    //! ```ignore
    //! let mut r = veil::ring::Ring::new(64, false)?;
    //! r.push(RingEntry { op: ring_op::FILE_READ, handle: f.handle(), addr: buf.as_mut_ptr() as u64, len: 4096, user_data: 1, ..Default::default() });
    //! r.submit_and_wait(1, u64::MAX)?;
    //! let done = r.pop().unwrap(); // done.result: bytes read, or an error
    //! ```
    use super::{check, Result};
    use core::sync::atomic::{fence, Ordering};
    pub use veil_abi::{ring_flags, ring_op, ring_spec, RingCompletion, RingEntry, RingHeader, RingInfo, RingSpec};

    /// A ring, destroyed when dropped. One thread adds entries and reads
    /// completions (`&mut self`).
    pub struct Ring {
        info: RingInfo,
        /// The next entry's index (what `sq_tail` becomes on submit).
        tail: u32,
    }

    impl Ring {
        /// `entries` (a power of two up to 4096) entries and twice as many
        /// completions; `poll`: a kernel thread takes entries as they come.
        pub fn new(entries: u32, poll: bool) -> Result<Ring> {
            let spec = RingSpec { entries, flags: if poll { ring_spec::POLL } else { 0 }, ..RingSpec::default() };
            Self::with_spec(&spec)
        }

        pub fn with_spec(spec: &RingSpec) -> Result<Ring> {
            let mut info = RingInfo::default();
            check(unsafe { super::ffi::veil_ring_create(spec, &mut info) })?;
            Ok(Ring { info, tail: 0 })
        }

        /// Where it is, how big, and whether it is polled.
        pub fn info(&self) -> &RingInfo {
            &self.info
        }

        pub fn header(&self) -> &RingHeader {
            unsafe { &*(self.info.header as *const RingHeader) }
        }

        /// A kernel thread polls it (it may be asleep: see `submit`).
        pub fn polled(&self) -> bool {
            self.header().flags.load(Ordering::Acquire) & ring_flags::POLLING != 0
        }

        /// Adds `e` (not yet seen by the kernel: see [`Ring::submit`]).
        /// False if the ring is full.
        pub fn push(&mut self, e: RingEntry) -> bool {
            let head = self.header().sq_head.load(Ordering::Acquire);
            if self.tail.wrapping_sub(head) >= self.info.entries {
                return false;
            }
            let slot = (self.tail & (self.info.entries - 1)) as u64;
            unsafe { core::ptr::write_volatile((self.info.entries_at as *mut RingEntry).add(slot as usize), e) };
            self.tail = self.tail.wrapping_add(1);
            true
        }

        /// Gives the kernel what was pushed. Without a poller this runs it
        /// (one system call); with one, it costs none unless the poller
        /// sleeps. The entries this call ran.
        pub fn submit(&mut self) -> Result<u32> {
            self.publish();
            if self.polled() && self.header().flags.load(Ordering::Acquire) & ring_flags::NEED_WAKEUP == 0 {
                return Ok(0);
            }
            self.enter(0, 0)
        }

        /// `submit`, then wait up to `timeout_ms` until `min` completions
        /// are there to read.
        pub fn submit_and_wait(&mut self, min: u32, timeout_ms: u64) -> Result<u32> {
            self.publish();
            self.enter(min, timeout_ms)
        }

        /// veil_ring_enter: run (or wake the poller for) what was
        /// submitted, then wait for `min` completions.
        pub fn enter(&self, min: u32, timeout_ms: u64) -> Result<u32> {
            check(unsafe { super::ffi::veil_ring_enter(self.info.handle, min, timeout_ms) }).map(|n| n as u32)
        }

        fn publish(&mut self) {
            self.header().sq_tail.store(self.tail, Ordering::Release);
            // Before reading the poller's NEED_WAKEUP: see ring_flags.
            fence(Ordering::SeqCst);
        }

        /// Completions there to read.
        pub fn ready(&self) -> u32 {
            let h = self.header();
            h.cq_tail.load(Ordering::Acquire).wrapping_sub(h.cq_head.load(Ordering::Relaxed))
        }

        /// The next completion, if there is one.
        pub fn pop(&mut self) -> Option<RingCompletion> {
            let h = self.header();
            let head = h.cq_head.load(Ordering::Relaxed);
            if h.cq_tail.load(Ordering::Acquire) == head {
                return None;
            }
            let slot = (head & (self.info.completions - 1)) as usize;
            let c = unsafe { core::ptr::read_volatile((self.info.completions_at as *const RingCompletion).add(slot)) };
            h.cq_head.store(head.wrapping_add(1), Ordering::Release);
            Some(c)
        }
    }

    impl Drop for Ring {
        fn drop(&mut self) {
            unsafe { super::ffi::veil_ring_destroy(self.info.handle) };
        }
    }
}

pub mod cell {
    //! Cells (the `sec.cells` grant, NATIVE_ABI_DESIGN.md §10): part of the
    //! app (a file parser, a plugin) run as a process of its own with fewer
    //! abilities, or none, so a bug in it reaches only what it may do. The
    //! cell is a function of the app's exe, made with [`cell!`](crate::cell!);
    //! the app starts it with [`Cell::start`] and they exchange messages
    //! (a tag and bytes) over a [`Channel`].
    //!
    //! ```ignore
    //! fn parser(ch: &mut veil::cell::Channel, _start: &veil::abi::CellStart) -> i32 {
    //!     let mut buf = vec![0u8; 4096];
    //!     while let Ok((tag, n)) = ch.recv(&mut buf, veil::abi::WAIT_FOREVER) {
    //!         let _ = ch.send(tag, &parse(&buf[..n]), veil::abi::WAIT_FOREVER);
    //!     }
    //!     0
    //! }
    //! veil::cell!(parser_cell(parser));
    //!
    //! let mut c = veil::cell::Cell::start("parser_cell", 0, 0)?; // no abilities
    //! c.channel().send(1, file_bytes, veil::abi::WAIT_FOREVER)?;
    //! let (tag, n) = c.channel().recv(&mut out, 5000)?; // checked as a stranger's
    //! ```
    use super::{check, Result};
    pub use veil_abi::{cell, cell_side, CellChannel, CellInfo, CellSpec, CellStart};

    /// One end of a cell's channel. One thread sends and one receives at a
    /// time (`&mut self`).
    pub struct Channel(CellChannel);

    impl Channel {
        /// The cell's end, from what its function was given.
        pub fn from_start(start: &CellStart) -> Channel {
            Channel(start.channel)
        }

        /// The largest message it takes.
        pub fn message_max(&self) -> usize {
            cell::message_max(self.0.pipe_size) as usize
        }

        /// Sends `data` with `tag`, waiting up to `timeout_ms` for room.
        /// GONE once the cell has ended.
        pub fn send(&mut self, tag: u32, data: &[u8], timeout_ms: u64) -> Result<()> {
            check(unsafe { super::ffi::veil_cell_send(&mut self.0, tag, data.as_ptr(), data.len() as u64, timeout_ms) }).map(|_| ())
        }

        /// The next message into `buf`, waiting up to `timeout_ms`: its tag
        /// and length. TOO_SMALL (the message stays) if `buf` is too small;
        /// GONE once the cell has ended and all it sent is read; BROKEN if
        /// the other side wrote something impossible.
        pub fn recv(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<(u32, usize)> {
            let (mut tag, mut len) = (0u32, 0u64);
            check(unsafe { super::ffi::veil_cell_recv(&mut self.0, &mut tag, buf.as_mut_ptr(), buf.len() as u64, &mut len, timeout_ms) })?;
            Ok((tag, len as usize))
        }

        /// The next message, however long (up to the largest a message
        /// can be).
        pub fn recv_vec(&mut self, timeout_ms: u64) -> Result<(u32, alloc::vec::Vec<u8>)> {
            let mut buf = alloc::vec![0u8; 4096];
            loop {
                let (mut tag, mut len) = (0u32, 0u64);
                let s = unsafe { super::ffi::veil_cell_recv(&mut self.0, &mut tag, buf.as_mut_ptr(), buf.len() as u64, &mut len, timeout_ms) };
                if s == veil_abi::status::TOO_SMALL && len as usize > buf.len() && len as usize <= self.message_max() {
                    buf.resize(len as usize, 0);
                    continue;
                }
                check(s)?;
                buf.truncate(len as usize);
                return Ok((tag, buf));
            }
        }
    }

    /// A cell the app started: closed (ended if it still runs) when
    /// dropped.
    pub struct Cell {
        info: CellInfo,
        channel: Channel,
    }

    impl Cell {
        /// Starts the cell `export` (made with [`cell!`](crate::cell!)) with
        /// `abilities` (VEIL_ABILITY_* bits, each in force for the app; 0
        /// for none) and `arg`.
        pub fn start(export: &str, abilities: u64, arg: u64) -> Result<Cell> {
            let spec = CellSpec { export: export.as_ptr() as u64, export_len: export.len() as u64, abilities, arg, ..CellSpec::default() };
            Self::with_spec(&spec)
        }

        pub fn with_spec(spec: &CellSpec) -> Result<Cell> {
            let mut info = CellInfo { size: core::mem::size_of::<CellInfo>() as u32, ..CellInfo::default() };
            check(unsafe { super::ffi::veil_cell_start(spec, &mut info) })?;
            Ok(Cell { channel: Channel(info.channel), info })
        }

        pub fn pid(&self) -> u32 {
            self.info.pid
        }

        /// The app's end of the channel.
        pub fn channel(&mut self) -> &mut Channel {
            &mut self.channel
        }

        /// Waits up to `timeout_ms` for the cell to end: its exit code.
        pub fn wait(&self, timeout_ms: u64) -> Result<i32> {
            let mut code = 0i32;
            check(unsafe { super::ffi::veil_cell_wait(self.info.handle, timeout_ms, &mut code) })?;
            Ok(code)
        }

        /// Ends it now (what dropping it does), reporting an error.
        pub fn close(self) -> Result<()> {
            let h = self.info.handle;
            core::mem::forget(self);
            check(unsafe { super::ffi::veil_cell_close(h) }).map(|_| ())
        }
    }

    impl Drop for Cell {
        fn drop(&mut self) {
            unsafe { super::ffi::veil_cell_close(self.info.handle) };
        }
    }

    /// # Safety
    /// `start` is what the kernel gave the cell (the caller is [`cell!`](crate::cell!)).
    pub unsafe fn run(start: *mut CellStart, f: fn(&mut Channel, &CellStart) -> i32) -> i32 {
        if start.is_null() {
            return veil_abi::status::BAD_POINTER as i32;
        }
        let start = unsafe { &*start };
        let mut ch = Channel::from_start(start);
        f(&mut ch, start)
    }
}

/// Defines a cell: `$export`, an export of the exe running
/// `$f: fn(&mut cell::Channel, &CellStart) -> i32`, for
/// [`cell::Cell::start`]`("$export", ...)`. What `$f` returns ends the cell.
#[macro_export]
macro_rules! cell {
    ($export:ident($f:path) $(;)?) => {
        #[no_mangle]
        pub unsafe extern "C" fn $export(start: *mut $crate::abi::CellStart) -> i32 {
            unsafe { $crate::cell::run(start, $f) }
        }
        const _: () = {
            const TEXT: &str = concat!(" /EXPORT:", stringify!($export), " ");
            #[link_section = ".drectve"]
            #[used]
            static DIRECTIVE: [u8; TEXT.len()] = $crate::mesh::directive::<{ TEXT.len() }>(TEXT);
        };
    };
}

pub mod mode {
    //! The app's mode (NATIVE_ABI_DESIGN.md §10): Security or Performance,
    //! the system's or one the user holds it in, and the switch protocol.
    //! When its mode is about to change the app gets a
    //! [`veil_abi::mode_event::CHANGING`] event (here and as a
    //! `VEIL_UI_EVENT_MODE` event in each of its windows) with a deadline;
    //! it gets ready (stops using what the other mode won't allow) and
    //! calls [`ready`]. At the deadline the switch happens anyway, and
    //! [`veil_abi::mode_event::CHANGED`] says how it went.
    use super::{check, Result};
    use veil_abi::{ModeEvent, ModeInfo};

    /// The app's mode, the system's, whether it follows the system, its
    /// abilities now, and any switch under way.
    pub fn get() -> Result<ModeInfo> {
        let mut m = ModeInfo::default();
        check(unsafe { super::ffi::veil_mode_get(&mut m) })?;
        Ok(m)
    }

    /// Is the app in Performance Mode now?
    pub fn performance() -> Result<bool> {
        Ok(get()?.mode == veil_abi::mode::PERFORMANCE)
    }

    /// The next mode event, waiting up to `timeout_ms` (0: don't wait;
    /// `u64::MAX`: no limit). Err TIMEOUT if none came.
    pub fn next_event(timeout_ms: u64) -> Result<ModeEvent> {
        let mut e = ModeEvent::default();
        check(unsafe { super::ffi::veil_mode_next_event(&mut e, timeout_ms) })?;
        Ok(e)
    }

    /// Ready for the switch under way: it happens now. Err NOT_FOUND if
    /// none is.
    pub fn ready() -> Result<()> {
        check(unsafe { super::ffi::veil_mode_ready() }).map(|_| ())
    }
}

pub mod thread {
    //! Threads. Most apps want [`crate::crew`] instead: one worker per CPU,
    //! with the work shared out in user mode.
    use super::{check, Handle, Result};
    use alloc::boxed::Box;

    /// A running thread; join it to get what it returned. Dropping it
    /// detaches it (it runs on).
    #[derive(Debug)]
    pub struct JoinHandle(Handle);

    unsafe extern "C" fn trampoline<F: FnOnce() -> u32 + Send + 'static>(arg: *mut u8, _worker: u32) -> u32 {
        let f = unsafe { Box::from_raw(arg as *mut F) };
        f()
    }

    /// Starts a thread running `f` on any CPU (`cpu` None) or pinned to
    /// CPU `cpu` (needs the crew ability; CPU 0 also crew.all_cpus).
    pub fn spawn_on<F: FnOnce() -> u32 + Send + 'static>(cpu: Option<u32>, f: F) -> Result<JoinHandle> {
        let arg = Box::into_raw(Box::new(f)) as *mut u8;
        let mut h: Handle = 0;
        let r = check(unsafe { super::ffi::veil_thread_start(trampoline::<F>, arg, cpu.unwrap_or(veil_abi::CPU_ANY), &mut h) });
        if let Err(e) = r {
            // Never started: the closure is still ours to drop.
            drop(unsafe { Box::from_raw(arg as *mut F) });
            return Err(e);
        }
        Ok(JoinHandle(h))
    }

    /// Starts a thread running `f` on any CPU.
    pub fn spawn<F: FnOnce() -> u32 + Send + 'static>(f: F) -> Result<JoinHandle> {
        spawn_on(None, f)
    }

    impl JoinHandle {
        /// Waits for the thread to end; what it returned.
        pub fn join(self) -> Result<u32> {
            let mut code = 0u32;
            let h = self.0;
            core::mem::forget(self);
            check(unsafe { super::ffi::veil_thread_join(h, veil_abi::WAIT_FOREVER, &mut code) })?;
            Ok(code)
        }
    }

    impl Drop for JoinHandle {
        fn drop(&mut self) {
            unsafe { super::ffi::veil_thread_detach(self.0) };
        }
    }

    /// The CPU the calling thread runs on.
    pub fn cpu() -> u32 {
        unsafe { super::ffi::veil_thread_cpu() as u32 }
    }

    /// Lets another thread on this CPU run.
    pub fn yield_now() {
        unsafe { super::ffi::veil_thread_yield() };
    }

    /// Ends the calling thread with `code`.
    pub fn exit(code: u32) -> ! {
        unsafe { super::ffi::veil_thread_exit(code) };
        loop {
            core::hint::spin_loop();
        }
    }
}

pub mod sync {
    //! Sleeping until woken on an address, and a lock built on it.
    use core::cell::UnsafeCell;
    use core::sync::atomic::{AtomicU32, Ordering};

    /// Sleeps while `word` holds `expected`, until [`wake`] or
    /// `timeout_ms` (None: no limit). Can return for no reason: check again.
    /// False if the time ran out.
    pub fn wait(word: &AtomicU32, expected: u32, timeout_ms: Option<u64>) -> bool {
        let s = unsafe { super::ffi::veil_wait(word.as_ptr(), expected, timeout_ms.unwrap_or(veil_abi::WAIT_FOREVER)) };
        s != veil_abi::status::TIMEOUT
    }

    /// Wakes up to `count` threads waiting on `word`; how many it woke.
    pub fn wake(word: &AtomicU32, count: u32) -> u32 {
        let s = unsafe { super::ffi::veil_wake(word.as_ptr(), count) };
        if s < 0 { 0 } else { s as u32 }
    }

    /// A mutual-exclusion lock whose waiters sleep (a holder can lose its
    /// CPU for a whole time slice; spinning would waste it).
    pub struct Mutex<T> {
        state: AtomicU32, // 0 free, 1 held, 2 held with sleepers
        value: UnsafeCell<T>,
    }

    unsafe impl<T: Send> Send for Mutex<T> {}
    unsafe impl<T: Send> Sync for Mutex<T> {}

    pub struct MutexGuard<'a, T> {
        m: &'a Mutex<T>,
    }

    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Self {
            Mutex { state: AtomicU32::new(0), value: UnsafeCell::new(value) }
        }

        pub fn lock(&self) -> MutexGuard<'_, T> {
            raw_lock(&self.state);
            MutexGuard { m: self }
        }
    }

    pub(crate) fn raw_lock(state: &AtomicU32) {
        for _ in 0..100 {
            if state.compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                return;
            }
            core::hint::spin_loop();
        }
        while state.swap(2, Ordering::Acquire) != 0 {
            wait(state, 2, None);
        }
    }

    pub(crate) fn raw_unlock(state: &AtomicU32) {
        if state.swap(0, Ordering::Release) == 2 {
            wake(state, 1);
        }
    }

    impl<T> core::ops::Deref for MutexGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            unsafe { &*self.m.value.get() }
        }
    }

    impl<T> core::ops::DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            unsafe { &mut *self.m.value.get() }
        }
    }

    impl<T> Drop for MutexGuard<'_, T> {
        fn drop(&mut self) {
            raw_unlock(&self.m.state);
        }
    }
}

pub mod crew {
    //! Work on every CPU the app may use, through veil.dll's crew runtime:
    //! one worker pinned per CPU, the work cut into pieces that idle
    //! workers steal (NATIVE_ABI_DESIGN.md §4).
    //!
    //! ```ignore
    //! veil::crew::for_each(0..1_000_000, |i| work(i));      // data-parallel
    //! veil::crew::scope(|s| { s.spawn(|| a()); s.spawn(|| b()); });   // fork/join
    //! ```
    use alloc::boxed::Box;
    use core::marker::PhantomData;
    use core::ops::Range;
    use veil_abi::CrewGroup;

    /// How many workers the app's crew has (starting it if needed); 0 when
    /// work runs on the calling thread alone.
    pub fn workers() -> u32 {
        unsafe { super::ffi::veil_crew_workers() }
    }

    /// Stops the crew's workers; the next crew call starts them again.
    pub fn shutdown() -> super::Result<()> {
        super::check(unsafe { super::ffi::veil_crew_shutdown() }).map(|_| ())
    }

    unsafe extern "C" fn range_body<F: Fn(Range<u64>) + Sync>(ctx: *mut u8, begin: u64, end: u64) {
        let f = unsafe { &*(ctx as *const F) };
        f(begin..end);
    }

    /// Runs `body` on pieces of `range` (at most `grain` items each, 0:
    /// chosen for you) on every worker, returning when all are done.
    pub fn for_each_range<F: Fn(Range<u64>) + Sync>(range: Range<u64>, grain: u64, body: F) {
        let start = range.start;
        let count = range.end.saturating_sub(range.start);
        let shifted = move |r: Range<u64>| body(r.start + start..r.end + start);
        run(count, grain, &shifted);
    }

    /// `shifted` (and what it borrows) outlives every piece: the call only
    /// returns when they are all done.
    fn run<F: Fn(Range<u64>) + Sync>(count: u64, grain: u64, f: &F) {
        unsafe { super::ffi::veil_crew_for_each(count, grain, range_body::<F>, f as *const F as *mut u8) };
    }

    /// Runs `f(i)` for every `i` in `range` on the crew.
    pub fn for_each<F: Fn(u64) + Sync>(range: Range<u64>, f: F) {
        for_each_range(range, 0, |r| {
            for i in r {
                f(i)
            }
        });
    }

    /// Tasks started in a [`scope`]; they may borrow anything that outlives
    /// it.
    pub struct Scope<'scope> {
        group: CrewGroup,
        _borrows: PhantomData<&'scope mut &'scope ()>,
    }

    unsafe impl Sync for Scope<'_> {}

    unsafe extern "C" fn run_task<F: FnOnce() + Send>(ctx: *mut u8) {
        let f = unsafe { Box::from_raw(ctx as *mut F) };
        f();
    }

    impl<'scope> Scope<'scope> {
        /// Starts `f` on the crew; it finishes before `scope` returns.
        pub fn spawn<F: FnOnce() + Send + 'scope>(&self, f: F) {
            let ctx = Box::into_raw(Box::new(f)) as *mut u8;
            unsafe { super::ffi::veil_crew_spawn(&self.group as *const CrewGroup as *mut CrewGroup, run_task::<F>, ctx) };
        }
    }

    /// Runs `f`, which can start tasks with [`Scope::spawn`] (from `f` or
    /// from those tasks), and returns once they have all finished.
    pub fn scope<'scope, R>(f: impl FnOnce(&Scope<'scope>) -> R) -> R {
        let s = Scope { group: CrewGroup::default(), _borrows: PhantomData };
        let r = f(&s);
        unsafe { super::ffi::veil_crew_wait(&s.group as *const CrewGroup as *mut CrewGroup) };
        r
    }

    /// One piece's result from [`for_each_mesh`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Piece {
        /// What the kernel returned (0 when it worked; a kernel defined with
        /// [`crate::mesh_kernel!`] always returns 0), or `VEIL_TOO_SMALL` /
        /// `VEIL_NO_MEMORY` when its output didn't fit.
        pub code: i32,
        pub output: alloc::vec::Vec<u8>,
        /// It ran on a paired node.
        pub remote: bool,
    }

    struct Results {
        slots: alloc::vec::Vec<core::cell::UnsafeCell<Option<Piece>>>,
    }

    // Each slot is written once, by the one `done` call for its piece.
    unsafe impl Sync for Results {}

    unsafe extern "C" fn piece_done(ctx: *mut u8, index: u64, code: i32, output: *const u8, len: u64, remote: u32) {
        let r = unsafe { &*(ctx as *const Results) };
        let output = if len == 0 { alloc::vec::Vec::new() } else { unsafe { core::slice::from_raw_parts(output, len as usize) }.to_vec() };
        if let Some(slot) = r.slots.get(index as usize) {
            unsafe { *slot.get() = Some(Piece { code, output, remote: remote != 0 }) };
        }
    }

    /// Runs `kernel` on every piece and returns their results in order.
    /// Pieces run on the crew here; with the `mesh` ability, a paired node
    /// and the user's `MESH_OFFLOAD_POLICY` allowing it, some run on other
    /// machines too, and one a node fails (it dropped, timed out, refused)
    /// runs here instead. So the kernel must be pure: the same input must
    /// always give the same output (NATIVE_ABI_DESIGN.md §5).
    ///
    /// ```ignore
    /// fn sum(input: &[u8]) -> Vec<u8> { ... }
    /// veil::mesh_kernel!(static SUM = sum_kernel(sum));
    /// let results = veil::crew::for_each_mesh(&pieces, &SUM);
    /// ```
    pub fn for_each_mesh<P: AsRef<[u8]>>(pieces: &[P], kernel: &crate::mesh::Kernel) -> alloc::vec::Vec<Piece> {
        let inputs: alloc::vec::Vec<veil_abi::Bytes> =
            pieces.iter().map(|p| veil_abi::Bytes { data: p.as_ref().as_ptr() as u64, len: p.as_ref().len() as u64 }).collect();
        let results = Results { slots: (0..pieces.len()).map(|_| core::cell::UnsafeCell::new(None)).collect() };
        let s = unsafe {
            super::ffi::veil_crew_for_each_mesh(
                kernel.export.as_ptr(),
                kernel.export.len() as u64,
                kernel.entry,
                inputs.as_ptr(),
                inputs.len() as u64,
                piece_done,
                &results as *const Results as *mut u8,
            )
        };
        results
            .slots
            .into_iter()
            .map(|c| c.into_inner().unwrap_or(Piece { code: if s < 0 { s as i32 } else { veil_abi::status::INVALID_ARGUMENT as i32 }, output: alloc::vec::Vec::new(), remote: false }))
            .collect()
    }
}

pub mod mesh {
    //! Mesh kernels (NATIVE_ABI_DESIGN.md §5): functions of the app's exe,
    //! `fn(&[u8]) -> Vec<u8>`, that [`crate::crew::for_each_mesh`] runs
    //! here or on paired nodes. On a node a kernel runs in a fresh process
    //! with no abilities: no files, no network, no windows; memory, its
    //! input and its output only.

    use veil_abi::MeshSink;

    /// A kernel [`crate::mesh_kernel!`] defined: its export's name and the
    /// export itself.
    pub struct Kernel {
        pub export: &'static str,
        pub entry: super::ffi::MeshKernelFn,
    }

    /// Work for paired nodes is coming: wakes those asleep and waits up to
    /// `timeout_ms` for them (0: don't wait). Without the `mesh` ability or
    /// the user's leave, no node is ready. Waking takes 10 to 20 s: call it
    /// early, or only wait for work much longer than that.
    pub fn prepare(timeout_ms: u64) -> Nodes {
        let mut ready = 0;
        let s = unsafe { super::ffi::veil_mesh_prepare(timeout_ms, &mut ready) };
        Nodes { ready, waking: s == veil_abi::status::TIMEOUT }
    }

    /// What [`prepare`] found.
    #[derive(Clone, Copy, Debug)]
    pub struct Nodes {
        /// Nodes that can take work now.
        pub ready: u32,
        /// Others are still waking.
        pub waking: bool,
    }

    /// What a kernel's export does: `f` on the input, its output to the
    /// sink. 0, or the sink's error.
    ///
    /// # Safety
    /// `input .. input + len` is readable and `sink` valid (the caller is
    /// the crew runtime or the kernel).
    pub unsafe fn run(input: *const u8, len: u64, sink: *mut MeshSink, f: fn(&[u8]) -> alloc::vec::Vec<u8>) -> i32 {
        let input = if len == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(input, len as usize) } };
        let out = f(input);
        let sink = unsafe { &*sink };
        let write: unsafe extern "C" fn(*mut u8, *const u8, u64) -> super::Status = unsafe { core::mem::transmute(sink.write as usize) };
        let s = unsafe { write(sink.ctx as *mut u8, out.as_ptr(), out.len() as u64) };
        if s < 0 { s as i32 } else { 0 }
    }

    /// The `/EXPORT:` directive that makes a kernel an export of the exe
    /// (the linker reads `.drectve` sections; a Rust program exports
    /// nothing otherwise).
    pub const fn directive<const N: usize>(text: &str) -> [u8; N] {
        let b = text.as_bytes();
        let mut out = [0u8; N];
        let mut i = 0;
        while i < N {
            out[i] = b[i];
            i += 1;
        }
        out
    }
}

/// Defines a mesh kernel: `$export`, an export of the exe running
/// `$f: fn(&[u8]) -> Vec<u8>`, and `$name`, a [`mesh::Kernel`] to pass to
/// [`crew::for_each_mesh`].
///
/// ```ignore
/// fn squares(input: &[u8]) -> Vec<u8> { input.iter().map(|b| b.wrapping_mul(*b)).collect() }
/// veil::mesh_kernel!(pub static SQUARES = squares_kernel(squares));
/// ```
#[macro_export]
macro_rules! mesh_kernel {
    ($vis:vis static $name:ident = $export:ident($f:path) $(;)?) => {
        #[no_mangle]
        pub unsafe extern "C" fn $export(input: *const u8, len: u64, sink: *mut $crate::abi::MeshSink) -> i32 {
            unsafe { $crate::mesh::run(input, len, sink, $f) }
        }
        const _: () = {
            const TEXT: &str = concat!(" /EXPORT:", stringify!($export), " ");
            #[link_section = ".drectve"]
            #[used]
            static DIRECTIVE: [u8; TEXT.len()] = $crate::mesh::directive::<{ TEXT.len() }>(TEXT);
        };
        $vis static $name: $crate::mesh::Kernel = $crate::mesh::Kernel { export: stringify!($export), entry: $export };
    };
}

pub mod console {
    use super::{check, Result};

    /// Writes text to the app's console: its terminal window, or, for an
    /// app with none (`console = false`), the kernel log as
    /// `[NATIVE <pid>] text` (DMESG in the terminal shows it).
    pub fn write(text: &str) -> Result<()> {
        check(unsafe { super::ffi::veil_console_write(text.as_ptr(), text.len() as u64) }).map(|_| ())
    }

    /// `core::fmt` output to the console, for [`print!`](crate::print).
    pub struct Console;

    impl core::fmt::Write for Console {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            write(s).map_err(|_| core::fmt::Error)
        }
    }
}

/// Prints to the app's console.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = write!($crate::console::Console, $($arg)*);
    }};
}

/// Prints to the app's console, with a newline.
#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = writeln!($crate::console::Console, $($arg)*);
    }};
}

pub mod mem {
    use super::{check, Result};
    pub use veil_abi::{mem_stats, prot, MemStats};

    /// Reserves and commits whole pages: at least `size` bytes with
    /// `protect` (`prot::*`). With `prot::SECRET` (the `sec.secret` grant)
    /// the memory is secret: no other program can read or write it, it is
    /// left out of the kernel's logs and so of crash reports, and a switch
    /// to Security Mode wipes it. While the `perf.memory` grant is in
    /// force, 2 MiB or more starts on a 2 MiB boundary and comes in 2 MiB
    /// pages where the machine has them free.
    pub fn alloc(size: usize, protect: u32) -> Result<*mut u8> {
        let mut p = core::ptr::null_mut();
        check(unsafe { super::ffi::veil_mem_alloc(size as u64, protect, &mut p) })?;
        Ok(p)
    }

    /// Secret memory ([`alloc`] with `prot::READ | prot::WRITE |
    /// prot::SECRET`): needs the `sec.secret` grant.
    pub fn alloc_secret(size: usize) -> Result<*mut u8> {
        alloc(size, prot::READ | prot::WRITE | prot::SECRET)
    }

    /// Seals the pages covering `base .. base + size` (the `sec.seal`
    /// grant): their protection can't change again and the region can't be
    /// freed while the app runs, in either mode. They must be in one region
    /// [`alloc`] gave, or in the app's image, and none may be writable and
    /// executable. `base` must be page-aligned.
    pub fn seal(base: *const u8, size: usize) -> Result<()> {
        check(unsafe { super::ffi::veil_mem_seal(base as *mut u8, size as u64) }).map(|_| ())
    }

    /// What the app's memory is now: bytes in, bytes in 2 MiB pages, pages
    /// brought in by a fault so far, and whether `perf.memory` is in force
    /// (`mem_stats::UP_FRONT` in `flags`).
    pub fn stats() -> Result<MemStats> {
        let mut s = MemStats { size: core::mem::size_of::<MemStats>() as u32, ..MemStats::default() };
        check(unsafe { super::ffi::veil_mem_stats(&mut s) })?;
        Ok(s)
    }

    /// Frees a region [`alloc`] gave.
    ///
    /// # Safety
    /// Nothing may use the region afterwards.
    pub unsafe fn free(base: *mut u8) -> Result<()> {
        check(unsafe { super::ffi::veil_mem_free(base) }).map(|_| ())
    }

    /// Changes the protection of the pages covering `base .. base + size`.
    ///
    /// # Safety
    /// Code relying on the old protection (e.g. writing to now read-only
    /// pages) faults.
    pub unsafe fn protect(base: *mut u8, size: usize, protect: u32) -> Result<()> {
        check(unsafe { super::ffi::veil_mem_protect(base, size as u64, protect) }).map(|_| ())
    }
}

/// Sockets: TCP and UDP over IPv4 (`veil_net_*`). Reaching past this
/// machine needs `net.connect` (connecting, sending, looking names up) or
/// `net.bind` (listening); with `sec.endpoints` in force only the endpoints
/// the manifest declares (`endpoints` in `veil.toml`) can be reached, and
/// with `perf.flows` in force those endpoints skip the firewall's rules.
pub mod net {
    use super::{check, ffi, Result};
    pub use veil_abi::{net, NetAddr, NetInfo, NetPoll};
    use veil_abi::Handle;

    /// `ip:port`.
    pub const fn addr(ip: [u8; 4], port: u16) -> NetAddr {
        NetAddr { ip, port, reserved: 0 }
    }

    /// An open socket, closed when dropped.
    #[derive(Debug)]
    pub struct Socket(Handle);

    impl Socket {
        fn open(kind: u32) -> Result<Socket> {
            let mut h = 0;
            check(unsafe { ffi::veil_net_open(kind, &mut h) })?;
            Ok(Socket(h))
        }

        pub fn tcp() -> Result<Socket> {
            Self::open(net::TCP)
        }

        pub fn udp() -> Result<Socket> {
            Self::open(net::UDP)
        }

        pub fn handle(&self) -> Handle {
            self.0
        }

        pub fn bind(&self, at: NetAddr) -> Result<()> {
            check(unsafe { ffi::veil_net_bind(self.0, &at) }).map(|_| ())
        }

        /// Connects, waiting up to `timeout_ms` (0: start it and return
        /// `VEIL_TIMEOUT` while it goes on; call again to wait for it).
        pub fn connect(&self, to: NetAddr, timeout_ms: u64) -> Result<()> {
            check(unsafe { ffi::veil_net_connect(self.0, &to, timeout_ms) }).map(|_| ())
        }

        pub fn listen(&self, backlog: u32) -> Result<()> {
            check(unsafe { ffi::veil_net_listen(self.0, backlog) }).map(|_| ())
        }

        /// The next connection and where it is from.
        pub fn accept(&self, timeout_ms: u64) -> Result<(Socket, NetAddr)> {
            let (mut h, mut peer) = (0, NetAddr::default());
            check(unsafe { ffi::veil_net_accept(self.0, timeout_ms, &mut h, &mut peer) })?;
            Ok((Socket(h), peer))
        }

        /// How many bytes went (TCP: all, unless the time ran out).
        pub fn send(&self, data: &[u8], timeout_ms: u64) -> Result<usize> {
            check(unsafe { ffi::veil_net_send(self.0, data.as_ptr(), data.len() as u64, timeout_ms) }).map(|n| n as usize)
        }

        /// One datagram to `to` (UDP).
        pub fn send_to(&self, data: &[u8], to: NetAddr) -> Result<usize> {
            check(unsafe { ffi::veil_net_send_to(self.0, data.as_ptr(), data.len() as u64, &to) }).map(|n| n as usize)
        }

        /// How many bytes were read into `buf` (TCP: 0 at the end of the
        /// stream), and from where.
        pub fn recv(&self, buf: &mut [u8], timeout_ms: u64) -> Result<(usize, NetAddr)> {
            let mut from = NetAddr::default();
            let n = check(unsafe { ffi::veil_net_recv(self.0, buf.as_mut_ptr(), buf.len() as u64, timeout_ms, &mut from) })?;
            Ok((n as usize, from))
        }

        /// `how`: `net::SHUT_READ`, `net::SHUT_WRITE`, `net::SHUT_BOTH`.
        pub fn shutdown(&self, how: u32) -> Result<()> {
            check(unsafe { ffi::veil_net_shutdown(self.0, how) }).map(|_| ())
        }

        pub fn local(&self) -> Result<NetAddr> {
            self.address(net::LOCAL)
        }

        pub fn peer(&self) -> Result<NetAddr> {
            self.address(net::PEER)
        }

        fn address(&self, which: u32) -> Result<NetAddr> {
            let mut a = NetAddr::default();
            check(unsafe { ffi::veil_net_address(self.0, which, &mut a) })?;
            Ok(a)
        }
    }

    impl Drop for Socket {
        fn drop(&mut self) {
            unsafe { ffi::veil_net_close(self.0) };
        }
    }

    /// The addresses of `name` (at most `out.len()`, 16): how many.
    pub fn resolve(name: &str, out: &mut [NetAddr]) -> Result<usize> {
        let max = out.len().min(16) as u32;
        check(unsafe { ffi::veil_net_resolve(name.as_ptr(), name.len() as u64, out.as_mut_ptr(), max) }).map(|n| n as usize)
    }

    /// Waits up to `timeout_ms` until one of `list` is ready (its `got`
    /// set): how many are.
    pub fn poll(list: &mut [NetPoll], timeout_ms: u64) -> Result<usize> {
        check(unsafe { ffi::veil_net_poll(list.as_mut_ptr(), list.len() as u32, timeout_ms) }).map(|n| n as usize)
    }

    /// The app's network rules and what they did.
    pub fn info() -> Result<NetInfo> {
        let mut i = NetInfo { size: core::mem::size_of::<NetInfo>() as u32, ..NetInfo::default() };
        check(unsafe { ffi::veil_net_info(&mut i) })?;
        Ok(i)
    }
}

pub mod fs {
    use super::{check, Error, Handle, Result};
    pub use veil_abi::{file_kind, open, FileInfo};

    /// An open file, closed when dropped.
    #[derive(Debug)]
    pub struct File(Handle);

    impl File {
        /// Opens `path` (`/`-separated) with `flags` (`open::*`).
        pub fn open(path: &str, flags: u32) -> Result<File> {
            let mut h: Handle = 0;
            check(unsafe { super::ffi::veil_file_open(path.as_ptr(), path.len() as u64, flags, &mut h) })?;
            Ok(File(h))
        }

        /// Reads at byte `offset` into `buf`; returns how many bytes were
        /// read, 0 at the end of the file.
        pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
            let mut done = 0u64;
            check(unsafe { super::ffi::veil_file_read(self.0, offset, buf.as_mut_ptr(), buf.len() as u64, &mut done) })?;
            Ok(done as usize)
        }

        /// Writes `buf` at byte `offset`; returns how many bytes were written.
        pub fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize> {
            let mut done = 0u64;
            check(unsafe { super::ffi::veil_file_write(self.0, offset, buf.as_ptr(), buf.len() as u64, &mut done) })?;
            Ok(done as usize)
        }

        /// Reads the whole file.
        pub fn read_all(&self) -> Result<alloc::vec::Vec<u8>> {
            let mut out = alloc::vec::Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = self.read_at(out.len() as u64, &mut chunk)?;
                if n == 0 {
                    return Ok(out);
                }
                out.extend_from_slice(&chunk[..n]);
            }
        }

        /// Makes what was written to the file durable: on the disk when
        /// this returns. Writes are written through anyway unless the app
        /// has `perf.writeback` in force or the file is in a [`scratch`]
        /// folder.
        pub fn sync(&self) -> Result<()> {
            check(unsafe { super::ffi::veil_file_sync(self.0) }).map(|_| ())
        }

        /// The kernel's handle.
        pub fn handle(&self) -> Handle {
            self.0
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            unsafe { super::ffi::veil_file_close(self.0) };
        }
    }

    /// One thing in a folder ([`list`]).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Entry {
        /// Without the folder.
        pub name: alloc::string::String,
        pub is_folder: bool,
        /// Bytes, for a file.
        pub length: u64,
        /// Last change, in milliseconds since 1970-01-01 UTC (0: unknown).
        pub modified_ms: u64,
    }

    /// What is in the folder at `path` ("." or "": the app's own), in the
    /// order of the names (needs `files.read`).
    pub fn list(path: &str) -> Result<alloc::vec::Vec<Entry>> {
        let path = if path.is_empty() { "." } else { path };
        let mut out = alloc::vec::Vec::new();
        let mut some = alloc::vec![veil_abi::FileEntry::default(); 32];
        loop {
            some[0].size = core::mem::size_of::<veil_abi::FileEntry>() as u32;
            let n = check(unsafe { super::ffi::veil_file_list(path.as_ptr(), path.len() as u64, out.len() as u64, some.as_mut_ptr(), some.len() as u64) })? as usize;
            out.extend(some[..n].iter().map(|e| Entry {
                name: alloc::string::String::from_utf8_lossy(&e.name[..e.name_len as usize]).into_owned(),
                is_folder: e.kind == file_kind::FOLDER,
                length: e.length,
                modified_ms: e.modified_ms,
            }));
            if n < some.len() {
                return Ok(out);
            }
        }
    }

    /// The whole file at `path` (needs `files.read`).
    pub fn read(path: &str) -> Result<alloc::vec::Vec<u8>> {
        File::open(path, open::READ)?.read_all()
    }

    /// The whole file as text; bytes that aren't UTF-8 become U+FFFD.
    pub fn read_to_string(path: &str) -> Result<alloc::string::String> {
        Ok(alloc::string::String::from_utf8_lossy(&read(path)?).into_owned())
    }

    /// Makes or replaces the file at `path` (needs `files.write`).
    pub fn write(path: &str, data: impl AsRef<[u8]>) -> Result<()> {
        let file = File::open(path, open::WRITE | open::CREATE | open::TRUNCATE)?;
        let mut left = data.as_ref();
        let mut at = 0;
        while !left.is_empty() {
            match file.write_at(at, left)? {
                0 => return Err(Error(veil_abi::status::IO_ERROR)),
                n => {
                    at += n as u64;
                    left = &left[n..];
                }
            }
        }
        Ok(())
    }

    /// Describes the file or folder at `path`.
    pub fn stat(path: &str) -> Result<FileInfo> {
        let mut info = FileInfo { size: core::mem::size_of::<FileInfo>() as u32, ..Default::default() };
        check(unsafe { super::ffi::veil_file_stat(path.as_ptr(), path.len() as u64, &mut info) })?;
        Ok(info)
    }

    /// Marks `path`, a folder strictly inside the app's own, as scratch:
    /// files opened in it from now on are written back (kept in the cache)
    /// rather than through, in either mode, because the app can afford to
    /// lose them. Needs `files.write`; at most 16 folders.
    pub fn scratch(path: &str) -> Result<()> {
        check(unsafe { super::ffi::veil_file_scratch(path.as_ptr(), path.len() as u64) }).map(|_| ())
    }

    /// Whether `e` means the file isn't there.
    pub fn is_not_found(e: &Error) -> bool {
        e.0 == veil_abi::status::NOT_FOUND
    }

    /// The path of `name` in the app's vault (sec.vault), for
    /// [`File::open`] and [`stat`]: `vault:name`. The vault is one folder
    /// whose files are kept encrypted by a key only this app, for the
    /// signed-in user, opens; `name` is one name (no `/`), told apart by
    /// case. Opening needs the `sec.vault` grant in force as well as
    /// `files.read`/`files.write`.
    pub fn vault(name: &str) -> alloc::string::String {
        let mut p = alloc::string::String::from(veil_abi::VAULT_PREFIX);
        p.push_str(name);
        p
    }

    /// Whether `e` means a vault's file failed its integrity check (changed
    /// or damaged outside the app).
    pub fn is_damaged(e: &Error) -> bool {
        e.0 == veil_abi::status::DAMAGED
    }
}

pub mod clipboard {
    //! The clipboard's text (the `ui.clipboard` ability): only while the user
    //! is in one of the app's windows, `Err(VEIL_DENIED)` otherwise.
    use super::{check, ffi, Error, Result};
    use alloc::string::String;
    use alloc::vec::Vec;
    use veil_abi::status;

    /// The text on it, with `\n` between lines; None if there is none.
    pub fn text() -> Result<Option<String>> {
        let mut buf: Vec<u8> = Vec::new();
        // Again if what is on it changed in between.
        for _ in 0..4 {
            let mut len = 0u64;
            match check(unsafe { ffi::veil_clipboard_get(buf.as_mut_ptr(), buf.len() as u64, &mut len) }) {
                Ok(_) => {
                    buf.truncate(len as usize);
                    return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
                }
                Err(Error(status::NOT_FOUND)) => return Ok(None),
                Err(Error(status::TOO_SMALL)) => buf.resize(len as usize, 0),
                Err(e) => return Err(e),
            }
        }
        Err(Error(status::BUSY))
    }

    /// Puts `text` on it; "" empties it.
    pub fn set(text: &str) -> Result<()> {
        check(unsafe { ffi::veil_clipboard_set(text.as_ptr(), text.len() as u64) }).map(|_| ())
    }
}

pub mod ui {
    //! App windows whose content a VSH script (`ui.vsh`) defines
    //! (NATIVE_ABI_DESIGN.md §6). Needs the `ui.script` ability.
    use super::sync::Mutex;
    use super::{check, Handle, Result};
    use alloc::string::String;
    use alloc::vec::Vec;
    pub use veil_abi::{event_flags, event_kind, field_change, pointer_action, ui as limits, CanvasInfo, Image, UiEvent, WindowSpec};

    /// A value written into a script variable (`Window::set`).
    #[derive(Clone, Copy, Debug)]
    pub enum Value<'a> {
        None,
        Bool(bool),
        Int(i64),
        Float(f64),
        Str(&'a str),
    }

    /// What a script's `emit(name, value)` gave.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValue {
        None,
        Bool(bool),
        Int(i64),
        Float(f64),
        Str(String),
    }

    /// A press, a move while pressed, or a release, on a canvas.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Pointer {
        Press,
        Release,
        Drag,
    }

    /// Why a field's text came.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FieldChange {
        /// It was typed in (or pasted into).
        Changed,
        /// Enter was pressed in it.
        Submitted,
    }

    /// What happened in a window. There will be more kinds: end a `match`
    /// with `_ => {}`.
    #[derive(Clone, Debug, PartialEq)]
    #[non_exhaustive]
    pub enum Event {
        /// A script called `emit(name, value)`.
        Emit { name: String, value: EventValue },
        /// The close button: the app decides (close the window, or not).
        /// Pressed again before the app read this, the app is ended.
        Close,
        /// A canvas's size, when it has one and each time it changes. Its
        /// pixels start empty: present an image.
        Canvas { id: String, width: u32, height: u32 },
        /// A key typed in the window: a character, or a key without one by
        /// name (`left`, `page_up`, `f5`...).
        Key { ch: Option<char>, name: String },
        /// A key went down (`repeat`: it is held and comes again). `key` is
        /// what it types without Shift ("a", "7"), or "space", "enter",
        /// "escape", "shift", "ctrl", "alt", "left", "f5" and so on
        /// (`event_kind::KEY_DOWN` has them all). The `Key` event for what it
        /// types follows, if there is one; Ctrl with a letter has none. Not
        /// while a field has the keyboard, nor on a VEILOS older than ABI
        /// 1.15.
        KeyDown { key: String, repeat: bool },
        /// It was let go, or the keyboard went elsewhere.
        KeyUp { key: String },
        /// A script's problem (it failed to load, or a handler stopped).
        Error(String),
        /// The window's scripts loaded again (`reload`, or the user's
        /// `APPUI RELOAD`): its variables were written again; its canvases
        /// are empty until presented again.
        Reloaded,
        /// The pointer on a canvas, in its own pixels.
        Pointer { id: String, action: Pointer, x: i32, y: i32 },
        /// A `field` element's whole text, by its `id`: each time it's
        /// changed (unread changes are merged into the latest), and when
        /// Enter is pressed in it. A field's keys never come as `Key`
        /// events. The text may be a password: the app keeps it as it sees
        /// fit (the kernel keeps no copy).
        Field { id: String, change: FieldChange, text: String },
    }

    /// An event, with what was lost on the way.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Received {
        pub event: Event,
        /// A name or text was cut to fit (`limits::NAME_MAX`, `TEXT_MAX`).
        pub truncated: bool,
        /// Events were dropped before this one (more than
        /// `limits::EVENTS_MAX` waited unread).
        pub lost: bool,
        /// Held at this key or pointer event.
        pub shift: bool,
        pub ctrl: bool,
        pub alt: bool,
    }

    fn text(bytes: &[u8], len: u32) -> String {
        let n = (len as usize).min(bytes.len());
        String::from_utf8_lossy(&bytes[..n]).into_owned()
    }

    impl Received {
        /// Did this press a key with exactly these held: "ctrl+s",
        /// "ctrl+shift+z", "alt+enter", "shift+left"? Held down, it comes
        /// again.
        pub fn shortcut(&self, keys: &str) -> bool {
            let Event::KeyDown { key, .. } = &self.event else { return false };
            let (mut rest, mut want) = (keys, [false; 3]);
            while let Some(i) = ["ctrl+", "shift+", "alt+"].iter().position(|w| rest.starts_with(w)) {
                rest = rest.split_once('+').map_or("", |r| r.1);
                want[i] = true;
            }
            want == [self.ctrl, self.shift, self.alt] && rest == key
        }

        /// The event the kernel wrote.
        pub fn from_raw(e: &UiEvent) -> Option<Received> {
            let name = || text(&e.name, e.name_len);
            let event = match e.kind {
                event_kind::EMIT => Event::Emit {
                    name: name(),
                    value: match e.value_kind {
                        veil_abi::value_kind::BOOL => EventValue::Bool(e.int_value != 0),
                        veil_abi::value_kind::INT => EventValue::Int(e.int_value),
                        veil_abi::value_kind::FLOAT => EventValue::Float(e.float_value),
                        veil_abi::value_kind::STRING => EventValue::Str(text(&e.text, e.text_len)),
                        _ => EventValue::None,
                    },
                },
                event_kind::CLOSE => Event::Close,
                event_kind::CANVAS => Event::Canvas { id: name(), width: e.width, height: e.height },
                event_kind::KEY => Event::Key {
                    ch: if e.text_len > 0 { char::from_u32(e.int_value as u32) } else { None },
                    name: name(),
                },
                event_kind::KEY_DOWN => Event::KeyDown { key: name(), repeat: e.flags & event_flags::REPEAT != 0 },
                event_kind::KEY_UP => Event::KeyUp { key: name() },
                event_kind::ERROR => Event::Error(text(&e.text, e.text_len)),
                event_kind::RELOADED => Event::Reloaded,
                event_kind::POINTER => Event::Pointer {
                    id: name(),
                    action: match e.int_value {
                        pointer_action::PRESS => Pointer::Press,
                        pointer_action::RELEASE => Pointer::Release,
                        _ => Pointer::Drag,
                    },
                    x: e.x,
                    y: e.y,
                },
                event_kind::FIELD => Event::Field {
                    id: name(),
                    change: if e.int_value == field_change::SUBMITTED { FieldChange::Submitted } else { FieldChange::Changed },
                    text: text(&e.text, e.text_len),
                },
                _ => return None,
            };
            let has = |flag| e.flags & flag != 0;
            Some(Received {
                event,
                truncated: has(event_flags::TRUNCATED),
                lost: has(event_flags::LOST),
                shift: has(event_flags::SHIFT),
                ctrl: has(event_flags::CTRL),
                alt: has(event_flags::ALT),
            })
        }
    }

    /// A window, closed when dropped.
    pub struct Window {
        handle: Handle,
        /// The keys that are down, as of the last event taken.
        down: Mutex<Vec<String>>,
    }

    impl Window {
        /// Opens a window `width` x `height` (0: the default size) titled
        /// `title` ("": the app's name), its content from the manifest's
        /// `ui` scripts and the user's override.
        pub fn open(title: &str, width: u32, height: u32) -> Result<Window> {
            // KEY_DOWN and KEY_UP, where VEILOS has them: an older one refuses.
            let keys = super::sys::version().is_ok_and(|v| v >= 1 << 16 | 15);
            let spec = WindowSpec {
                size: core::mem::size_of::<WindowSpec>() as u32,
                flags: if keys { veil_abi::window_flags::KEYS } else { 0 },
                width,
                height,
                title: title.as_ptr() as u64,
                title_len: title.len() as u64,
            };
            let mut h: Handle = 0;
            check(unsafe { super::ffi::veil_ui_open(&spec, &mut h) })?;
            Ok(Window { handle: h, down: Mutex::new(Vec::new()) })
        }

        /// Is the key down now (as of the last event `next_event` gave)? For
        /// moving while a key is held. `key` as in [`Event::KeyDown`].
        pub fn held(&self, key: &str) -> bool {
            self.down.lock().iter().any(|k| k == key)
        }

        fn follow_keys(&self, r: &Received) {
            let mut down = self.down.lock();
            if r.lost {
                // A KeyUp may be among it; a key still down comes again.
                down.clear();
            }
            match &r.event {
                Event::KeyDown { key, .. } if !down.contains(key) => down.push(key.clone()),
                Event::KeyUp { key } => down.retain(|k| k != key),
                _ => {}
            }
        }

        /// Writes the script variable `name`; live properties that read it
        /// update. Kept across a reload.
        pub fn set(&self, name: &str, value: Value) -> Result<()> {
            let mut v = veil_abi::Value::default();
            match value {
                Value::None => v.kind = veil_abi::value_kind::NONE,
                Value::Bool(b) => {
                    v.kind = veil_abi::value_kind::BOOL;
                    v.int_value = b as i64;
                }
                Value::Int(i) => {
                    v.kind = veil_abi::value_kind::INT;
                    v.int_value = i;
                }
                Value::Float(f) => {
                    v.kind = veil_abi::value_kind::FLOAT;
                    v.float_value = f;
                }
                Value::Str(s) => {
                    v.kind = veil_abi::value_kind::STRING;
                    v.str = s.as_ptr() as u64;
                    v.str_len = s.len() as u64;
                }
            }
            check(unsafe { super::ffi::veil_ui_set(self.handle, name.as_ptr(), name.len() as u64, &v) }).map(|_| ())
        }

        /// The next event, waiting up to `timeout_ms` (Some(0): don't wait;
        /// None: no limit). Err(VEIL_TIMEOUT) if none came.
        pub fn next_event(&self, timeout_ms: Option<u64>) -> Result<Received> {
            let mut e = UiEvent::default();
            loop {
                check(unsafe { super::ffi::veil_ui_next_event(self.handle, &mut e, timeout_ms.unwrap_or(veil_abi::WAIT_FOREVER)) })?;
                let r = Received::from_raw(&e);
                // A field's text isn't left on the stack.
                if e.kind == event_kind::FIELD {
                    for b in e.text.iter_mut() {
                        unsafe { core::ptr::write_volatile(b, 0) };
                    }
                }
                // A kind this SDK doesn't know (a newer kernel's): skipped.
                if let Some(r) = r {
                    self.follow_keys(&r);
                    return Ok(r);
                }
            }
        }

        /// Loads the window's scripts again from their files.
        pub fn reload(&self) -> Result<()> {
            check(unsafe { super::ffi::veil_ui_reload(self.handle) }).map(|_| ())
        }

        /// The size of the canvas whose `id` is `id`, in pixels (0 x 0 until
        /// laid out).
        pub fn canvas_size(&self, id: &str) -> Result<(u32, u32)> {
            let mut info = CanvasInfo { size: core::mem::size_of::<CanvasInfo>() as u32, ..Default::default() };
            check(unsafe { super::ffi::veil_ui_canvas_info(self.handle, id.as_ptr(), id.len() as u64, &mut info) })?;
            Ok((info.width, info.height))
        }

        /// Shows `pixels` (0xAARRGGBB, straight alpha; `stride` pixels a
        /// row) in the canvas `id`. They are copied: the buffer is free
        /// again when this returns. What doesn't fit the canvas is cut.
        pub fn present(&self, id: &str, pixels: &[u32], width: u32, height: u32, stride: u32) -> Result<()> {
            if stride < width || (height > 0 && pixels.len() < (stride as usize) * (height as usize - 1) + width as usize) {
                return Err(super::Error(veil_abi::status::INVALID_ARGUMENT));
            }
            let img = Image {
                size: core::mem::size_of::<Image>() as u32,
                format: veil_abi::pixel_format::BGRA8,
                width,
                height,
                stride: stride as u64 * 4,
                pixels: pixels.as_ptr() as u64,
            };
            check(unsafe { super::ffi::veil_ui_canvas_present(self.handle, id.as_ptr(), id.len() as u64, &img) }).map(|_| ())
        }

        /// Sets the text of the field whose `id` is `id` (no `Field` event
        /// comes of it); "" empties it. Err(VEIL_NOT_FOUND) if there's no
        /// such field.
        pub fn set_field(&self, id: &str, text: &str) -> Result<()> {
            check(unsafe { super::ffi::veil_ui_field_set(self.handle, id.as_ptr(), id.len() as u64, text.as_ptr(), text.len() as u64) }).map(|_| ())
        }

        /// The kernel's handle.
        pub fn handle(&self) -> Handle {
            self.handle
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            unsafe { super::ffi::veil_ui_close(self.handle) };
        }
    }
}
