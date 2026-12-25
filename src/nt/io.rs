// =============================================================================
// VEILOS: requests that take time, and completion ports (WIN32_DESIGN.md, I/O)
// =============================================================================
//
// A `Request` is one operation that may not finish at once: a read or write
// on a pipe, a server waiting for a client. What started it either waits for
// it here (a file opened for synchronous I/O, or the kernel itself) or
// returns STATUS_PENDING and hears of its end as Windows tells it: the result
// in its IO_STATUS_BLOCK, its event, the file's own signal, and a packet on
// the completion port the file is bound to.
//
// Whoever ends a request (the other end of the pipe, a cancel, the process
// going) must `claim` it first, so it ends exactly once. A request of another
// process ends in that process's memory: `ProcessIo` keeps the address space
// there until the process's I/O has been closed.
//
// Lock order: a pipe's state, then a ProcessIo, then the memory manager's.
// Requests are finished after the pipe's lock is let go (`Ended`).

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use nt_abi::{status, CompletionEntry, NtStatus};
use spin::Mutex;

use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::objects::{EventObject, KernelObjectRef};
use crate::sched::futex::{self, Key, Waited};
use crate::sched::process::Process;

/// The kernel object at `at`, as something to sleep on.
pub fn key_of<T>(at: &T) -> Key {
    Key { space: 0, addr: at as *const T as u64 }
}

// -----| completion ports |-----

/// A completion port's queue. Files bound to it and threads waiting on it
/// hold this; handles hold a `PortHandle`, and with the last of those the
/// port is closed.
pub struct Port {
    queue: Mutex<VecDeque<CompletionEntry>>,
    closed: AtomicBool,
}

pub struct PortHandle(pub Arc<Port>);

impl PortHandle {
    pub fn new() -> Self {
        PortHandle(Arc::new(Port { queue: Mutex::new(VecDeque::new()), closed: AtomicBool::new(false) }))
    }
}

impl Drop for PortHandle {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Release);
        self.0.queue.lock().clear();
        futex::wake(self.0.key(), u32::MAX);
    }
}

impl Port {
    pub fn key(&self) -> Key {
        key_of(self)
    }

    /// Queue a packet. False: no memory for it.
    pub fn post(&self, packet: CompletionEntry) -> bool {
        {
            let mut q = self.queue.lock();
            if self.closed.load(Ordering::Acquire) {
                return true; // nobody is left to take it
            }
            if q.try_reserve(1).is_err() {
                return false;
            }
            q.push_back(packet);
        }
        futex::wake(self.key(), 1);
        true
    }

    /// Up to `max` packets that are there now, oldest first.
    fn take(&self, max: usize) -> Vec<CompletionEntry> {
        let mut q = self.queue.lock();
        let n = q.len().min(max);
        q.drain(..n).collect()
    }

    pub fn has_packets(&self) -> bool {
        !self.queue.lock().is_empty()
    }
}

fn port_of(proc: &Process, h: u64) -> Result<Arc<Port>, NtStatus> {
    match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Port(p)) => Ok(p.0.clone()),
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

/// NtSetIoCompletion(port, key, context, status, information).
pub fn set_completion(proc: &Process, h: u64, key: u64, context: u64, st: u64, information: u64) -> NtStatus {
    match port_of(proc, h) {
        Ok(p) => {
            if p.post(CompletionEntry { key, context, status: st as u32 as u64, information }) {
                status::SUCCESS
            } else {
                status::INSUFFICIENT_RESOURCES
            }
        }
        Err(s) => s,
    }
}

