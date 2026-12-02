// What a driver called, for `DRIVER TRACE`: while tracing is on, each
// function a driver imports is bound to a small stub that notes the call
// (which import, its first three arguments) in a ring and then jumps to the
// real function with every register and the stack as they were. When a
// driver fails (DriverEntry, StartDevice), the last calls show what it was
// doing: the request VEILOS refused is usually among the last few.
//
// Return values aren't noted: catching them needs the stub to sit between
// the function and its caller, which moves the stack arguments.
//
// The ring takes no lock (drivers call in from interrupts and DPCs too);
// entries written while it is read can come out torn, which a log can bear.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

/// The imports given stubs: (dll, name).
static NAMES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
const RING: usize = 4096;
struct Entry {
    seq: AtomicU64,
    what: AtomicU64,
    a: [AtomicU64; 3],
    /// Calls of the same import straight after this one (a driver that
    /// converts a string a character at a time would fill the ring).
    again: AtomicU64,
    /// The CPU that made the call.
    cpu: AtomicU64,
}
#[allow(clippy::declare_interior_mutable_const)]
const EMPTY: Entry = Entry {
    seq: AtomicU64::new(0),
    what: AtomicU64::new(0),
    a: [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)],
    again: AtomicU64::new(0),
    cpu: AtomicU64::new(0),
};
static ENTRIES: [Entry; RING] = [EMPTY; RING];
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Calls in all, repeats included.
static CALLS: AtomicU64 = AtomicU64::new(0);

extern "win64" fn record(what: u64, a0: u64, a1: u64, a2: u64) {
    CALLS.fetch_add(1, Ordering::Relaxed);
    let last = NEXT.load(Ordering::Relaxed);
    if last > 0 {
        let e = &ENTRIES[((last - 1) as usize) % RING];
        if e.seq.load(Ordering::Acquire) == last && e.what.load(Ordering::Relaxed) == what {
            e.again.fetch_add(1, Ordering::Relaxed);
            return;
        }
    }
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let e = &ENTRIES[(n as usize) % RING];
    e.what.store(what, Ordering::Relaxed);
    e.a[0].store(a0, Ordering::Relaxed);
    e.a[1].store(a1, Ordering::Relaxed);
    e.a[2].store(a2, Ordering::Relaxed);
    e.again.store(0, Ordering::Relaxed);
    e.cpu.store(crate::arch::smp::cpu_index() as u64, Ordering::Relaxed);
    e.seq.store(n + 1, Ordering::Release);
}

/// A stub for `addr`, the function `dll!name`: notes the call, then jumps
/// there. None if the pool is out (the import is bound directly then).
pub fn wrap(dll: &str, name: &str, addr: u64) -> Option<u64> {
    let what = {
        let mut names = NAMES.lock();
        match names.iter().position(|(d, n)| d == dll && n == name) {
            Some(i) => i,
            None => {
                names.push((String::from(dll), String::from(name)));
                names.len() - 1
            }
        }
    } as u64;
    let mut c: Vec<u8> = Vec::with_capacity(96);
    // push rax, rcx, rdx, r8, r9, r10, r11: whatever the callee reads in
    // them (rax for __chkstk, r10 for system-call stubs) survives. Seven
    // pushes on a stack that was 8 mod 16 leave it 16-aligned.
    c.extend_from_slice(&[0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]);
    c.extend_from_slice(&[0x48, 0x83, 0xEC, 0x20]); // sub rsp, 32 (home space)
    c.extend_from_slice(&[0x4D, 0x89, 0xC1]); // mov r9, r8
    c.extend_from_slice(&[0x49, 0x89, 0xD0]); // mov r8, rdx
    c.extend_from_slice(&[0x48, 0x89, 0xCA]); // mov rdx, rcx
    c.extend_from_slice(&[0x48, 0xB9]); // mov rcx, what
    c.extend_from_slice(&what.to_le_bytes());
    c.extend_from_slice(&[0x48, 0xB8]); // mov rax, record
    c.extend_from_slice(&(record as usize as u64).to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xD0]); // call rax
    c.extend_from_slice(&[0x48, 0x83, 0xC4, 0x20]); // add rsp, 32
    c.extend_from_slice(&[0x41, 0x5B, 0x41, 0x5A, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59, 0x58]);
    c.extend_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]); // jmp [rip]
    c.extend_from_slice(&addr.to_le_bytes());
    // The pool is mapped executable (pool.rs).
    let p = super::pool::alloc(c.len(), 16);
    if p.is_null() {
        return None;
    }
    unsafe { core::ptr::copy_nonoverlapping(c.as_ptr(), p, c.len()) };
    Some(p as u64)
}

