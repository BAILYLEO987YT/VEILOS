//! VEILOS `veil.dll`: the functions a native app calls (NATIVE_ABI_DESIGN.md
//! §1). Each is a system call stub for one entry of `veil_abi::CALLS`, with
//! the same name. `veilpack check-dll` compares this DLL's exports with that
//! table, so a call can't be added to one and not the other.
//!
//! Calling convention: the Windows x64 one apps already use (`extern "C"` on
//! the msvc target), so the stub only moves rcx to r10 as `nt_abi`'s
//! convention wants; arguments 5 and up stay where the caller put them, at
//! `[rsp + 0x28]` when the `syscall` runs, which is where the kernel reads
//! them (`interrupts::syscall_stack_arg`).
//!
//! Work done in user mode lives here too, so C and Rust apps share it (§1):
//! the crew runtime (`crew.rs`, `veil_abi::LIBRARY`), a cell's channel
//! (`cell.rs`), the voices (`voice.rs`) and `VeilThreadStart`,
//! where the kernel starts every thread after the first.

#![no_std]

mod cell;
mod crew;
mod mesh;
mod voice;

use core::arch::naked_asm;
use veil_abi::call;

/// Export `$export` as the stub for `veil_abi::call::$num`, and list them all
/// in `EXPORTS`.
macro_rules! veil_stubs {
    ($($export:ident => $num:ident;)*) => {
        $(
            #[unsafe(naked)]
            #[no_mangle]
            pub unsafe extern "C" fn $export() {
                naked_asm!("mov r10, rcx", "mov eax, {id}", "syscall", "ret", id = const call::$num)
            }
        )*
        /// What this DLL exports, by name and number.
        pub const EXPORTS: &[(&str, u64)] = &[$((stringify!($export), call::$num)),*];
    };
}

veil_stubs! {
    veil_exit => EXIT;
    veil_mem_alloc => MEM_ALLOC;
    veil_mem_free => MEM_FREE;
    veil_mem_protect => MEM_PROTECT;
    veil_mem_seal => MEM_SEAL;
    veil_mem_stats => MEM_STATS;
    veil_file_open => FILE_OPEN;
    veil_file_read => FILE_READ;
    veil_file_write => FILE_WRITE;
    veil_file_close => FILE_CLOSE;
    veil_file_stat => FILE_STAT;
    veil_file_sync => FILE_SYNC;
    veil_file_scratch => FILE_SCRATCH;
    veil_file_list => FILE_LIST;
    veil_console_write => CONSOLE_WRITE;
    veil_thread_start => THREAD_START;
    veil_thread_exit => THREAD_EXIT;
    veil_thread_join => THREAD_JOIN;
    veil_thread_detach => THREAD_DETACH;
    veil_thread_cpu => THREAD_CPU;
    veil_thread_yield => THREAD_YIELD;
    veil_crew_create => CREW_CREATE;
    veil_crew_destroy => CREW_DESTROY;
    veil_wait => WAIT;
    veil_wake => WAKE;
    veil_ui_open => UI_OPEN;
    veil_ui_close => UI_CLOSE;
    veil_ui_set => UI_SET;
    veil_ui_next_event => UI_NEXT_EVENT;
    veil_ui_reload => UI_RELOAD;
    veil_ui_canvas_info => UI_CANVAS_INFO;
    veil_ui_canvas_present => UI_CANVAS_PRESENT;
    veil_ui_field_set => UI_FIELD_SET;
    veil_clipboard_get => CLIPBOARD_GET;
    veil_clipboard_set => CLIPBOARD_SET;
    veil_mesh_submit => MESH_SUBMIT;
    veil_mesh_wait => MESH_WAIT;
    veil_mesh_read => MESH_READ;
    veil_mesh_close => MESH_CLOSE;
    veil_mesh_output => MESH_OUTPUT;
    veil_mesh_prepare => MESH_PREPARE;
    veil_sys_version => SYS_VERSION;
    veil_sys_has => SYS_HAS;
    veil_sys_topology => SYS_TOPOLOGY;
    veil_sys_clock => SYS_CLOCK;
    veil_hw_list => HW_LIST;
    veil_hw_place => HW_PLACE;
    veil_hw_placement => HW_PLACEMENT;
    veil_mode_get => MODE_GET;
    veil_mode_next_event => MODE_NEXT_EVENT;
    veil_mode_ready => MODE_READY;
    veil_ability_drop => ABILITY_DROP;
    veil_self_check => SELF_CHECK;
    veil_ring_create => RING_CREATE;
    veil_ring_enter => RING_ENTER;
    veil_ring_destroy => RING_DESTROY;
    veil_cell_start => CELL_START;
    veil_cell_wait => CELL_WAIT;
    veil_cell_close => CELL_CLOSE;
    veil_net_open => NET_OPEN;
    veil_net_bind => NET_BIND;
    veil_net_connect => NET_CONNECT;
    veil_net_listen => NET_LISTEN;
    veil_net_accept => NET_ACCEPT;
    veil_net_send => NET_SEND;
    veil_net_send_to => NET_SEND_TO;
    veil_net_recv => NET_RECV;
    veil_net_shutdown => NET_SHUTDOWN;
    veil_net_close => NET_CLOSE;
    veil_net_address => NET_ADDRESS;
    veil_net_resolve => NET_RESOLVE;
    veil_net_poll => NET_POLL;
    veil_net_info => NET_INFO;
    veil_sound_open => SOUND_OPEN;
    veil_sound_write => SOUND_WRITE;
    veil_sound_info => SOUND_INFO;
    veil_sound_control => SOUND_CONTROL;
    veil_sound_close => SOUND_CLOSE;
}

