//! Threads after the first (W6): where they start and how they end.
//!
//! The kernel starts a thread at `RtlUserThreadStart(start, param, extra)`.
//! `extra` is 0 for CreateThread's threads, whose routine takes one argument
//! and never reads the second register; a crew worker of a Windows program
//! using the native bridge (NATIVE_ABI_DESIGN.md §8) gets its worker number
//! there, as its entry is `entry(arg, worker)`. Before
//! the start routine runs, the thread gets its own copy of every module's
//! static TLS (`__declspec(thread)` data), and each module's TLS callbacks
//! and each DLL's DllMain hear DLL_THREAD_ATTACH, in initialisation order.
//! `RtlExitUserThread` does the reverse (DLL_THREAD_DETACH, freeing the
//! TLS) and asks the kernel to end the thread; the last thread's exit ends
//! the process.

use core::ptr::read_unaligned;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use nt_abi::{status, NtStatus};

const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;
const LDRP_IMAGE_DLL: u32 = 0x4;
/// Slots in a thread's ThreadLocalStoragePointer array. One more follows
/// them: the next array in `THREADS`.
const TLS_ARRAY_SLOTS: usize = nt_abi::layout::TLS_ARRAY_SLOTS;

/// Held while a DLL is loaded and while a thread gets its TLS, so that a new
/// thread either sees the DLL or is in `THREADS` for it to be given a block.
static TLS_LOCK: AtomicBool = AtomicBool::new(false);
/// The arrays of the threads started after the first (under `TLS_LOCK`).
static THREADS: AtomicU64 = AtomicU64::new(0);

fn lock_tls() {
    while TLS_LOCK.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        // Held while a DLL is loaded, perhaps by a thread waiting for this CPU.
        unsafe { crate::NtYieldExecution() };
    }
}

fn unlock_tls() {
    TLS_LOCK.store(false, Ordering::Release);
}

// -----| the loader lock |-----
//
// PEB.LoaderLock: held while modules' code is told of processes, threads and
// loads, from ntdll's own DllMain at startup until just before the program
// starts. Programs look at its owner to tell whether they're in a DllMain
// (chrome_elf does), so it's really taken, not only there to be found.

static mut LOADER_LOCK: crate::sec::Lock = crate::sec::Lock::FREE;

pub fn loader_lock() -> *mut u8 {
    core::ptr::addr_of_mut!(LOADER_LOCK) as *mut u8
}

fn owns_loader_lock() -> bool {
    unsafe { AtomicU64::from_ptr(loader_lock().add(16) as *mut u64) }.load(Ordering::Acquire) == crate::sec::thread_id()
}

const STATUS_INVALID_PARAMETER_1: NtStatus = 0xC000_00EFu32 as i32;
const LDR_LOCK_LOADER_LOCK_FLAG_TRY_ONLY: u32 = 2;

