// -----| native calls: grants kept outside the app's abilities |-----
//
// NATIVE_ABI_DESIGN.md §10. Most grants are checked where they're used
// (sec.secret in process.rs, perf.writeback in file.rs, perf.cores in
// hw.rs). What lives here is what has to follow the abilities in force when
// they change: at start, at the end of a mode switch, and on
// veil_ability_drop.
//
// - perf.slice: the process's threads get long slices (kthread.rs), only
//   while the grant is in force.
// - perf.cores: its reserved CPUs (arch/smp.rs) go back once the grant isn't
//   in force.
// - perf.rings: its rings are suspended while the grant isn't in force
//   (ring.rs).
// - sec.cells: an app's cells lose what the app loses (they share its
//   mode state), and this runs for each of them too (cell.rs).
// - sec.secret: a switch to Security Mode wipes its secret memory (the
//   design's rule: whatever a program kept secret in Performance Mode
//   doesn't survive into Security Mode). The ranges stay its own and secret.

use alloc::string::String;
use veil_abi::{ability, status, Status};

use super::{log, VeilSubsystem};
use crate::sched::process::Process;

/// Bring what follows the abilities in line with those in force now.
/// `to_security`: a switch from Performance Mode to Security Mode just ended.
pub(super) fn refresh(proc: &Process, sub: &VeilSubsystem, to_security: bool) {
    let ab = sub.app.abilities();
    let pid = proc.pid;
    let slice = ab & ability::PERF_SLICE != 0;
    let had = crate::sched::kthread::long_slice(pid);
    if !crate::sched::kthread::set_long_slice(pid, slice) && slice {
        crate::serial_println!("[NATIVE] pid {}: no room for long slices (perf.slice); usual slices", pid);
    } else if had != slice {
        log::grant(proc, &sub.app, String::from(if slice { "long time slices (perf.slice)" } else { "usual time slices again" }));
    }
    if ab & ability::PERF_CORES == 0 {
        let freed = super::hw::unreserve(proc, sub);
        if freed != 0 {
            log::grant(proc, &sub.app, alloc::format!("reserved CPUs given back: {}", crate::arch::cpuinfo::format_cpus(freed)));
        }
    }
    // perf.memory: its memory comes in up front while in force; what came
    // in stays when it leaves force (native/process.rs mem_alloc).
    let up_front = ab & ability::PERF_MEMORY != 0;
    if crate::nt::demand::up_front(proc.cr3) != up_front {
        crate::nt::demand::set_up_front(proc.cr3, up_front);
        log::grant(proc, &sub.app, String::from(if up_front {
            "memory up front and in 2 MiB pages (perf.memory)"
        } else {
            "memory on demand and in 4 KiB pages again"
        }));
    }
    // perf.rings: suspended while it isn't in force.
    super::ring::refresh(proc, sub);
    // Its cells share its mode state: the same follows for them.
    super::cell::refresh_cells(sub, to_security);
    if to_security {
        let wiped = wipe_secrets(proc);
        if wiped != 0 {
            log::grant(proc, &sub.app, alloc::format!("secret memory wiped on the switch to Security Mode ({} KiB)", wiped / 1024));
        }
    }
}

/// The process has ended (its threads have all stopped): what it held.
/// Reaping calls this (mode::process_gone), so it holds for every process,
/// whatever ended it.
pub fn process_gone(pid: u32) {
    crate::sched::kthread::set_long_slice(pid, false);
    crate::arch::smp::release_reserved(pid);
    for p in &SECRET_PIDS {
        let _ = p.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

// -----| who holds secret memory |-----
//
// The processes that have made secret memory, readable without a lock by
// the paths that copy a program's output into the kernel log (its console,
// nt/console.rs): that log ends up in crash reports, and the text may come
// from the secret memory. Their output still shows; it just isn't logged.

use core::sync::atomic::{AtomicU32, Ordering};

const SECRET_SLOTS: usize = 64;
static SECRET_PIDS: [AtomicU32; SECRET_SLOTS] = [const { AtomicU32::new(0) }; SECRET_SLOTS];

/// Note `pid` as holding secret memory, before it makes any. False if the
/// table is full: it then can't have any (its output couldn't be kept out).
pub(super) fn note_secret(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if holds_secret(pid) {
        return true;
    }
    if SECRET_PIDS.iter().any(|p| p.compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire).is_ok()) {
        crate::serial_println!("[NATIVE] pid {} holds secret memory: its console output is no longer logged", pid);
        return true;
    }
    false
}

/// `pid` has made secret memory (and hasn't ended).
pub fn holds_secret(pid: u32) -> bool {
    pid != 0 && SECRET_PIDS.iter().any(|p| p.load(Ordering::Acquire) == pid)
}

/// Zero every page of the process's secret memory; the bytes wiped.
/// Written through the physical map, so the process's own tables are only
/// read (and SMAP doesn't apply).
fn wipe_secrets(proc: &Process) -> u64 {
    let ranges = proc.vad.lock().secret_ranges();
    if ranges.is_empty() {
        return 0;
    }
    let offset = crate::mm::memory::get_phys_mem_offset().as_u64();
    let mut wiped = 0u64;
    crate::mm::address_space::with(proc.cr3, || {
        for &(a, b) in &ranges {
            let mut page = a & !0xFFF;
            while page < b {
                if let Some((phys, _)) = crate::mm::memory::translate_with_flags(page) {
                    let frame = phys & !0xFFF;
                    unsafe { core::ptr::write_bytes((offset + frame) as *mut u8, 0, 4096) };
                    wiped += 4096;
                }
                page += 4096;
            }
        }
    });
    wiped
}

/// veil_ability_drop(abilities) (sec.drop): give up `bits` for good, in
/// both profiles. Bits it doesn't have are fine (dropping is idempotent),
/// but they must be defined. sec.drop itself can be dropped too.
pub fn drop_abilities(sub: &VeilSubsystem, proc: &Process, bits: u64) -> Result<Status, Status> {
    if bits & !ability::ALL != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    sub.need(proc, ability::SEC_DROP, "dropping abilities")?;
    let had = sub.app.abilities();
    sub.app.drop_abilities(bits);
    let gone = had & bits;
    log::grant(
        proc,
        &sub.app,
        alloc::format!("dropped for good: {}; in force now: {}", super::ability_names(bits), super::ability_names(sub.app.abilities())),
    );
    if gone != 0 {
        refresh(proc, sub, false);
    }
    Ok(status::OK)
}
