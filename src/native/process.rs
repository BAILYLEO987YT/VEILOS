// -----| native calls: the process and its memory |-----

use veil_abi::{ability, prot, status, Status};
use x86_64::structures::paging::PageTableFlags as F;

use super::{log, mesh::Budget, put, App};
use crate::sched::process::Process;

/// veil_exit: the process ends with `code`. Teardown (and the activity log's
/// line for it) is loader::on_process_exit, as for any other end.
pub fn exit(proc: &Process, app: &App, code: i32) -> ! {
    crate::serial_println!("[NATIVE] pid {} ({}) exits with code {}", proc.pid, app.id, code);
    crate::nt::process::kill_process(proc, code);
    unsafe { crate::exec::loader::return_from_usermode() }
}

/// The largest single allocation: far beyond any machine VEILOS runs on, it
/// only keeps the size arithmetic from overflowing.
const MAX_ALLOC: u64 = 1 << 40;

/// A VEIL_PROT_* value as a PAGE_* value (what the VAD records, and what
/// a Windows program's VirtualQuery would show) and page-table flags. Memory
/// is always readable (no-access pages would be unmapped yet still own their
/// frames). Data is never executable (NX), and writable code is refused
/// while the app runs in Security Mode (W^X); writing code and then making
/// it executable stays allowed.
fn protection(proc: &Process, app: &App, protect: u32) -> Result<(u32, F), Status> {
    if protect & !(prot::READ | prot::WRITE | prot::EXECUTE) != 0 || protect & prot::READ == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let base = F::PRESENT | F::USER_ACCESSIBLE;
    match (protect & prot::WRITE != 0, protect & prot::EXECUTE != 0) {
        (false, false) => Ok((0x02, base | F::NO_EXECUTE)),           // PAGE_READONLY
        (true, false) => Ok((0x04, base | F::WRITABLE | F::NO_EXECUTE)), // PAGE_READWRITE
        (false, true) => Ok((0x20, base)),                             // PAGE_EXECUTE_READ
        (true, true) if app.performance() => Ok((0x40, base | F::WRITABLE)), // PAGE_EXECUTE_READWRITE
        (true, true) => {
            log::refused_wx(proc, app);
            Err(status::DENIED)
        }
    }
}

fn vad_status(nt: u64) -> Status {
    use crate::nt::objects::{STATUS_ACCESS_DENIED, STATUS_NO_MEMORY};
    match nt {
        STATUS_NO_MEMORY => status::NO_MEMORY,
        // A sealed region (veil_mem_seal), or a page a seal refuses.
        STATUS_ACCESS_DENIED => status::DENIED,
        _ => status::INVALID_ARGUMENT,
    }
}

/// veil_mem_alloc(size, protect, out).
/// VEIL_MEM_SECRET in `protect` (sec.secret, checked by the caller) makes it
/// secret memory: never code, recorded in the VAD from the moment it exists.
/// A process with a memory limit (a mesh kernel run, a cell: `run`)
/// allocates within its budget: whole pages charged here, given back by
/// mem_free.
pub fn mem_alloc(proc: &Process, app: &App, run: Option<&Budget>, size: u64, protect: u32, out: u64) -> Result<Status, Status> {
    if !crate::mm::memory::user_ptr_writable(out, 8) {
        return Err(status::BAD_POINTER);
    }
    if size == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if size > MAX_ALLOC {
        return Err(status::NO_MEMORY);
    }
    let secret = protect & prot::SECRET != 0;
    if secret && protect & prot::EXECUTE != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let (nt_protect, flags) = protection(proc, app, protect & !prot::SECRET)?;
    if secret && !super::grants::note_secret(proc.pid) {
        return Err(status::NO_MEMORY);
    }
    let pages = size.next_multiple_of(4096);
    if let Some(r) = run {
        if !r.charge(pages) {
            crate::serial_println!("[NATIVE] pid {}: over its memory limit of {} MiB ({} more bytes asked)", proc.pid, r.max() >> 20, pages);
            return Err(status::NO_MEMORY);
        }
    }
    let mut stale = crate::nt::memory::StaleTlb::new();
    let made = {
        let mut vad = proc.vad.lock();
        // perf.memory: whole 2 MiB of it in 2 MiB pages, where free 2 MiB
        // runs of memory are left (nt/memory.rs alloc_private_large).
        let made = if app.abilities() & ability::PERF_MEMORY != 0 && size >= crate::mm::memory::LARGE_PAGE {
            vad.alloc_private_large(size as usize, nt_protect, flags, &mut stale).map(|(b, large)| {
                crate::trace_println!("[NATIVE] pid {}: {} bytes at {:#x}, {} in 2 MiB pages", proc.pid, size, b, large);
                b
            })
        } else {
            vad.alloc_private(size as usize, nt_protect, flags)
        };
        if let (true, Ok(b)) = (secret, &made) {
            vad.mark_secret(*b, size);
        }
        made
    };
    // Page tables a 2 MiB page replaced, once every CPU has forgotten them.
    stale.finish(proc.cr3);
    let base = match made {
        Ok(b) => b,
        Err(e) => {
            if let Some(r) = run {
                r.release(pages);
            }
            return Err(vad_status(e));
        }
    };
    if let Err(e) = put(out, base) {
        // `out` went away since it was checked (another thread freed it):
        // nobody would learn the address, so give the memory back.
        let _ = mem_free(proc, run, base);
        return Err(e);
    }
    Ok(status::OK)
}