/// LdrLockLoaderLock(flags, disposition*, cookie*): disposition 1 taken, 2 not
/// (only trying).
#[no_mangle]
pub unsafe extern "system" fn LdrLockLoaderLock(flags: u32, disposition: *mut u32, cookie: *mut u64) -> NtStatus {
    if cookie.is_null() {
        return 0xC000_00F1u32 as i32; // STATUS_INVALID_PARAMETER_3
    }
    let try_only = flags & LDR_LOCK_LOADER_LOCK_FLAG_TRY_ONLY != 0;
    if try_only && disposition.is_null() {
        return 0xC000_00F0u32 as i32; // STATUS_INVALID_PARAMETER_2
    }
    unsafe {
        let taken = if try_only {
            crate::sec::RtlTryEnterCriticalSection(loader_lock()) != 0
        } else {
            crate::sec::RtlEnterCriticalSection(loader_lock());
            true
        };
        if !disposition.is_null() {
            *disposition = if taken { 1 } else { 2 };
        }
        // Whose it is: LdrUnlockLoaderLock checks.
        *cookie = if taken { crate::sec::thread_id() } else { 0 };
    }
    status::SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn LdrUnlockLoaderLock(_flags: u32, cookie: u64) -> NtStatus {
    if cookie != 0 {
        if cookie != crate::sec::thread_id() || !owns_loader_lock() {
            return STATUS_INVALID_PARAMETER_1;
        }
        unsafe { crate::sec::RtlLeaveCriticalSection(loader_lock()) };
    }
    status::SUCCESS
}

/// The startup routine (src/exec/modules.rs) has told every module of the
/// process, and starts the program next: the lock DllMain took is let go.
#[no_mangle]
pub unsafe extern "system" fn LdrVeilStartupDone() {
    unsafe { crate::sec::RtlLeaveCriticalSection(loader_lock()) };
}

type DllEntry = unsafe extern "system" fn(u64, u32, usize) -> i32;
type TlsCallback = unsafe extern "system" fn(u64, u32, usize);

unsafe fn rd64(a: u64) -> u64 {
    unsafe { read_unaligned(a as *const u64) }
}

unsafe fn rd32(a: u64) -> u32 {
    unsafe { read_unaligned(a as *const u32) }
}

fn teb() -> u64 {
    let t: u64;
    unsafe { core::arch::asm!("mov {}, gs:[0x30]", out(reg) t, options(nostack, readonly)) };
    t
}

fn peb() -> u64 {
    unsafe { rd64(teb() + 0x60) }
}

fn heap() -> *mut crate::heap::Heap {
    unsafe { rd64(peb() + 0x30) as *mut crate::heap::Heap }
}

/// LDR entries from one of PEB.Ldr's lists: load order (`0x10`, every
/// module, the EXE first) or initialisation order (`0x30`, DLLs only).
fn modules(list: u64, mut f: impl FnMut(u64)) {
    let ldr = unsafe { rd64(peb() + 0x18) };
    if ldr == 0 {
        return;
    }
    let head = ldr + list;
    // The links sit at +0x00 (load order) and +0x20 (init order) in an entry.
    let link_offset = if list == LOAD_ORDER { 0 } else { 0x20 };
    let mut link = unsafe { rd64(head) };
    let mut guard = 0;
    while link != head && link != 0 && guard < 512 {
        f(link - link_offset);
        link = unsafe { rd64(link) };
        guard += 1;
    }
}

const LOAD_ORDER: u64 = 0x10;
const INIT_ORDER: u64 = 0x30;

// -----| hearing of DLLs |-----
//
// LdrRegisterDllNotification: a routine hears of each DLL once it's mapped and
// linked, before its DllMain runs, in the thread that loads it. DLLs aren't
// unloaded here (FreeLibrary), so nobody hears of that.

type DllHeard = unsafe extern "system" fn(u32, *const DllLoaded, usize);

/// LDR_DLL_LOADED_NOTIFICATION_DATA. The names are UNICODE_STRINGs.
#[repr(C)]
struct DllLoaded {
    flags: u32,
    full_name: u64,
    base_name: u64,
    base: u64,
    size: u32,
}

#[derive(Clone, Copy)]
struct Listener {
    /// What it was told to say it's done by; 0: nobody.
    cookie: u64,
    heard: Option<DllHeard>,
    context: usize,
}

const NO_LISTENER: Listener = Listener { cookie: 0, heard: None, context: 0 };
const MOST_LISTENERS: usize = 32;
/// Under the loader lock, as is what's below.
static mut LISTENERS: [Listener; MOST_LISTENERS] = [NO_LISTENER; MOST_LISTENERS];
static mut LAST_COOKIE: u64 = 0;
/// How many modules, in the order they were loaded, have been told of. (The
/// kernel makes the list again each time, but only ever adds to its end.)
static mut TOLD: usize = 0;

fn module_count() -> usize {
    let mut n = 0;
    modules(LOAD_ORDER, |_| n += 1);
    n
}

/// Take the loader lock, and let it go.
unsafe fn with_loader_lock<T>(f: impl FnOnce() -> T) -> T {
    unsafe { crate::sec::RtlEnterCriticalSection(loader_lock()) };
    let r = f();
    unsafe { crate::sec::RtlLeaveCriticalSection(loader_lock()) };
    r
}

/// LdrRegisterDllNotification(flags, routine, context, cookie*).
#[no_mangle]
pub unsafe extern "system" fn LdrRegisterDllNotification(flags: u32, heard: Option<DllHeard>, context: usize, cookie: *mut u64) -> NtStatus {
    if flags != 0 || heard.is_none() || cookie.is_null() {
        return status::INVALID_PARAMETER;
    }
    unsafe {
        with_loader_lock(|| {
            let all = &mut *core::ptr::addr_of_mut!(LISTENERS);
            if all.iter().all(|l| l.cookie == 0) {
                TOLD = module_count(); // Those there are aren't news.
            }
            let Some(free) = all.iter_mut().find(|l| l.cookie == 0) else { return status::NO_MEMORY };
            LAST_COOKIE += 1;
            *free = Listener { cookie: LAST_COOKIE, heard, context };
            *cookie = LAST_COOKIE;
            status::SUCCESS
        })
    }
}

/// LdrUnregisterDllNotification(cookie).
#[no_mangle]
pub unsafe extern "system" fn LdrUnregisterDllNotification(cookie: u64) -> NtStatus {
    unsafe {
        with_loader_lock(|| {
            let all = &mut *core::ptr::addr_of_mut!(LISTENERS);
            match all.iter_mut().find(|l| cookie != 0 && l.cookie == cookie) {
                Some(l) => {
                    *l = NO_LISTENER;
                    status::SUCCESS
                }
                None => status::DLL_NOT_FOUND,
            }
        })
    }
}

/// kernel32 has loaded a DLL, with what that needs, and none of their
/// DllMains has run. It holds the loader lock.
#[no_mangle]
pub unsafe extern "system" fn LdrVeilDllsLoaded() {
    const LOADED: u32 = 1;
    // Copied out: a routine may register another, or load a DLL.
    let listeners = || unsafe { *core::ptr::addr_of!(LISTENERS) };
    if listeners().iter().all(|l| l.cookie == 0) {
        return;
    }
    loop {
        let next = unsafe { TOLD };
        let (mut i, mut entry) = (0, 0);
        modules(LOAD_ORDER, |e| {
            if i == next {
                entry = e;
            }
            i += 1;
        });
        if entry == 0 {
            return;
        }
        unsafe { TOLD = next + 1 };
        let data = DllLoaded { flags: 0, full_name: entry + 0x48, base_name: entry + 0x58, base: unsafe { rd64(entry + 0x30) }, size: unsafe { rd32(entry + 0x40) } };
        for l in listeners().iter().filter(|l| l.cookie != 0) {
            // (Unless an earlier one's routine took it off.)
            if let (Some(heard), true) = (l.heard, listeners().iter().any(|n| n.cookie == l.cookie)) {
                unsafe { heard(LOADED, &data, l.context) };
            }
        }
    }
}

/// The module's IMAGE_TLS_DIRECTORY64, if it has one.
fn tls_directory(base: u64) -> Option<u64> {
    unsafe {
        let nt = base + rd32(base + 0x3C) as u64;
        let opt = nt + 0x18;
        if read_unaligned(opt as *const u16) != 0x20B || rd32(opt + 0x6C) <= 9 {
            return None;
        }
        let rva = rd32(opt + 0x70 + 9 * 8);
        (rva != 0).then(|| base + rva as u64)
    }
}

/// Run the module's TLS callbacks (absolute VAs, null-terminated).
fn tls_callbacks(base: u64, dir: u64, reason: u32) {
    let mut cb = unsafe { rd64(dir + 24) };
    if cb == 0 {
        return;
    }
    loop {
        let f = unsafe { rd64(cb) };
        if f == 0 {
            break;
        }
        unsafe { core::mem::transmute::<u64, TlsCallback>(f)(base, reason, 0) };
        cb += 8;
    }
}

/// Fill the empty slots of a thread's array: a copy of the TLS data of every
/// module that has an index and isn't there yet.
fn give_blocks(tls_array: *mut u64) {
    modules(LOAD_ORDER, |e| {
        let base = unsafe { rd64(e + 0x30) };
        if let Some(dir) = tls_directory(base) {
            unsafe {
                let (start, end, index_va, zero_fill) = (rd64(dir), rd64(dir + 8), rd64(dir + 16), rd32(dir + 32) as u64);
                let index = if index_va != 0 { rd32(index_va) as usize } else { usize::MAX };
                if index < TLS_ARRAY_SLOTS && *tls_array.add(index) == 0 {
                    let size = (end - start + zero_fill) as usize;
                    let block = crate::RtlAllocateHeap(heap(), 8, size.max(1));
                    if !block.is_null() {
                        core::ptr::copy_nonoverlapping(start as *const u8, block, (end - start) as usize);
                    }
                    *tls_array.add(index) = block as u64;
                }
            }
        }
    });
}

/// Give this thread its copy of every module's TLS data, then tell the
/// modules about it.
fn attach() {
    lock_tls();
    let tls_array = unsafe {
        crate::RtlAllocateHeap(heap(), 8, (TLS_ARRAY_SLOTS + 1) * 8) as *mut u64 // HEAP_ZERO_MEMORY
    };
    unsafe { *((teb() + 0x58) as *mut u64) = tls_array as u64 };
    if !tls_array.is_null() {
        give_blocks(tls_array);
        unsafe { *tls_array.add(TLS_ARRAY_SLOTS) = THREADS.load(Ordering::Relaxed) };
        THREADS.store(tls_array as u64, Ordering::Relaxed);
    }
    unlock_tls();
    notify(DLL_THREAD_ATTACH, false);
}

/// LoadLibrary is about to link a DLL.
#[no_mangle]
pub extern "system" fn LdrVeilTlsBegin() {
    lock_tls();
}

/// LoadLibrary has linked it: every thread running now gets a block for each
/// new module with TLS, before the module's own code runs.
#[no_mangle]
pub extern "system" fn LdrVeilTlsEnd() {
    if !heap().is_null() {
        let main = unsafe { rd64(peb() + nt_abi::layout::PEB_MAIN_TLS_ARRAY as u64) } as *mut u64;
        if !main.is_null() {
            give_blocks(main);
        }
        let mut array = THREADS.load(Ordering::Relaxed) as *mut u64;
        while !array.is_null() {
            give_blocks(array);
            array = unsafe { *array.add(TLS_ARRAY_SLOTS) } as *mut u64;
        }
    }
    unlock_tls();
}

/// TLS callbacks and DllMains, for `reason`: the DLLs in initialisation
/// order, then the EXE's TLS callbacks (all reversed if `backwards`).
fn notify(reason: u32, backwards: bool) {
    unsafe { crate::sec::RtlEnterCriticalSection(loader_lock()) };
    let mut entries = [0u64; 128];
    let mut n = 0;
    modules(INIT_ORDER, |e| {
        if n < entries.len() {
            entries[n] = e;
            n += 1;
        }
    });
    modules(LOAD_ORDER, |e| {
        if n < entries.len() && unsafe { rd32(e + 0x68) } & LDRP_IMAGE_DLL == 0 {
            entries[n] = e;
            n += 1;
        }
    });
    let order: &mut dyn Iterator<Item = &u64> = if backwards { &mut entries[..n].iter().rev() } else { &mut entries[..n].iter() };
    for &e in order {
        let base = unsafe { rd64(e + 0x30) };
        if let Some(dir) = tls_directory(base) {
            tls_callbacks(base, dir, reason);
        }
        let flags = unsafe { rd32(e + 0x68) };
        let entry = unsafe { rd64(e + 0x38) };
        if flags & LDRP_IMAGE_DLL != 0 && entry != 0 {
            unsafe { core::mem::transmute::<u64, DllEntry>(entry)(base, reason, 0) };
        }
    }
    unsafe { crate::sec::RtlLeaveCriticalSection(loader_lock()) };
}

/// Where the kernel starts every thread after the first.
#[no_mangle]
pub unsafe extern "system" fn RtlUserThreadStart(start: u64, param: u64, extra: u64) -> ! {
    attach();
    let f: unsafe extern "system" fn(u64, u64) -> u32 = unsafe { core::mem::transmute(start) };
    let code = unsafe { f(param, extra) };
    unsafe { RtlExitUserThread(code) }
}

/// End the calling thread with `code` (ExitThread).
#[no_mangle]
pub unsafe extern "system" fn RtlExitUserThread(code: u32) -> ! {
    notify(DLL_THREAD_DETACH, true);
    let array = unsafe { rd64(teb() + 0x58) } as *mut u64;
    if !array.is_null() {
        lock_tls();
        let main_field = (peb() + nt_abi::layout::PEB_MAIN_TLS_ARRAY as u64) as *mut u64;
        let is_main = unsafe { *main_field } == array as u64;
        if is_main {
            // Its array and first blocks are the loader's, not the heap's.
            unsafe { *main_field = 0 };
        } else {
            let mut at = THREADS.load(Ordering::Relaxed) as *mut u64;
            if at == array {
                THREADS.store(unsafe { *array.add(TLS_ARRAY_SLOTS) }, Ordering::Relaxed);
            } else {
                while !at.is_null() {
                    let next = unsafe { *at.add(TLS_ARRAY_SLOTS) } as *mut u64;
                    if next == array {
                        unsafe { *at.add(TLS_ARRAY_SLOTS) = *array.add(TLS_ARRAY_SLOTS) };
                        break;
                    }
                    at = next;
                }
            }
        }
        unlock_tls();
        unsafe { *((teb() + 0x58) as *mut u64) = 0 };
        if !is_main {
            for i in 0..TLS_ARRAY_SLOTS {
                let block = unsafe { *array.add(i) };
                if block != 0 {
                    unsafe { crate::RtlFreeHeap(heap(), 0, block as *mut u8) };
                }
            }
            unsafe { crate::RtlFreeHeap(heap(), 0, array as *mut u8) };
        }
    }
    loop {
        unsafe { crate::NtTerminateThread(nt_abi::CURRENT_THREAD, code as i32) };
    }
}

#[no_mangle]
pub extern "system" fn LdrShutdownThread() {
    notify(DLL_THREAD_DETACH, true);
}