/// NtRemoveIoCompletionEx(port, entries*, count, removed*, timeout*, alertable).
pub fn remove_completions(proc: &Process, h: u64, entries: u64, count: u64, removed: u64, timeout: u64) -> NtStatus {
    // More than this at once would only make a long copy.
    let count = (count as u32 as usize).min(4096);
    let size = core::mem::size_of::<CompletionEntry>();
    if count == 0 {
        return status::INVALID_PARAMETER;
    }
    if !out_ok(entries, count * size) || !out_ok(removed, 4) {
        return status::ACCESS_VIOLATION;
    }
    let until = crate::nt::syscalls::deadline(timeout);
    let port = match port_of(proc, h) {
        Ok(p) => p,
        Err(s) => return s,
    };
    let mut note = crate::nt::syscalls::WaitNote::new("a wait on a completion port");
    loop {
        let got = port.take(count);
        if !got.is_empty() {
            let bytes = unsafe { core::slice::from_raw_parts(got.as_ptr() as *const u8, got.len() * size) };
            if !crate::arch::usercopy::write(entries, bytes) || !crate::arch::usercopy::put(removed, got.len() as u32) {
                return status::ACCESS_VIOLATION;
            }
            return status::SUCCESS;
        }
        if port.closed.load(Ordering::Acquire) {
            crate::arch::usercopy::put(removed, 0u32);
            return status::ABANDONED_WAIT_0;
        }
        if until.is_some_and(|u| now() >= u) {
            crate::arch::usercopy::put(removed, 0u32);
            return status::TIMEOUT;
        }
        let empty = || Some(port.queue.lock().is_empty() && !port.closed.load(Ordering::Acquire));
        if let Ok(Waited::Stopped) = futex::wait(port.key(), empty, Some(note.until(until))) {
            drop(port);
            crate::exec::loader::kill_if_requested();
            return status::CANCELLED;
        }
        note.tick();
    }
}

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

// -----| files, as I/O sees them |-----

/// SetFileCompletionNotificationModes' flags.
const SKIP_PORT_ON_SUCCESS: u8 = 1;
const SKIP_SET_EVENT: u8 = 2;

/// The part of an open file that its requests keep: shared by every handle
/// to it.
pub struct FileIo {
    /// Opened for synchronous I/O: calls wait for their requests.
    pub sync: bool,
    port: Mutex<Option<(Arc<Port>, u64)>>,
    modes: core::sync::atomic::AtomicU8,
    /// A wait on the file's handle ends when its last request has.
    pub signaled: AtomicBool,
}

impl FileIo {
    pub fn new(sync: bool) -> Arc<Self> {
        Arc::new(FileIo { sync, port: Mutex::new(None), modes: core::sync::atomic::AtomicU8::new(0), signaled: AtomicBool::new(true) })
    }

    /// For NtCreateFile's options.
    pub fn with_options(options: u32) -> Arc<Self> {
        use nt_abi::file::{SYNCHRONOUS_IO_ALERT, SYNCHRONOUS_IO_NONALERT};
        Self::new(options & (SYNCHRONOUS_IO_ALERT | SYNCHRONOUS_IO_NONALERT) != 0)
    }

    pub fn is_bound(&self) -> bool {
        self.port.lock().is_some()
    }

    fn signal(&self) {
        self.signaled.store(true, Ordering::Release);
        futex::wake(key_of(&self.signaled), u32::MAX);
    }

    /// Tell what waits on it that a request with `context` has ended.
    fn told(&self, event: Option<&EventObject>, context: u64, st: NtStatus, information: u64) {
        if event.is_none() || self.modes.load(Ordering::Acquire) & SKIP_SET_EVENT == 0 {
            self.signal();
        }
        if let Some(e) = event {
            e.set();
        }
        if context != 0 {
            let port = self.port.lock().clone();
            if let Some((port, key)) = port {
                if !port.post(CompletionEntry { key, context, status: st as u32 as u64, information }) {
                    crate::serial_println!("[IO] a completion packet was lost: no memory");
                }
            }
        }
    }

    /// A request ended before its call returned. Failures are the caller's to
    /// see: neither its event nor the port hears of them.
    pub fn ended_now(&self, event: Option<&EventObject>, context: u64, st: NtStatus, information: u64) {
        if st as u32 >= 0xC000_0000 {
            self.signal();
            return;
        }
        let skip = self.modes.load(Ordering::Acquire) & SKIP_PORT_ON_SUCCESS != 0;
        self.told(event, if skip { 0 } else { context }, st, information);
    }

