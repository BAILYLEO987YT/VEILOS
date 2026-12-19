// -----| native calls: threads, crews, wait/wake, topology |-----
//
// A native app's thread is a ThreadObj like a Windows program's (nt/
// process.rs): its own kernel thread, stack and TEB, started at veil.dll's
// VeilThreadStart(entry, arg, worker), which the loader found
// (`process.thread_entry`), with TLS blocks of its own. It can be pinned to a
// CPU for its life (NATIVE_ABI_DESIGN.md §4): that needs the crew ability,
// and CPU 0, where the desktop runs, also crew.all_cpus. A crew is one
// pinned thread per CPU, started together; the work-stealing that keeps
// them busy is veil.dll's, in user mode.
//
// In a Windows program (the bridge, NATIVE_ABI_DESIGN.md §8) the process's
// thread entry is ntdll's RtlUserThreadStart(start, param, extra), which
// takes the same three values: it gives the thread its TLS and tells the
// DLLs (DLL_THREAD_ATTACH), calls entry(arg, worker), and ends the thread
// as ExitThread does, so the kernel copies no TLS blocks for it.
//
// veil_wait / veil_wake are sched/futex.rs on the app's own addresses; a
// join waits the same way on the thread's `done` flag, which
// nt::process::thread_stopped wakes.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use veil_abi::{ability, cpu_flags, status, CpuInfo, CrewSpec, Handle, Status, Topology, CPU_ANY};

use super::{deadline, get, put, Object, VeilSubsystem};
use crate::nt::process::ThreadObj;
use crate::sched::futex::{self, Key, Waited};
use crate::sched::process::Process;

/// A crew's workers, in worker order.
pub struct Crew {
    workers: Vec<Arc<ThreadObj>>,
}

/// The CPUs running, as a mask (CPU n: bit n).
fn online() -> u64 {
    crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire)
}

/// The CPUs the app may pin threads to: none without the crew ability;
/// with it its placement (hw.rs) if it has one, else every CPU but 0, and
/// CPU 0 too with crew.all_cpus. Never a CPU reserved for another
/// program (perf.cores).
fn allowed(sub: &VeilSubsystem, pid: u32) -> u64 {
    super::hw::pinnable(sub, pid)
}

/// Ok if the app may pin threads to every CPU in `cpus` (online ones);
/// a refusal is logged. With a placement, the CPUs must be in it (the user's
/// placement beats the app's own pins); CPU 0 is in one only where the app
/// has crew.all_cpus or the user put it there.
fn may_pin(sub: &VeilSubsystem, proc: &Process, cpus: u64) -> Result<(), Status> {
    sub.need(proc, ability::CREW, "pinning threads to CPUs")?;
    // A CPU another program reserved (perf.cores) is its alone.
    let taken = cpus & online() & !crate::arch::smp::usable_by(proc.pid);
    if taken != 0 {
        let target = alloc::format!("CPUs {}", crate::arch::cpuinfo::format_cpus(taken));
        super::log::refused(proc, &sub.app, ability::CREW, &target, "reserved for another program", false);
        return Err(status::BUSY);
    }
    let placed = *sub.placement.lock();
    if placed.cpus != 0 {
        if cpus & !placed.cpus != 0 {
            let why = if placed.source == veil_abi::place_source::USER {
                "outside the CPUs the user placed it on"
            } else {
                "outside its placement"
            };
            let target = alloc::format!("CPUs {}", crate::arch::cpuinfo::format_cpus(cpus & !placed.cpus));
            super::log::refused(proc, &sub.app, ability::CREW, &target, why, true);
            return Err(status::DENIED);
        }
        return Ok(());
    }
    if cpus & 1 != 0 {
        sub.need(proc, ability::CREW_ALL_CPUS, "CPU 0")?;
    }
    Ok(())
}