/// The calls the runtime makes itself, through the stubs above (typed:
/// the stubs are declared without parameters).
mod sys {
    use core::sync::atomic::AtomicU32;
    use veil_abi::{prot, CrewSpec, MeshJob, MeshResult, SoundInfo, SoundSpec, Topology};

    macro_rules! typed {
        ($stub:path, fn($($t:ty),*) -> i64) => {
            core::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn($($t),*) -> i64>($stub)
        };
    }

    pub fn wait(word: &AtomicU32, expected: u32, timeout_ms: u64) -> i64 {
        unsafe { typed!(super::veil_wait, fn(*const AtomicU32, u32, u64) -> i64)(word, expected, timeout_ms) }
    }

    pub fn wake(word: &AtomicU32, count: u32) -> i64 {
        wake_addr(word, count)
    }

    /// A wake by address only: the memory may be gone by the time the
    /// kernel looks (it never reads it).
    pub fn wake_addr(word: *const AtomicU32, count: u32) -> i64 {
        unsafe { typed!(super::veil_wake, fn(*const AtomicU32, u32) -> i64)(word, count) }
    }

    /// The clock in ns (veil_sys_clock).
    pub fn clock() -> u64 {
        let mut t = 0u64;
        unsafe { typed!(super::veil_sys_clock, fn(*mut u64) -> i64)(&mut t) };
        t
    }

    pub fn topology(out: &mut Topology) -> i64 {
        out.size = core::mem::size_of::<Topology>() as u32;
        unsafe { typed!(super::veil_sys_topology, fn(*mut Topology) -> i64)(out) }
    }

    pub fn alloc(bytes: usize) -> Option<u64> {
        let mut p = 0u64;
        let s = unsafe { typed!(super::veil_mem_alloc, fn(u64, u32, *mut u64) -> i64)(bytes as u64, prot::READ | prot::WRITE, &mut p) };
        (s >= 0).then_some(p)
    }

    pub fn free(p: u64) {
        if p != 0 {
            unsafe { typed!(super::veil_mem_free, fn(u64) -> i64)(p) };
        }
    }

    pub fn crew_create(spec: &CrewSpec, out: &mut u64) -> i64 {
        unsafe { typed!(super::veil_crew_create, fn(*const CrewSpec, *mut u64) -> i64)(spec, out) }
    }

    pub fn crew_destroy(handle: u64) -> i64 {
        unsafe { typed!(super::veil_crew_destroy, fn(u64) -> i64)(handle) }
    }

    pub fn mesh_submit(job: &MeshJob, out: &mut u64) -> i64 {
        unsafe { typed!(super::veil_mesh_submit, fn(*const MeshJob, *mut u64) -> i64)(job, out) }
    }

    pub fn mesh_wait(job: u64, timeout_ms: u64, out: &mut MeshResult) -> i64 {
        unsafe { typed!(super::veil_mesh_wait, fn(u64, u64, *mut MeshResult) -> i64)(job, timeout_ms, out) }
    }