    /// NtSetInformationFile's completion classes (30, 41, 61). None: not one.
    pub fn set_information(&self, proc: &Process, info: u64, length: usize, class: u32) -> Option<NtStatus> {
        use nt_abi::file as f;
        Some(match class {
            f::COMPLETION_INFORMATION | f::REPLACE_COMPLETION_INFORMATION => {
                if length < 16 || !ptr_ok(info, 16) {
                    return Some(status::INVALID_PARAMETER);
                }
                let (h, key) = unsafe { ((info as *const u64).read_unaligned(), ((info + 8) as *const u64).read_unaligned()) };
                let replace = class == f::REPLACE_COMPLETION_INFORMATION;
                if self.sync {
                    return Some(status::INVALID_PARAMETER);
                }
                let port = if h == 0 && replace {
                    None
                } else {
                    match port_of(proc, h) {
                        Ok(p) => Some((p, key)),
                        Err(s) => return Some(s),
                    }
                };
                let mut bound = self.port.lock();
                if bound.is_some() && !replace {
                    return Some(status::INVALID_PARAMETER);
                }
                *bound = port;
                status::SUCCESS
            }
            f::IO_COMPLETION_NOTIFICATION_INFORMATION => {
                if length < 4 || !ptr_ok(info, 4) {
                    return Some(status::INVALID_PARAMETER);
                }
                // Once set, a mode stays (as on Windows).
                let modes = unsafe { (info as *const u32).read_unaligned() };
                if modes & !3 != 0 {
                    return Some(status::INVALID_PARAMETER);
                }
                self.modes.fetch_or(modes as u8, Ordering::AcqRel);
                status::SUCCESS
            }
            _ => return None,
        })
    }
}

/// The I/O side of a file object.
pub fn file_io(obj: &KernelObjectRef) -> Option<Arc<FileIo>> {
    match obj {
        KernelObjectRef::Pipe(p) => Some(p.file.clone()),
        KernelObjectRef::File(f) => Some(f.io.clone()),
        KernelObjectRef::Socket(s) => Some(s.io.clone()),
        _ => None,
    }
}

// -----| a process's requests |-----

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

struct Requests {
    /// The process is going: its memory isn't written any more.
    closed: bool,
    open: BTreeMap<u64, Arc<Request>>,
}

/// The requests a process has begun and not seen end.
pub struct ProcessIo {
    cr3: u64,
    state: Mutex<Requests>,
}

impl ProcessIo {
    pub fn new(cr3: u64) -> Arc<Self> {
        Arc::new(ProcessIo { cr3, state: Mutex::new(Requests { closed: false, open: BTreeMap::new() }) })
    }

    /// The process is being torn down, its address space next: no request of
    /// its ends in its memory from here on. What it wrote to pipes stays
    /// there to be read.
    pub fn close(&self) {
        let open = {
            let mut s = self.state.lock();
            s.closed = true;
            core::mem::take(&mut s.open)
        };
        for r in open.values() {
            r.claim();
        }
    }

    fn matching(&self, which: impl Fn(&Request) -> bool) -> Vec<Arc<Request>> {
        self.state.lock().open.values().filter(|r| which(r)).cloned().collect()
    }

    /// Thread `tid` has stopped: what it began ends with it, except on files
    /// bound to a completion port.
    pub fn thread_stopped(&self, tid: u32) {
        for r in self.matching(|r| r.tid == tid && !r.file.as_ref().is_some_and(|f| f.is_bound())) {
            r.cancel();
        }
    }
}

// -----| requests |-----

/// Where a pending request waits, for a cancel to take it out.
pub trait Waiting: Send + Sync {
    fn forget(&self, request: &Arc<Request>);
}

type Outcome = (NtStatus, u64, Option<Vec<u8>>);

pub struct Request {
    id: u64,
    /// None: the kernel's own.
    owner: Option<Arc<ProcessIo>>,
    tid: u32,
    file: Option<Arc<FileIo>>,
    /// Its call waits for it (`wait`), rather than hearing of its end.
    sync: bool,
    /// The caller's IO_STATUS_BLOCK, event and completion context.
    iosb: u64,
    event: Option<Arc<EventObject>>,
    context: u64,
    claimed: AtomicBool,
    done: AtomicBool,
    outcome: Mutex<Option<Outcome>>,
    place: Mutex<Option<Weak<dyn Waiting>>>,
}

