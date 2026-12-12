// -----| native calls: the process and its memory |-----

use veil_abi::{prot, status, Status};
use x86_64::structures::paging::PageTableFlags as F;

use super::{log, put, App};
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
        (true, true) if app.performance => Ok((0x40, base | F::WRITABLE)), // PAGE_EXECUTE_READWRITE
        (true, true) => {
            log::refused_wx(proc, app);
            Err(status::DENIED)
        }
    }
}

fn vad_status(nt: u64) -> Status {
    if nt == crate::nt::objects::STATUS_NO_MEMORY { status::NO_MEMORY } else { status::INVALID_ARGUMENT }
}

/// veil_mem_alloc(size, protect, out).
pub fn mem_alloc(proc: &Process, app: &App, size: u64, protect: u32, out: u64) -> Result<Status, Status> {
    if !crate::mm::memory::user_ptr_writable(out, 8) {
        return Err(status::BAD_POINTER);
    }
    if size == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if size > MAX_ALLOC {
        return Err(status::NO_MEMORY);
    }
    let (nt_protect, flags) = protection(proc, app, protect)?;
    let base = proc.vad.lock().alloc_private(size as usize, nt_protect, flags).map_err(vad_status)?;
    if let Err(e) = put(out, base) {
        // `out` went away since it was checked (another thread freed it):
        // nobody would learn the address, so give the memory back.
        let _ = mem_free(proc, base);
        return Err(e);
    }
    Ok(status::OK)
}

/// veil_mem_free(base): only a region veil_mem_alloc gave (the loader's
/// image, stack and environment pages are its own).
pub fn mem_free(proc: &Process, base: u64) -> Result<Status, Status> {
    let (size, frames) = proc.vad.lock().free_private(base).map_err(vad_status)?;
    // The app's other threads, on other CPUs, may have the pages in their
    // TLBs: they forget them before the frames can go to anyone else.
    crate::arch::smp::tlb_shootdown(proc.cr3, base, base + size as u64);
    for f in frames {
        crate::mm::memory::deallocate_frame(f);
    }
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