/// Forget the calls so far (a driver is about to start).
pub fn clear() {
    NEXT.store(0, Ordering::Relaxed);
    CALLS.store(0, Ordering::Relaxed);
    for e in ENTRIES.iter() {
        e.seq.store(0, Ordering::Relaxed);
    }
}

/// Calls too common to say much about what a driver was doing: left out
/// of a dump (counted), so the ones that matter fit in the kernel log.
const ROUTINE: &[&str] = &[
    "KeGetCurrentIrql", "KfRaiseIrql", "KeLowerIrql", "KeGetCurrentProcessorNumberEx",
    "ExFreePoolWithTag", "ExFreePool", "ExDeleteResourceLite",
    "KeAcquireInStackQueuedSpinLock", "KeReleaseInStackQueuedSpinLock",
    "KeAcquireSpinLockRaiseToDpc", "KeReleaseSpinLock",
    "ExAcquireResourceExclusiveLite", "ExAcquireResourceSharedLite", "ExReleaseResourceLite",
    "KeEnterCriticalRegion", "KeLeaveCriticalRegion", "RtlAnsiCharToUnicodeChar",
];

/// Log the last `n` calls (oldest first; repeats of one import folded, the
/// ROUTINE ones left out) to the serial log.
pub fn dump(why: &str, n: usize) {
    let total = NEXT.load(Ordering::Acquire);
    if total == 0 {
        return;
    }
    let names = NAMES.lock();
    let n = (n.min(RING) as u64).min(total);
    crate::serial_println!(
        "[NTOS] {}: the last {} of {} calls into VEILOS (routine ones left out):",
        why, n, CALLS.load(Ordering::Relaxed)
    );
    let mut skipped = 0u64;
    // Runs of one import (with routine calls between) print once.
    let (mut last, mut run) = (usize::MAX, 0u64);
    let end_run = |run: u64| {
        if run > 0 {
            crate::serial_println!("[NTOS]     ... and {} more of these", run);
        }
    };
    for k in total - n..total {
        let e = &ENTRIES[(k as usize) % RING];
        if e.seq.load(Ordering::Acquire) != k + 1 {
            continue; // overwritten while being read
        }
        let w = e.what.load(Ordering::Relaxed) as usize;
        let name = names.get(w).map_or("?", |(_, n)| n.as_str());
        let again = e.again.load(Ordering::Relaxed);
        if ROUTINE.contains(&name) {
            skipped += 1 + again;
            continue;
        }
        if w == last {
            run += 1 + again;
            skipped = 0;
            continue;
        }
        end_run(run);
        (last, run) = (w, 0);
        let more = if again > 0 { format!(", then {} more", again) } else { String::new() };
        let gap = if skipped > 0 { format!(" [{} routine]", skipped) } else { String::new() };
        skipped = 0;
        crate::serial_println!(
            "[NTOS]   {}({:#x}, {:#x}, {:#x}){}{}",
            name, e.a[0].load(Ordering::Relaxed), e.a[1].load(Ordering::Relaxed), e.a[2].load(Ordering::Relaxed), more, gap
        );
    }
    end_run(run);
}

/// "last call NAME (+N repeats), CALLS calls": the newest call while
/// tracing, without allocating or waiting (the hang watchdog's banner).
pub fn write_latest(w: &mut dyn core::fmt::Write) {
    let total = NEXT.load(Ordering::Acquire);
    if total == 0 {
        let _ = w.write_str("no traced calls (DRIVER TRACE off?)");
        return;
    }
    let e = &ENTRIES[((total - 1) as usize) % RING];
    let what = e.what.load(Ordering::Relaxed) as usize;
    let again = e.again.load(Ordering::Relaxed);
    let calls = CALLS.load(Ordering::Relaxed);
    match NAMES.try_lock() {
        Some(names) => {
            let name = names.get(what).map_or("?", |(_, n)| n.as_str());
            let _ = write!(w, "last call {}", name);
        }
        None => {
            let _ = write!(w, "last call #{}", what);
        }
    }
    if again > 0 {
        let _ = write!(w, " (+{} repeats)", again);
    }
    let _ = write!(w, ", {} calls", calls);
}