/// A new thread of the app at `entry(arg, worker)`, not started.
fn new_thread(sub: &VeilSubsystem, proc: &Arc<Process>, entry: u64, arg: u64, worker: u64) -> Result<Arc<ThreadObj>, Status> {
    let start = proc.thread_entry.load(Ordering::Acquire);
    if start == 0 {
        // veil.dll (ntdll.dll for a Windows program) isn't loaded, or is
        // older than this kernel.
        return Err(status::NOT_IMPLEMENTED);
    }
    if entry == 0 || entry >= 0x0000_8000_0000_0000 {
        return Err(status::INVALID_ARGUMENT);
    }
    crate::nt::process::new_thread(proc, start, [entry, arg, worker], 0, !sub.windows, false).map_err(|s| {
        if s == nt_abi::status::NO_MEMORY { status::NO_MEMORY } else { status::INVALID_ARGUMENT }
    })
}

/// Start `t` (already in `proc.threads`) on `cpu`, or the least busy CPU.
fn run(proc: &Arc<Process>, t: &Arc<ThreadObj>, cpu: Option<usize>) {
    proc.live_threads.fetch_add(1, Ordering::AcqRel);
    match cpu {
        Some(c) => crate::nt::process::run_thread_on(c, proc.clone(), t.clone()),
        None => crate::nt::process::start_thread(proc.clone(), t.clone()),
    }
}

/// What a thread costs a memory budget (a mesh kernel run's, a cell's).
const KERNEL_THREAD_COST: u64 = 0x10_0000 + 0x2000;

/// veil_thread_start(entry, arg, cpu, out).
pub fn start(sub: &VeilSubsystem, proc: &Arc<Process>, entry: u64, arg: u64, cpu: u32, out: u64) -> Result<Status, Status> {
    if !crate::mm::memory::user_ptr_writable(out, 8) {
        return Err(status::BAD_POINTER);
    }
    let cpu = if cpu == CPU_ANY {
        None
    } else {
        let c = cpu as usize;
        if c >= veil_abi::MAX_CPUS || online() & (1u64 << c) == 0 {
            return Err(status::INVALID_ARGUMENT);
        }
        may_pin(sub, proc, 1u64 << c)?;
        Some(c)
    };
    // A budgeted process's threads come out of its memory budget: a stack
    // (1 MiB, nt::process) and a TEB each, for the rest of its run.
    if let Some(r) = sub.budget.as_ref() {
        if !r.charge(KERNEL_THREAD_COST) {
            return Err(status::NO_MEMORY);
        }
    }
    let t = match new_thread(sub, proc, entry, arg, 0) {
        Ok(t) => t,
        Err(e) => {
            if let Some(r) = sub.budget.as_ref() {
                r.release(KERNEL_THREAD_COST);
            }
            return Err(e);
        }
    };
    let handle = sub.handles.lock().insert(Object::Thread(t.clone())).ok_or(status::NO_MEMORY)?;
    proc.threads.lock().push(t.clone());
    run(proc, &t, cpu);
    if let Err(e) = put(out, handle) {
        // Nobody can join it now: it runs on, detached.
        sub.handles.lock().remove(handle);
        return Err(e);
    }
    Ok(status::OK)
}

/// veil_thread_exit(code): the calling thread ends (the app too, if it was
/// the last).
pub fn exit(proc: &Process, code: u32) -> ! {
    if let Some(t) = crate::nt::process::current_thread(proc) {
        let mut c = t.exit_code.lock();
        if c.is_none() {
            *c = Some(code);
        }
    }
    unsafe { crate::exec::loader::return_from_usermode() }
}

/// Sleep until `t` has stopped or `until` (TICKS). Ok(true) when it has.
fn wait_done(t: &ThreadObj, until: Option<u64>) -> bool {
    loop {
        match futex::wait(crate::nt::process::done_key(t), || Some(!t.done.load(Ordering::Acquire)), until) {
            Ok(Waited::Woken) | Ok(Waited::Changed) => {
                if t.done.load(Ordering::Acquire) {
                    return true;
                }
            }
            Ok(Waited::TimedOut) => return t.done.load(Ordering::Acquire),
            Ok(Waited::Stopped) | Err(()) => {
                // Asked to stop (the app is ending): that ends this call.
                crate::exec::loader::kill_if_requested();
                return t.done.load(Ordering::Acquire);
            }
        }
    }
}