    pub fn mesh_read(job: u64, buf: u64, len: u64) -> i64 {
        unsafe { typed!(super::veil_mesh_read, fn(u64, u64, u64) -> i64)(job, buf, len) }
    }

    pub fn mesh_close(job: u64) -> i64 {
        unsafe { typed!(super::veil_mesh_close, fn(u64) -> i64)(job) }
    }

    pub fn mesh_output(data: *const u8, len: u64) -> i64 {
        unsafe { typed!(super::veil_mesh_output, fn(*const u8, u64) -> i64)(data, len) }
    }

    pub fn sound_open(spec: &SoundSpec, out: &mut u64) -> i64 {
        unsafe { typed!(super::veil_sound_open, fn(*const SoundSpec, *mut u64) -> i64)(spec, out) }
    }

    pub fn sound_write(stream: u64, data: u64, len: u64, timeout_ms: u64, done: &mut u64) -> i64 {
        unsafe { typed!(super::veil_sound_write, fn(u64, u64, u64, u64, *mut u64) -> i64)(stream, data, len, timeout_ms, done) }
    }

    pub fn sound_info(stream: u64, out: &mut SoundInfo) -> i64 {
        out.size = core::mem::size_of::<SoundInfo>() as u32;
        unsafe { typed!(super::veil_sound_info, fn(u64, *mut SoundInfo) -> i64)(stream, out) }
    }

    pub fn sound_control(stream: u64, what: u32, value: u64) -> i64 {
        unsafe { typed!(super::veil_sound_control, fn(u64, u32, u64) -> i64)(stream, what, value) }
    }

    pub fn sound_close(stream: u64) -> i64 {
        unsafe { typed!(super::veil_sound_close, fn(u64) -> i64)(stream) }
    }

    /// Start a detached thread on any CPU.
    pub fn thread(entry: unsafe extern "C" fn(*mut u8, u32) -> u32) -> i64 {
        let mut h = 0u64;
        let s = unsafe { typed!(super::veil_thread_start, fn(unsafe extern "C" fn(*mut u8, u32) -> u32, u64, u32, *mut u64) -> i64)(entry, 0, veil_abi::CPU_ANY, &mut h) };
        if s >= 0 {
            unsafe { typed!(super::veil_thread_detach, fn(u64) -> i64)(h) };
        }
        s
    }

    pub fn thread_exit(code: u32) -> ! {
        unsafe { typed!(super::veil_thread_exit, fn(u32) -> i64)(code) };
        // Only a kernel without threads answers; nothing sensible is left.
        loop {
            core::hint::spin_loop();
        }
    }
}

// -----| the crew runtime's exports (veil_abi::LIBRARY) |-----

#[no_mangle]
pub unsafe extern "C" fn veil_crew_for_each(count: u64, grain: u64, body: crew::RangeFn, ctx: *mut u8) {
    crew::for_each(count, grain, body, ctx)
}

#[no_mangle]
pub unsafe extern "C" fn veil_crew_spawn(group: *mut veil_abi::CrewGroup, task: crew::TaskFn, ctx: *mut u8) {
    crew::spawn(unsafe { &*group }, task, ctx)
}

#[no_mangle]
pub unsafe extern "C" fn veil_crew_wait(group: *mut veil_abi::CrewGroup) {
    crew::wait(unsafe { &*group })
}

#[no_mangle]
pub extern "C" fn veil_crew_workers() -> u32 {
    crew::workers()
}

#[no_mangle]
pub extern "C" fn veil_crew_shutdown() -> i64 {
    crew::shutdown()
}

#[no_mangle]
pub unsafe extern "C" fn veil_crew_for_each_mesh(
    export: *const u8,
    export_len: u64,
    kernel: Option<mesh::KernelFn>,
    pieces: *const veil_abi::Bytes,
    count: u64,
    done: Option<mesh::DoneFn>,
    ctx: *mut u8,
) -> i64 {
    mesh::for_each_mesh(export, export_len, kernel, pieces, count, done, ctx)
}

#[no_mangle]
pub unsafe extern "C" fn veil_cell_send(channel: *mut veil_abi::CellChannel, tag: u32, data: *const u8, len: u64, timeout_ms: u64) -> i64 {
    cell::send(channel, tag, data, len, timeout_ms)
}

