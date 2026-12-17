// -----| native calls: rings shared with the kernel (perf.rings) |-----
//
// NATIVE_ABI_DESIGN.md §10. A ring is memory the app and the kernel both
// see: a header page with four indices (veil_abi::RingHeader), an array of
// requests the app writes (RingEntry) and an array of results the kernel
// writes (RingCompletion). The app writes entries and moves `sq_tail`; the
// kernel runs them in order, each through the same function as the call it
// names (so with the same checks and the same log), and adds a completion.
// Many requests then cost one veil_ring_enter, or, with a poller, none: a
// kernel thread on another CPU takes entries as they come.
//
// The memory is a section (nt/objects.rs SectionObject) the ring holds, mapped
// into the app as a view. The kernel reaches it through the physical map,
// never through the app's mapping, so the app unmapping or changing that
// can't make the kernel touch anything else, and the poller doesn't need
// the app's tables to read an index. What the app can write there (all of
// it) is only ever read once and checked: the kernel keeps its own copy of
// the indices it owns (`sq_head`, `cq_tail`, `flags`) and writes them out
// for the app to read.
//
// One taker at a time (`busy`): whoever runs entries (veil_ring_enter on any
// of the app's threads, or the poller) holds it, and looks at `sq_tail`
// again after letting go, so entries added meanwhile aren't left behind.
//
// The poller (`poll`) is a kernel thread on the app's page tables (the
// buffers an entry names are the app's), on an AP nothing has reserved. It
// runs entries, looks again for `poll_idle_ms`, then sets NEED_WAKEUP and
// sleeps on `sq_tail` (veil_ring_enter or veil_wake(&sq_tail) wakes it).
// The process doesn't end, and its tables aren't freed, until every poller
// has left them (`process_ending`).
//
// perf.rings is a Performance grant. While it isn't in force (Security
// Mode, or dropped) a ring is SUSPENDED: nothing is taken, veil_ring_enter
// says VEIL_DENIED and the poller sleeps. Entries wait for the grant to come
// back (`refresh`, from grants.rs).

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use veil_abi::{ability, ring, ring_flags, ring_op, ring_spec, status, Handle, RingCompletion, RingEntry, RingInfo, RingSpec, Status};

use super::{get, put, Object, VeilSubsystem};
use crate::nt::objects::SectionObject;
use crate::sched::futex::{self, Key, Waited};
use crate::sched::process::Process;

// Where the header's fields are (veil_abi::RingHeader).
const SQ_HEAD: u64 = 0;
const FLAGS: u64 = 4;
const ENTRIES: u64 = 8;
const COMPLETIONS: u64 = 12;
const SQ_TAIL: u64 = 64;
const CQ_HEAD: u64 = 128;
const CQ_TAIL: u64 = 192;

const ENTRY_SIZE: u64 = core::mem::size_of::<RingEntry>() as u64;
const COMPLETION_SIZE: u64 = core::mem::size_of::<RingCompletion>() as u64;

/// The poller's state.
const NO_POLLER: u8 = 0;
const POLLER_RUNS: u8 = 1;
const POLLER_GONE: u8 = 2;

pub struct Ring {
    pid: u32,
    /// Where the app sees it.
    base: u64,
    /// Its memory: held as long as the ring is, whatever the app's mapping.
    _section: Arc<SectionObject>,
    /// The physical address of each page.
    pages: Vec<u64>,
    entries: u32,
    completions: u32,
    /// Where the completions start.
    cq_at: u64,
    /// The kernel's own copies of what it writes in the header.
    sq_head: AtomicU32,
    cq_tail: AtomicU32,
    flags: AtomicU32,
    /// Someone is taking entries.
    busy: AtomicBool,
    /// Destroyed, or the app is ending: nothing more is taken.
    stop: AtomicBool,
    poller: AtomicU8,
    poll_cpu: AtomicU32,
    idle_ms: u32,
}

impl Ring {
    /// The kernel's address of byte `off` of the ring.
    fn at(&self, off: u64) -> u64 {
        crate::mm::memory::get_phys_mem_offset().as_u64() + self.pages[(off / 4096) as usize] + off % 4096
    }

    fn load(&self, off: u64) -> u32 {
        unsafe { (*(self.at(off) as *const AtomicU32)).load(Ordering::Acquire) }
    }

    fn store(&self, off: u64, v: u32) {
        unsafe { (*(self.at(off) as *const AtomicU32)).store(v, Ordering::SeqCst) }
    }