/// veil_thread_join(thread, timeout_ms, code).
pub fn join(sub: &VeilSubsystem, proc: &Process, handle: Handle, timeout_ms: u64, code: u64) -> Result<Status, Status> {
    if code != 0 && !crate::mm::memory::user_ptr_writable(code, 4) {
        return Err(status::BAD_POINTER);
    }
    let t = match sub.handles.lock().get(handle) {
        Some(Object::Thread(t)) => t.clone(),
        _ => return Err(status::BAD_HANDLE),
    };
    if crate::nt::process::current_thread(proc).is_some_and(|me| me.tid == t.tid) {
        return Err(status::INVALID_ARGUMENT); // it would wait for itself forever
    }
    if !wait_done(&t, deadline(timeout_ms)) {
        return Err(status::TIMEOUT);
    }
    // Another thread may have joined or detached it meanwhile: then this
    // handle is gone, and so is this call's claim to it.
    sub.handles.lock().remove_if(handle, |o| matches!(o, Object::Thread(x) if Arc::ptr_eq(x, &t))).ok_or(status::BAD_HANDLE)?;
    if code != 0 {
        put(code, t.exit_code.lock().unwrap_or(0))?;
    }
    Ok(status::OK)
}

/// veil_thread_detach(thread).
pub fn detach(sub: &VeilSubsystem, handle: Handle) -> Result<Status, Status> {
    sub.handles.lock().remove_if(handle, |o| matches!(o, Object::Thread(_))).ok_or(status::BAD_HANDLE)?;
    Ok(status::OK)
}

/// veil_crew_create(spec, out): returns the number of workers.
pub fn crew_create(sub: &VeilSubsystem, proc: &Arc<Process>, spec: u64, out: u64) -> Result<Status, Status> {
    let size: u32 = get(spec)?;
    if (size as usize) < core::mem::size_of::<CrewSpec>() {
        return Err(status::TOO_SMALL);
    }
    let spec: CrewSpec = get(spec)?;
    if spec.flags != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_writable(out, 8) {
        return Err(status::BAD_POINTER);
    }
    sub.need(proc, ability::CREW, "starting a crew")?;
    let cpus = if spec.cpus == 0 { allowed(sub, proc.pid) } else { spec.cpus };
    if cpus & !online() != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    may_pin(sub, proc, cpus)?;

    // A budgeted process (a cell given `crew`) pays for every worker as for
    // a thread.
    let cost = KERNEL_THREAD_COST * cpus.count_ones() as u64;
    if let Some(r) = sub.budget.as_ref() {
        if !r.charge(cost) {
            return Err(status::NO_MEMORY);
        }
    }
    let refund = || {
        if let Some(r) = sub.budget.as_ref() {
            r.release(cost);
        }
    };
    // Every worker is made before any starts, so a failure leaves none.
    let mut workers = Vec::new();
    for (i, _cpu) in (0..veil_abi::MAX_CPUS).filter(|c| cpus & (1u64 << c) != 0).enumerate() {
        match new_thread(sub, proc, spec.entry, spec.arg, i as u64) {
            Ok(t) => workers.push(t),
            Err(e) => {
                refund();
                return Err(e);
            }
        }
    }
    let crew = Arc::new(Crew { workers });
    let handle = sub.handles.lock().insert(Object::Crew(crew.clone())).ok_or(status::NO_MEMORY)?;
    proc.threads.lock().extend(crew.workers.iter().cloned());
    for (t, cpu) in crew.workers.iter().zip((0..veil_abi::MAX_CPUS).filter(|c| cpus & (1u64 << c) != 0)) {
        run(proc, t, Some(cpu));
    }
    crate::serial_println!("[NATIVE] pid {}: crew of {} on CPUs {:#x}", proc.pid, crew.workers.len(), cpus);
    if let Err(e) = put(out, handle) {
        sub.handles.lock().remove(handle);
        return Err(e);
    }
    Ok(crew.workers.len() as Status)
}