#[no_mangle]
pub unsafe extern "C" fn veil_cell_recv(
    channel: *mut veil_abi::CellChannel,
    tag: *mut u32,
    buf: *mut u8,
    cap: u64,
    len: *mut u64,
    timeout_ms: u64,
) -> i64 {
    cell::recv(channel, tag, buf, cap, len, timeout_ms)
}

// -----| the voices' (veil_abi::LIBRARY) |-----

#[no_mangle]
pub unsafe extern "C" fn veil_voice_play(clip: *const veil_abi::SoundClip, left: u32, right: u32, flags: u32) -> i64 {
    voice::play(clip, left, right, flags)
}

#[no_mangle]
pub extern "C" fn veil_voice_stop(voice: u64) {
    voice::stop(voice)
}

#[no_mangle]
pub extern "C" fn veil_voice_forget(samples: u64) {
    voice::forget(samples)
}

#[no_mangle]
pub extern "C" fn veil_voice_volume(voice: u64, left: u32, right: u32) {
    voice::volume(voice, left, right)
}

#[no_mangle]
pub extern "C" fn veil_voice_playing(voice: u64) -> u32 {
    voice::playing(voice) as u32
}

/// The `write` of the sink a mesh kernel run for another node is given
/// (`veil_abi::MESH_OUTPUT_EXPORT`): its output goes to the kernel, which
/// sends it back.
#[no_mangle]
pub unsafe extern "C" fn VeilMeshOutput(_ctx: *mut u8, data: *const u8, len: u64) -> i64 {
    sys::mesh_output(data, len)
}

const _: () = assert!(str_eq(veil_abi::MESH_OUTPUT_EXPORT, "VeilMeshOutput"));

/// Where the kernel starts every thread after the first
/// (`veil_abi::THREAD_START_EXPORT`): `entry(arg, worker)`, then the thread
/// ends with what it returned. Entered like a function, with a null return
/// address it never uses.
#[no_mangle]
pub unsafe extern "C" fn VeilThreadStart(entry: unsafe extern "C" fn(*mut u8, u32) -> u32, arg: *mut u8, worker: u64) -> ! {
    let code = unsafe { entry(arg, worker as u32) };
    sys::thread_exit(code)
}

const _: () = assert!(str_eq(veil_abi::THREAD_START_EXPORT, "VeilThreadStart"));

// Every entry of the call table has a stub here with the same number, and
// nothing else is exported: checked when the DLL is compiled.
const _: () = {
    let calls = veil_abi::CALLS;
    assert!(EXPORTS.len() == calls.len(), "veil.dll's stubs and veil_abi::CALLS differ in length");
    let mut i = 0;
    while i < calls.len() {
        assert!(EXPORTS[i].1 == calls[i].number, "a veil.dll stub has another number than veil_abi::CALLS");
        assert!(str_eq(EXPORTS[i].0, calls[i].export), "a veil.dll stub is named differently from veil_abi::CALLS");
        i += 1;
    }
};

const fn str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The stack probe (`veil_abi::RUNTIME_EXPORTS`), normally from the MSVC C
/// runtime, which a native app doesn't have: touches each page of a frame of
/// `rax` bytes from the caller's stack pointer down, so the guard gap below
/// the stack is never skipped. Apps reach it through an import thunk (a
/// `jmp`), which leaves the stack as the caller's `call` made it. Uses only
/// r10 and r11, which the convention lets it change.
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn __chkstk() {
    naked_asm!(
        "mov r10, rax",
        "lea r11, [rsp + 8]",
        "2:",
        "cmp r10, 0x1000",
        "jb 3f",
        "sub r11, 0x1000",
        "test [r11], r11",
        "sub r10, 0x1000",
        "jmp 2b",
        "3:",
        "sub r11, r10",
        "test [r11], r11",
        "ret",
    )
}

/// The DLL's entry point: nothing to set up yet.
#[no_mangle]
pub extern "system" fn VeilDllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

/// Normally from the MSVC C runtime: marks that floating point is used.
#[no_mangle]
static _fltused: i32 = 0;

/// Nothing here should panic; if anything ever does, end the process
/// rather than return into a broken state.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe {
        core::arch::asm!("mov r10, {code}", "mov eax, {id}", "syscall",
            code = in(reg) 0xDEADu64, id = const call::EXIT, options(noreturn));
    }
}