/// The last `n` calls (routine ones left out, repeats folded) into `w`,
/// without allocating: for the crash report of a hang.
pub fn write_last(w: &mut dyn core::fmt::Write, n: usize) {
    let total = NEXT.load(Ordering::Acquire);
    if total == 0 {
        return;
    }
    let Some(names) = NAMES.try_lock() else { return };
    let from = total.saturating_sub(n.min(RING) as u64);
    let _ = write!(w, "The driver's last calls into VEILOS ({} in all, routine ones left out):\n", CALLS.load(Ordering::Relaxed));
    for k in from..total {
        let e = &ENTRIES[(k as usize) % RING];
        if e.seq.load(Ordering::Acquire) != k + 1 {
            continue;
        }
        let name = names.get(e.what.load(Ordering::Relaxed) as usize).map_or("?", |(_, n)| n.as_str());
        if ROUTINE.contains(&name) {
            continue;
        }
        let _ = write!(
            w,
            "  {}({:#x}, {:#x}, {:#x})",
            name, e.a[0].load(Ordering::Relaxed), e.a[1].load(Ordering::Relaxed), e.a[2].load(Ordering::Relaxed)
        );
        let again = e.again.load(Ordering::Relaxed);
        if again > 0 {
            let _ = write!(w, ", then {} more", again);
        }
        let _ = w.write_str("\n");
    }
    // A driver polling in a loop of routine calls: all of them, with the
    // CPU that made each, and each CPU's newest.
    let _ = w.write_str("All of the last 24, with the CPU:\n");
    for k in total.saturating_sub(24)..total {
        let e = &ENTRIES[(k as usize) % RING];
        if e.seq.load(Ordering::Acquire) != k + 1 {
            continue;
        }
        let name = names.get(e.what.load(Ordering::Relaxed) as usize).map_or("?", |(_, n)| n.as_str());
        let _ = write!(w, "  CPU {}: {}({:#x}, {:#x})", e.cpu.load(Ordering::Relaxed), name, e.a[0].load(Ordering::Relaxed), e.a[1].load(Ordering::Relaxed));
        let again = e.again.load(Ordering::Relaxed);
        if again > 0 {
            let _ = write!(w, ", then {} more", again);
        }
        let _ = w.write_str("\n");
    }
    let mut seen = 0u64;
    for back in 0..(RING as u64).min(total) {
        let k = total - 1 - back;
        let e = &ENTRIES[(k as usize) % RING];
        if e.seq.load(Ordering::Acquire) != k + 1 {
            continue;
        }
        let cpu = e.cpu.load(Ordering::Relaxed);
        if cpu >= 64 || seen & (1 << cpu) != 0 {
            continue;
        }
        seen |= 1 << cpu;
        let name = names.get(e.what.load(Ordering::Relaxed) as usize).map_or("?", |(_, n)| n.as_str());
        let _ = write!(w, "CPU {}'s newest call: {} ({} entries back, then {} more)\n", cpu, name, back, e.again.load(Ordering::Relaxed));
    }
}

/// Calls noted so far (the next entry's number): with `what_at`, what code
/// that can't take a lock or allocate (an interrupt routine) called.
pub fn seq() -> u64 {
    NEXT.load(Ordering::Acquire)
}

/// The import entry `n` (a `seq` value) called, if it's still in the ring.
pub fn what_at(n: u64) -> Option<u64> {
    let e = &ENTRIES[(n as usize) % RING];
    (e.seq.load(Ordering::Acquire) == n + 1).then(|| e.what.load(Ordering::Relaxed))
}

/// Entry `n`'s first three arguments, if it's still in the ring.
pub fn args_at(n: u64) -> Option<[u64; 3]> {
    let e = &ENTRIES[(n as usize) % RING];
    (e.seq.load(Ordering::Acquire) == n + 1).then(|| core::array::from_fn(|i| e.a[i].load(Ordering::Relaxed)))
}

/// The CPU entry `n` was called on, if it's still in the ring.
pub fn cpu_at(n: u64) -> Option<u64> {
    let e = &ENTRIES[(n as usize) % RING];
    (e.seq.load(Ordering::Acquire) == n + 1).then(|| e.cpu.load(Ordering::Relaxed))
}

/// An import's name by its number (`what_at`), for the log.
pub fn name_of(what: u64) -> alloc::string::String {
    NAMES.lock().get(what as usize).map_or_else(|| format!("#{}", what), |(_, n)| n.clone())
}