/// A claimed request and how it ended, to be finished once no lock is held:
/// its status, information, and the bytes read with where they go.
pub struct Ended {
    pub request: Arc<Request>,
    pub status: NtStatus,
    pub information: u64,
    pub data: Option<(u64, Vec<u8>)>,
}

pub fn finish_all(ended: Vec<Ended>) {
    for e in ended {
        e.request.finish(e.status, e.information, e.data);
    }
}

impl Request {
    /// A request of the calling thread's on `file`.
    pub fn new(proc: &Process, file: Arc<FileIo>, iosb: u64, event: Option<Arc<EventObject>>, context: u64) -> Arc<Self> {
        let r = Arc::new(Request {
            id: NEXT_REQUEST.fetch_add(1, Ordering::Relaxed),
            owner: Some(proc.io.clone()),
            tid: unsafe { (*crate::sched::kthread::current_user()).tid },
            sync: file.sync,
            file: Some(file),
            iosb,
            event,
            context,
            claimed: AtomicBool::new(false),
            done: AtomicBool::new(false),
            outcome: Mutex::new(None),
            place: Mutex::new(None),
        });
        let mut s = proc.io.state.lock();
        if s.closed {
            r.claim();
        } else {
            s.open.insert(r.id, r.clone());
        }
        drop(s);
        r
    }

    /// One the kernel makes for itself and waits for.
    pub fn kernel() -> Arc<Self> {
        Arc::new(Request {
            id: 0,
            owner: None,
            tid: 0,
            sync: true,
            file: None,
            iosb: 0,
            event: None,
            context: 0,
            claimed: AtomicBool::new(false),
            done: AtomicBool::new(false),
            outcome: Mutex::new(None),
            place: Mutex::new(None),
        })
    }

    /// Where it will wait (set before it does).
    pub fn waits_at(&self, place: Weak<dyn Waiting>) {
        *self.place.lock() = Some(place);
    }

    /// The right to end it: true once.
    pub fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::AcqRel)
    }

    /// Claimed too early: it can't end yet after all.
    pub fn unclaim(&self) {
        self.claimed.store(false, Ordering::Release);
    }

    pub fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::Acquire)
    }

    /// It ended before its call returned (and has been claimed): the call
    /// answers for it.
    pub fn ended_in_call(&self) {
        if let Some(o) = &self.owner {
            o.state.lock().open.remove(&self.id);
        }
    }

    /// Claimed: tell its owner. Call with no pipe's lock held.
    pub fn finish(self: &Arc<Self>, st: NtStatus, information: u64, data: impl IntoIterator<Item = (u64, Vec<u8>)>) {
        let mut data = data.into_iter();
        if self.sync {
            self.ended_in_call();
            *self.outcome.lock() = Some((st, information, data.next().map(|d| d.1)));
            self.done.store(true, Ordering::Release);
            futex::wake(key_of(&self.done), u32::MAX);
            return;
        }
        let Some(owner) = &self.owner else { return };
        let mut st = st;
        {
            let mut s = owner.state.lock();
            if s.closed {
                return;
            }
            s.open.remove(&self.id);
            crate::mm::address_space::with(owner.cr3, || {
                for (at, bytes) in data {
                    if !out_ok(at, bytes.len()) || !crate::arch::usercopy::write(at, &bytes) {
                        st = status::ACCESS_VIOLATION;
                    }
                }
                // The status last: a program polling it (HasOverlappedIoCompleted)
                // then finds the rest there.
                if out_ok(self.iosb, 16) {
                    crate::arch::usercopy::put(self.iosb + 8, information);
                    core::sync::atomic::fence(Ordering::Release);
                    crate::arch::usercopy::put(self.iosb, st as u32 as u64);
                }
            });
        }
        if let Some(f) = &self.file {
            f.told(self.event.as_deref(), self.context, st, information);
        }
    }

    /// End it now as cancelled. False: it had ended.
    fn cancel(self: &Arc<Self>) -> bool {
        if !self.claim() {
            return false;
        }
        let place = self.place.lock().take();
        if let Some(p) = place.and_then(|p| p.upgrade()) {
            p.forget(self);
        }
        self.finish(status::CANCELLED, 0, None);
        true
    }

    /// Wait for a synchronous request to end. A thread told to stop takes
    /// its request with it and doesn't return.
    pub fn wait(self: Arc<Self>, what: &'static str) -> Outcome {
        let mut note = crate::nt::syscalls::WaitNote::new(what);
        while !self.done.load(Ordering::Acquire) {
            let waiting = || Some(!self.done.load(Ordering::Acquire));
            if let Ok(Waited::Stopped) = futex::wait(key_of(&self.done), waiting, Some(note.until(None))) {
                self.cancel();
                drop(self);
                crate::exec::loader::kill_if_requested();
                return (status::CANCELLED, 0, None);
            }
            note.tick();
        }
        let r = self.outcome.lock().take();
        r.unwrap_or((status::CANCELLED, 0, None))
    }
}