/// veil_crew_destroy(crew): waits for every worker, then closes the handle.
pub fn crew_destroy(sub: &VeilSubsystem, handle: Handle) -> Result<Status, Status> {
    let crew = match sub.handles.lock().get(handle) {
        Some(Object::Crew(c)) => c.clone(),
        _ => return Err(status::BAD_HANDLE),
    };
    for t in &crew.workers {
        wait_done(t, None);
    }
    sub.handles.lock().remove_if(handle, |o| matches!(o, Object::Crew(_))).ok_or(status::BAD_HANDLE)?;
    Ok(status::OK)
}

/// The key `veil_wait` / `veil_wake` use for `addr` (4-byte aligned, in
/// the user half): the process's own, or in a cell's channel the channel's,
/// which the app and the cell share (cell.rs).
fn key(sub: &VeilSubsystem, proc: &Process, addr: u64) -> Result<Key, Status> {
    if addr & 3 != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if addr == 0 || addr >= 0x0000_8000_0000_0000 {
        return Err(status::BAD_POINTER);
    }
    Ok(super::cell::shared_key(sub, addr).unwrap_or(Key { space: proc.pid, addr }))
}

/// veil_wait(addr, expected, timeout_ms).
pub fn wait(sub: &VeilSubsystem, proc: &Process, addr: u64, expected: u32, timeout_ms: u64) -> Result<Status, Status> {
    let key = key(sub, proc, addr)?;
    // Also brings a page not touched yet in, so the look under the lock
    // doesn't have to.
    if !crate::mm::memory::user_ptr_ok(addr, 4) {
        return Err(status::BAD_POINTER);
    }
    let until = deadline(timeout_ms);
    match futex::wait(key, || crate::arch::usercopy::load_u32(addr).map(|v| v == expected), until) {
        Err(()) => Err(status::BAD_POINTER),
        Ok(Waited::Woken) | Ok(Waited::Changed) => Ok(status::OK),
        Ok(Waited::TimedOut) => Err(status::TIMEOUT),
        Ok(Waited::Stopped) => {
            crate::exec::loader::kill_if_requested();
            Ok(status::OK)
        }
    }
}

/// veil_wake(addr, count): how many it woke.
pub fn wake(sub: &VeilSubsystem, proc: &Process, addr: u64, count: u32) -> Result<Status, Status> {
    let key = key(sub, proc, addr)?;
    Ok(futex::wake(key, count) as Status)
}

/// veil_sys_topology(out).
pub fn topology(sub: &VeilSubsystem, pid: u32, out: u64) -> Result<Status, Status> {
    const SIZE: usize = core::mem::size_of::<Topology>();
    let size: u32 = get(out)?;
    if (size as usize) < SIZE {
        return Err(status::TOO_SMALL);
    }
    let bits = crate::arch::smp::topology_bits();
    let allowed = allowed(sub, pid);
    let mut t = Topology { size: SIZE as u32, allowed, ..Default::default() };
    let mut count = 0;
    for cpu in 0..veil_abi::MAX_CPUS {
        let Some(apic) = crate::arch::smp::apic_id_of(cpu) else { continue };
        let apic = apic as u64;
        let smt_mask = (1u64 << bits.smt_bits) - 1;
        let core_mask = (1u64 << (bits.package_shift - bits.smt_bits)) - 1;
        let mut flags = 0;
        if allowed & (1u64 << cpu) != 0 {
            flags |= cpu_flags::ALLOWED;
        }
        if cpu == 0 {
            flags |= cpu_flags::BOOT;
        }
        t.cpus[cpu] = CpuInfo {
            apic_id: apic as u32,
            package: (apic >> bits.package_shift) as u16,
            core: ((apic >> bits.smt_bits) & core_mask) as u16,
            thread: (apic & smt_mask) as u16,
            flags,
            reserved: 0,
        };
        count = cpu + 1;
    }
    t.count = count as u32;
    put(out, t)?;
    Ok(status::OK)
}