    /// Set or clear `bit` of the flags, here and in the header.
    fn set_flag(&self, bit: u32, on: bool) {
        let v = if on { self.flags.fetch_or(bit, Ordering::SeqCst) | bit } else { self.flags.fetch_and(!bit, Ordering::SeqCst) & !bit };
        self.store(FLAGS, v);
    }

    /// The key `sq_tail` and `cq_tail` are waited on with: the same as the
    /// app's veil_wait / veil_wake on them (thread.rs `key`).
    fn sq_key(&self) -> Key {
        Key { space: self.pid, addr: self.base + SQ_TAIL }
    }

    fn cq_key(&self) -> Key {
        Key { space: self.pid, addr: self.base + CQ_TAIL }
    }

    /// Entries the app has added and nobody has taken.
    fn queued(&self) -> u32 {
        self.load(SQ_TAIL).wrapping_sub(self.sq_head.load(Ordering::Acquire))
    }

    /// Completions written and not read by the app (more than
    /// `completions` if its `cq_head` is impossible).
    fn unread(&self) -> u32 {
        self.cq_tail.load(Ordering::Acquire).wrapping_sub(self.load(CQ_HEAD))
    }

    /// There is an entry to take and room for its completion.
    fn has_work(&self) -> bool {
        let q = self.queued();
        q != 0 && q <= self.entries && self.unread() < self.completions
    }

    fn polled(&self) -> bool {
        self.poller.load(Ordering::Acquire) == POLLER_RUNS
    }

    /// Take and run entries until none are left, the completions are full,
    /// or the grant isn't in force: how many it ran. Someone else taking
    /// them already is Ok(0): they will take these too.
    fn drain(&self, sub: &VeilSubsystem, proc: &Process) -> Result<u32, Status> {
        let mut ran = 0;
        loop {
            if self.busy.swap(true, Ordering::SeqCst) {
                return Ok(ran);
            }
            let r = self.take(sub, proc, &mut ran);
            self.busy.store(false, Ordering::SeqCst);
            if ran != 0 {
                futex::wake(self.cq_key(), u32::MAX);
            }
            r?;
            // Entries added while it was busy, by a thread that saw it busy
            // and left them to it.
            if self.stop.load(Ordering::Acquire) || !in_force(sub) || !self.has_work() {
                return Ok(ran);
            }
        }
    }

    /// `drain`'s loop, with `busy` held.
    fn take(&self, sub: &VeilSubsystem, proc: &Process, ran: &mut u32) -> Result<(), Status> {
        loop {
            if self.stop.load(Ordering::Acquire) || !in_force(sub) {
                return Ok(());
            }
            let head = self.sq_head.load(Ordering::Acquire);
            let queued = self.load(SQ_TAIL).wrapping_sub(head);
            if queued == 0 {
                return Ok(());
            }
            let tail = self.cq_tail.load(Ordering::Acquire);
            let unread = tail.wrapping_sub(self.load(CQ_HEAD));
            if queued > self.entries || unread > self.completions {
                return Err(status::INVALID_ARGUMENT);
            }
            if unread == self.completions {
                return Err(status::BUSY);
            }
            // Copied once: the app may change the slot meanwhile, and may
            // reuse it as soon as `sq_head` passes it.
            let slot = (head & (self.entries - 1)) as u64;
            let e: RingEntry = unsafe { core::ptr::read_volatile(self.at(ring::ENTRIES_OFFSET + slot * ENTRY_SIZE) as *const RingEntry) };
            self.sq_head.store(head.wrapping_add(1), Ordering::Release);
            self.store(SQ_HEAD, head.wrapping_add(1));
            let result = run(sub, proc, &e);
            let at = self.cq_at + (tail & (self.completions - 1)) as u64 * COMPLETION_SIZE;
            unsafe { core::ptr::write_volatile(self.at(at) as *mut RingCompletion, RingCompletion { user_data: e.user_data, result }) };
            self.cq_tail.store(tail.wrapping_add(1), Ordering::Release);
            self.store(CQ_TAIL, tail.wrapping_add(1));
            *ran += 1;
            // A slow one's waiter needn't wait for the rest of the batch.
            if matches!(e.op, ring_op::FILE_READ | ring_op::FILE_WRITE | ring_op::FILE_SYNC) {
                futex::wake(self.cq_key(), u32::MAX);
            }
        }
    }