// -----| cancelling |-----

fn write_iosb(iosb: u64, st: NtStatus) {
    if out_ok(iosb, 16) {
        crate::arch::usercopy::put(iosb, [st as u32 as u64, 0u64]);
    }
}

/// NtCancelIoFile (`only_thread`: the calling thread's requests, and it's no
/// failure if there are none) and NtCancelIoFileEx (`one`: the request with
/// this IO_STATUS_BLOCK; 0: all the process has on the file).
pub fn cancel_io(proc: &Process, h: u64, one: u64, iosb: u64, only_thread: bool) -> NtStatus {
    let Some(obj) = crate::nt::process::object(proc, h) else { return status::INVALID_HANDLE };
    let mut any = false;
    if let Some(file) = file_io(&obj) {
        let me = unsafe { (*crate::sched::kthread::current_user()).tid };
        let found = proc.io.matching(|r| {
            r.file.as_ref().is_some_and(|f| Arc::ptr_eq(f, &file))
                && (one == 0 || r.iosb == one)
                && (!only_thread || r.tid == me)
        });
        for r in found {
            any |= r.cancel();
        }
    }
    let st = if any || only_thread { status::SUCCESS } else { status::NOT_FOUND };
    write_iosb(iosb, st);
    st
}

/// NtCancelSynchronousIoFile(thread, request iosb*, iosb*).
pub fn cancel_synchronous(proc: &Arc<Process>, thread: u64, one: u64, iosb: u64) -> NtStatus {
    let t = match crate::nt::process::object_or_self(proc, thread) {
        Some(KernelObjectRef::Thread(t)) if t.pid == proc.pid => t,
        Some(KernelObjectRef::Thread(_)) => return status::ACCESS_DENIED,
        Some(_) => return status::OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    let mut any = false;
    for r in proc.io.matching(|r| r.sync && r.tid == t.tid && (one == 0 || r.iosb == one)) {
        any |= r.cancel();
    }
    let st = if any { status::SUCCESS } else { status::NOT_FOUND };
    write_iosb(iosb, st);
    st
}

/// The event a request names (0: none), reset as the request begins.
pub fn begin_event(proc: &Process, h: u64) -> Result<Option<Arc<EventObject>>, NtStatus> {
    if h == 0 {
        return Ok(None);
    }
    match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Event(e)) => {
            e.reset();
            Ok(Some(e))
        }
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

/// VEIL_IO_DONE(file, event, context, status, information).
pub fn io_done(proc: &Process, h: u64, event: u64, context: u64, st: u64, information: u64) -> NtStatus {
    let Some(obj) = crate::nt::process::object(proc, h) else { return status::INVALID_HANDLE };
    let event = match event {
        0 => None,
        e => match crate::nt::process::object(proc, e) {
            Some(KernelObjectRef::Event(e)) => Some(e),
            _ => return status::INVALID_HANDLE,
        },
    };
    match file_io(&obj) {
        Some(f) => f.ended_now(event.as_deref(), context, st as u32 as NtStatus, information),
        None => {
            if let Some(e) = event {
                e.set();
            }
        }
    }
    status::SUCCESS
}