/// veil_mem_free(base): only a region veil_mem_alloc gave (the loader's
/// image, stack and environment pages are its own).
pub fn mem_free(proc: &Process, run: Option<&Budget>, base: u64) -> Result<Status, Status> {
    let (size, frames) = proc.vad.lock().free_private(base).map_err(vad_status)?;
    if let Some(r) = run {
        r.release((size as u64).next_multiple_of(4096));
    }
    // The app's other threads, on other CPUs, may have the pages in their
    // TLBs: they forget them before the frames can go to anyone else.
    crate::arch::smp::tlb_shootdown(proc.cr3, base, base + size as u64);
    for f in frames {
        crate::mm::memory::deallocate_frame(f);
    }
    Ok(status::OK)
}

/// veil_mem_seal(base, size) (sec.seal, checked by the caller): the pages'
/// protection is fixed until the process ends, and the region can't be
/// freed. Pages that are writable and executable can't be sealed.
/// veil_mem_stats(out).
pub fn mem_stats(proc: &Process, app: &App, out: u64) -> Result<Status, Status> {
    let size: u32 = super::get(out)?;
    if (size as usize) < core::mem::size_of::<veil_abi::MemStats>() {
        return Err(status::TOO_SMALL);
    }
    // Page tables are only freed with the address space, so they can be
    // walked while its other threads run; the VAD lock keeps its regions
    // from changing under the count.
    let (resident, large) = {
        let _vad = proc.vad.lock();
        crate::mm::memory::user_page_bytes(proc.cr3)
    };
    let stats = veil_abi::MemStats {
        size: core::mem::size_of::<veil_abi::MemStats>() as u32,
        flags: if app.abilities() & ability::PERF_MEMORY != 0 { veil_abi::mem_stats::UP_FRONT } else { 0 },
        resident,
        large,
        faults: crate::nt::demand::faults(proc.cr3),
        reserved: 0,
    };
    put(out, stats).map(|()| status::OK)
}

pub fn mem_seal(proc: &Process, app: &App, base: u64, size: u64) -> Result<Status, Status> {
    if size == 0 || size > MAX_ALLOC || base & 0xFFF != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let end = base + size.next_multiple_of(4096);
    if !proc.vad.lock().can_seal(base, end) {
        return Err(status::INVALID_ARGUMENT);
    }
    // An image's pages not read from its file yet are brought in first: a
    // seal is checked against the pages as mapped. (No VAD lock is held:
    // bringing a page in reads the disk.)
    let mut page = base;
    while page < end {
        if !crate::mm::memory::is_mapped(page) {
            crate::nt::demand::fault_in(page);
        }
        page += 4096;
    }
    proc.vad.lock().seal(base, size).map_err(vad_status)?;
    log::grant(proc, app, alloc::format!("sealed {:#x}+{:#x}", base, size.next_multiple_of(4096)));
    Ok(status::OK)
}

/// veil_mem_protect(base, size, protect).
pub fn mem_protect(proc: &Process, app: &App, base: u64, size: u64, protect: u32) -> Result<Status, Status> {
    if size == 0 || size > MAX_ALLOC {
        return Err(status::INVALID_ARGUMENT);
    }
    let (nt_protect, flags) = protection(proc, app, protect)?;
    proc.vad.lock().protect_private(base, size as usize, nt_protect, flags).map_err(vad_status)?;
    // A permission taken away holds on the other CPUs once they've flushed.
    crate::arch::smp::tlb_shootdown(proc.cr3, base, base + size.next_multiple_of(4096));
    Ok(status::OK)
}