    /// Stop it and wake whoever waits on it; then wait for its poller to
    /// have left the app's tables.
    fn shut_down(&self) {
        self.stop.store(true, Ordering::SeqCst);
        futex::wake(self.sq_key(), u32::MAX);
        futex::wake(self.cq_key(), u32::MAX);
        while self.poller.load(Ordering::Acquire) == POLLER_RUNS {
            crate::sched::kthread::yield_now();
            core::hint::spin_loop();
        }
    }
}

/// perf.rings is in force.
fn in_force(sub: &VeilSubsystem) -> bool {
    sub.app.abilities() & ability::PERF_RINGS != 0
}

/// Run one entry as the call it names: what that call returns, or for a
/// read or write the bytes moved.
fn run(sub: &VeilSubsystem, proc: &Process, e: &RingEntry) -> Status {
    if e.flags != 0 {
        return status::INVALID_ARGUMENT;
    }
    let r = match e.op {
        ring_op::NOP => Ok(status::OK),
        // A Windows program's files are Win32's (mod.rs BRIDGE_LEAVES).
        ring_op::FILE_READ | ring_op::FILE_WRITE | ring_op::FILE_SYNC if sub.windows => Err(status::NOT_IMPLEMENTED),
        ring_op::FILE_READ | ring_op::FILE_WRITE => {
            match super::file::io_moved(sub, proc, e.handle, e.offset, e.addr, e.len, e.op == ring_op::FILE_WRITE) {
                (moved, Ok(_)) => Ok(moved as Status),
                (_, Err(s)) => Err(s),
            }
        }
        ring_op::FILE_SYNC => super::file::sync(sub, e.handle),
        ring_op::WAKE if e.len > u32::MAX as u64 => Err(status::INVALID_ARGUMENT),
        ring_op::WAKE => super::thread::wake(sub, proc, e.addr, e.len as u32),
        ring_op::UI_SET => super::ui::set(sub, e.handle, e.addr, e.len, e.arg),
        ring_op::UI_CANVAS_PRESENT => super::ui::canvas_present(sub, e.handle, e.addr, e.len, e.arg),
        _ => Err(status::INVALID_ARGUMENT),
    };
    match r {
        Ok(s) | Err(s) => s,
    }
}

/// The app's ring behind `h`.
fn ring_of(sub: &VeilSubsystem, h: Handle) -> Result<Arc<Ring>, Status> {
    match sub.handles.lock().get(h) {
        Some(Object::Ring(r)) => Ok(r.clone()),
        _ => Err(status::BAD_HANDLE),
    }
}

/// veil_ring_create(spec, out).
pub fn create(sub: &VeilSubsystem, proc: &Arc<Process>, spec_ptr: u64, out: u64) -> Result<Status, Status> {
    let size: u32 = get(spec_ptr)?;
    if (size as usize) < core::mem::size_of::<RingSpec>() {
        return Err(status::TOO_SMALL);
    }
    let spec: RingSpec = get(spec_ptr)?;
    let out_size: u32 = get(out)?;
    if (out_size as usize) < core::mem::size_of::<RingInfo>() {
        return Err(status::TOO_SMALL);
    }
    let entries = spec.entries;
    let completions = if spec.completions == 0 { entries.saturating_mul(2) } else { spec.completions };
    let valid = entries.is_power_of_two()
        && entries <= ring::ENTRIES_MAX
        && completions.is_power_of_two()
        && completions >= entries
        && completions <= ring::COMPLETIONS_MAX
        && spec.flags & !ring_spec::POLL == 0
        && spec.poll_idle_ms <= ring::POLL_IDLE_MAX_MS;
    if !valid {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_writable(out, core::mem::size_of::<RingInfo>()) {
        return Err(status::BAD_POINTER);
    }
    sub.need(proc, ability::PERF_RINGS, "a ring")?;
    if sub.rings.lock().len() >= ring::MAX as usize {
        return Err(status::NO_MEMORY);
    }

    // The header page, the entries, the completions.
    let cq_at = ring::ENTRIES_OFFSET + entries as u64 * ENTRY_SIZE;
    let mapped = (cq_at + completions as u64 * COMPLETION_SIZE).next_multiple_of(4096);
    const PAGE_READWRITE: u32 = 0x04;
    let section = Arc::new(SectionObject::new(mapped, PAGE_READWRITE, None));
    let mut pages = Vec::new();
    for i in 0..(mapped / 4096) as usize {
        pages.push(section.frame(i).ok_or(status::NO_MEMORY)?);
    }
    let base = proc.vad.lock().record_view(0, mapped as usize, PAGE_READWRITE, section.clone(), 0).map_err(|_| status::NO_MEMORY)?;
    {
        use x86_64::structures::paging::PageTableFlags as F;
        let flags = F::PRESENT | F::USER_ACCESSIBLE | F::WRITABLE | F::NO_EXECUTE;
        crate::nt::demand::add_section_view(base, mapped, section.clone(), 0, flags, false);
    }
    let idle_ms = if spec.poll_idle_ms == 0 { ring::POLL_IDLE_DEFAULT_MS } else { spec.poll_idle_ms };
    let r = Arc::new(Ring {
        pid: proc.pid,
        base,
        _section: section,
        pages,
        entries,
        completions,
        cq_at,
        sq_head: AtomicU32::new(0),
        cq_tail: AtomicU32::new(0),
        flags: AtomicU32::new(0),
        busy: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        poller: AtomicU8::new(NO_POLLER),
        poll_cpu: AtomicU32::new(veil_abi::CPU_ANY),
        idle_ms,
    });
    r.store(ENTRIES, entries);
    r.store(COMPLETIONS, completions);

    // Listed before its poller starts, so the app's end always finds it.
    sub.rings.lock().push(r.clone());
    if spec.flags & ring_spec::POLL != 0 {
        r.poller.store(POLLER_RUNS, Ordering::Release);
        let (ring, p) = (r.clone(), proc.clone());
        match crate::sched::kthread::spawn_on_free_ap("ring-poller", proc.cr3, move || poll(ring, p)) {
            Some(cpu) => {
                r.poll_cpu.store(cpu as u32, Ordering::Release);
                r.set_flag(ring_flags::POLLING, true);
            }
            None => r.poller.store(NO_POLLER, Ordering::Release),
        }
    }
    let handle = match sub.handles.lock().insert(Object::Ring(r.clone())) {
        Some(h) => h,
        None => {
            tear_down(sub, proc, &r);
            return Err(status::NO_MEMORY);
        }
    };
    let info = RingInfo {
        size: core::mem::size_of::<RingInfo>() as u32,
        flags: r.flags.load(Ordering::Acquire),
        handle,
        header: base,
        entries_at: base + ring::ENTRIES_OFFSET,
        completions_at: base + cq_at,
        entries,
        completions,
        mapped,
        poll_cpu: r.poll_cpu.load(Ordering::Acquire),
        reserved: 0,
    };
    if let Err(e) = put(out, info) {
        let _ = destroy(sub, proc, handle);
        return Err(e);
    }
    let polled = match r.poll_cpu.load(Ordering::Acquire) {
        veil_abi::CPU_ANY if spec.flags & ring_spec::POLL != 0 => alloc::string::String::from(", not polled (no free CPU for a poller)"),
        veil_abi::CPU_ANY => alloc::string::String::new(),
        cpu => alloc::format!(", polled on CPU {} ({} ms before it sleeps)", cpu, idle_ms),
    };
    super::log::grant(proc, &sub.app, alloc::format!("ring of {} entries and {} completions at {:#x}{} (perf.rings)", entries, completions, base, polled));
    Ok(status::OK)
}

/// veil_ring_enter(ring, min_complete, timeout_ms).
pub fn enter(sub: &VeilSubsystem, proc: &Process, h: Handle, min_complete: u32, timeout_ms: u64) -> Result<Status, Status> {
    let r = ring_of(sub, h)?;
    if min_complete > r.completions {
        return Err(status::INVALID_ARGUMENT);
    }
    sub.need(proc, ability::PERF_RINGS, "a ring")?;
    let ran = if r.polled() {
        // It may sleep (NEED_WAKEUP): this is what wakes it.
        futex::wake(r.sq_key(), 1);
        0
    } else {
        r.drain(sub, proc)?
    };
    if min_complete == 0 {
        return Ok(ran as Status);
    }
    let until = super::deadline(timeout_ms);
    loop {
        if r.unread() >= min_complete {
            return Ok(ran as Status);
        }
        if r.stop.load(Ordering::Acquire) {
            return Err(status::BAD_HANDLE);
        }
        if !in_force(sub) {
            return Err(status::DENIED);
        }
        let waited = futex::wait(
            r.cq_key(),
            || Some(r.unread() < min_complete && !r.stop.load(Ordering::Acquire) && in_force(sub)),
            until,
        );
        match waited {
            Err(()) => return Err(status::BAD_POINTER),
            Ok(Waited::Woken) | Ok(Waited::Changed) => {}
            Ok(Waited::TimedOut) => return Err(status::TIMEOUT),
            Ok(Waited::Stopped) => {
                crate::exec::loader::kill_if_requested();
                return Ok(ran as Status);
            }
        }
    }
}

/// veil_ring_destroy(ring).
pub fn destroy(sub: &VeilSubsystem, proc: &Process, h: Handle) -> Result<Status, Status> {
    let Some(Object::Ring(r)) = sub.handles.lock().remove_if(h, |o| matches!(o, Object::Ring(_))) else {
        return Err(status::BAD_HANDLE);
    };
    tear_down(sub, proc, &r);
    Ok(status::OK)
}

/// Stop `r` (its poller gone), unmap it from the app (the active tables:
/// a call of the app's) and forget it.
fn tear_down(sub: &VeilSubsystem, proc: &Process, r: &Arc<Ring>) {
    r.shut_down();
    if let Some((_, stale)) = crate::nt::demand::remove_section_view(r.base) {
        stale.finish(proc.cr3);
        let _ = proc.vad.lock().unmap_view_of_section(r.base);
    }
    sub.rings.lock().retain(|x| !Arc::ptr_eq(x, r));
}

/// The app is ending (its threads have all stopped): every ring stops, and
/// every poller has left its page tables before they can be freed.
pub(super) fn process_ending(sub: &VeilSubsystem) {
    let rings = core::mem::take(&mut *sub.rings.lock());
    for r in rings {
        r.shut_down();
    }
}

/// The abilities in force changed (grants.rs): suspend or resume the rings.
pub(super) fn refresh(proc: &Process, sub: &VeilSubsystem) {
    let on = in_force(sub);
    let rings: Vec<Arc<Ring>> = sub.rings.lock().clone();
    let mut changed = 0;
    for r in &rings {
        let was = r.flags.load(Ordering::Acquire) & ring_flags::SUSPENDED != 0;
        if was == on {
            changed += 1;
        }
        r.set_flag(ring_flags::SUSPENDED, !on);
        // The poller looks again; waiters for completions return DENIED.
        futex::wake(r.sq_key(), u32::MAX);
        futex::wake(r.cq_key(), u32::MAX);
    }
    if changed != 0 {
        let what = if on { "resumed" } else { "suspended: perf.rings isn't in force" };
        super::log::grant(proc, &sub.app, alloc::format!("{} ring(s) {}", changed, what));
    }
}

/// A ring's poller: a kernel thread on the app's page tables (kthread
/// spawn_on_free_ap). Runs until the ring stops.
fn poll(r: Arc<Ring>, proc: Arc<Process>) {
    let now = || crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    if let Some(sub) = proc.subsystem.veil() {
        let pid = proc.pid;
        let mut idle_since = now();
        while !r.stop.load(Ordering::Acquire) {
            let ran = if in_force(sub) {
                // The app's buffers, as one of its calls would see them;
                // its disk writes and mode, not the kernel's.
                crate::arch::smp::user_access(|| crate::sched::kthread::acting_for(pid, || r.drain(sub, &proc)))
            } else {
                Ok(0)
            };
            if matches!(ran, Ok(n) if n != 0) {
                idle_since = now();
                crate::sched::kthread::yield_if_slice_used(crate::sched::kthread::USER_SLICE_MS);
                continue;
            }
            if now().wrapping_sub(idle_since) < r.idle_ms as u64 && in_force(sub) {
                crate::sched::kthread::yield_now();
                core::hint::spin_loop();
                continue;
            }
            // Nothing for its idle time: sleep until woken. NEED_WAKEUP is
            // set before looking a last time (under the key's lock), and the
            // app reads it after moving `sq_tail`: one of the two sees the
            // other's change.
            r.set_flag(ring_flags::NEED_WAKEUP, true);
            let _ = futex::wait(
                r.sq_key(),
                || Some(!r.stop.load(Ordering::Acquire) && (!in_force(sub) || !r.has_work())),
                None,
            );
            r.set_flag(ring_flags::NEED_WAKEUP, false);
            idle_since = now();
        }
    }
    // Off the app's tables before saying so: they are freed once it has.
    crate::sched::kthread::set_current_cr3(0);
    crate::mm::address_space::activate(0);
    r.set_flag(ring_flags::POLLING, false);
    r.poller.store(POLLER_GONE, Ordering::Release);
}
