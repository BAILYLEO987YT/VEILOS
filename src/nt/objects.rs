// -----| VEILOS NT Object Manager |-----
//
// Implements the NT Object Model that underpins Windows application compatibility:
//   - Reference-counted kernel objects (Events, Mutexes, Semaphores, Sections)
//   - Per-process handle tables (opaque Handle -> Arc<KernelObject> mapping)
//   - A hierarchical object namespace mirroring the NT namespace (\Device\, \BaseNamedObjects\, etc.)
//
// Phase 5 roadmap items implemented here:
//   [x] VEILOS Object Manager analogue
//   [x] Unified handle tables for processes
//   [x] Namespaces for devices, files, events, pipes, etc.
//   [x] Reference-counted kernel objects (events, mutexes, semaphores, sections)

#![allow(dead_code)]

use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use spin::Mutex;
use crate::println;
use nt_abi::status;
use crate::sched::futex;

// =====================================================================
// -----| Object Types |-----
// =====================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectType {
    Event,
    Mutex,      // NT terminology: "Mutant"
    Semaphore,
    Section,    // Shared memory / memory-mapped file
    File,
    Directory,  // Namespace directory node
    Process,
    Thread,
    Console,
    WindowStation,
    Desktop,
    IoCompletion,
    Token,
    Job,
}

// =====================================================================
// -----| Kernel Object Trait |-----
// =====================================================================

/// The root trait for all kernel objects. All kernel objects are:
///   - Heap-allocated behind Arc<> for shared ownership
///   - Send + Sync so they can be referenced from any CPU context
///   - Identified by an ObjectType
pub trait KernelObject: Send + Sync {
    fn obj_type(&self) -> ObjectType;
    fn debug_name(&self) -> &str { "<unnamed>" }
}

// =====================================================================
// -----| Signal (events and timers) |-----
// =====================================================================

/// Whether an event or a timer is signalled (the low bit), and a count of the
/// times it has been set or reset (the rest). The count is for a wait for all
/// of several objects, which gives back what it took when it can't have the
/// others: only if nothing was set or reset meanwhile, or it would undo that.
/// One atomic, no lock: a driver's interrupt routine may set an event.
pub struct Signal(AtomicU32);

impl Signal {
    const ON: u32 = 1;

    fn new(on: bool) -> Self {
        Self(AtomicU32::new(on as u32))
    }

    pub fn is_on(&self) -> bool {
        self.0.load(Ordering::Acquire) & Self::ON != 0
    }

    /// Set or reset it. Returns whether it was on.
    pub fn put(&self, on: bool) -> bool {
        let next = |s: u32| (s & !Self::ON).wrapping_add(2) | on as u32;
        let mut seen = self.0.load(Ordering::Relaxed);
        while let Err(now) = self.0.compare_exchange_weak(seen, next(seen), Ordering::SeqCst, Ordering::Relaxed) {
            seen = now;
        }
        seen & Self::ON != 0
    }

    /// Turn it off if it's on; only one caller gets it. Returns what
    /// `give_back` needs.
    fn take(&self) -> Option<u32> {
        let mut seen = self.0.load(Ordering::Acquire);
        while seen & Self::ON != 0 {
            match self.0.compare_exchange_weak(seen, seen & !Self::ON, Ordering::SeqCst, Ordering::Acquire) {
                Ok(_) => return Some(seen),
                Err(now) => seen = now,
            }
        }
        None
    }

    /// As if `take`, which returned `taken`, had never been. Set or reset
    /// since then, it stays as that left it. Returns whether it's on again.
    fn give_back(&self, taken: u32) -> bool {
        self.0.compare_exchange(taken & !Self::ON, taken, Ordering::SeqCst, Ordering::Relaxed).is_ok()
    }
}

// =====================================================================
// -----| Event Object |-----
// =====================================================================
//
// NT Event objects come in two flavours:
//   NotificationEvent (auto_reset=false) — stays signaled until manually reset.
//                                          All waiters are released at once.
//   SynchronizationEvent (auto_reset=true) — auto-resets after releasing ONE waiter.

pub struct EventObject {
    pub name: Option<String>,
    pub auto_reset: bool,
    signaled: Signal,
}

impl EventObject {
    pub fn new(name: Option<String>, auto_reset: bool, initial_state: bool) -> Self {
        Self { name, auto_reset, signaled: Signal::new(initial_state) }
    }

    /// Signal the event. If auto_reset, exactly one waiter will observe the signal.
    pub fn set(&self) {
        self.signaled.put(true);
        futex::wake(self.key(), u32::MAX);
    }

    /// What a wait for it sleeps on.
    pub fn key(&self) -> futex::Key {
        crate::nt::io::key_of(self)
    }

    /// Manually reset the event to non-signaled.
    pub fn reset(&self) {
        self.signaled.put(false);
    }

    pub fn is_signaled(&self) -> bool {
        self.signaled.is_on()
    }

    /// Test the event. If auto_reset and signaled, consumes the signal atomically.
    pub fn test_and_consume(&self) -> bool {
        self.take().is_some()
    }

    /// `test_and_consume`, returning what `give_back` needs.
    pub fn take(&self) -> Option<u32> {
        if self.auto_reset { self.signaled.take() } else { self.is_signaled().then_some(0) }
    }

    /// Undo a `take`, for a wait that couldn't take everything it wanted.
    pub fn give_back(&self, taken: u32) {
        if self.auto_reset && self.signaled.give_back(taken) {
            futex::wake(self.key(), u32::MAX);
        }
    }
}

impl KernelObject for EventObject {
    fn obj_type(&self) -> ObjectType { ObjectType::Event }
    fn debug_name(&self) -> &str { self.name.as_deref().unwrap_or("<unnamed event>") }
}

// =====================================================================
// -----| Mutex Object (NT: Mutant) |-----
// =====================================================================
//
// NT mutexes are recursive — the same thread (process in our simplified model)
// can acquire the same mutex multiple times without deadlocking.
// The mutex is released only when the acquisition count drops to zero.

pub struct MutexObject {
    pub name: Option<String>,
    pub locked: AtomicBool,
    pub owner_pid: AtomicU32,
    pub recursion_count: AtomicU32,
}

impl MutexObject {
    pub fn new(name: Option<String>, initially_owned: bool) -> Self {
        Self {
            name,
            locked: AtomicBool::new(initially_owned),
            owner_pid: AtomicU32::new(0),
            recursion_count: AtomicU32::new(if initially_owned { 1 } else { 0 }),
        }
    }

    /// Who a Windows mutex belongs to: the running thread, not the process
    /// (`owner_pid` then holds this).
    pub fn current_owner() -> u32 {
        (crate::sched::kthread::current_user() as usize >> 4) as u32 | 1
    }

    /// Attempt a non-blocking acquisition for the given process.
    /// Returns true if the lock was acquired (or was already owned by this pid).
    pub fn try_acquire(&self, pid: u32) -> bool {
        let currently_locked = self.locked.load(Ordering::Acquire);

        if currently_locked {
            // Recursive acquisition by the same owner is always allowed.
            if self.owner_pid.load(Ordering::Acquire) == pid {
                self.recursion_count.fetch_add(1, Ordering::Relaxed);
                return true;
            }
            return false; // Held by someone else
        }

        // Try to atomically take the lock.
        match self.locked.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => {
                self.owner_pid.store(pid, Ordering::Release);
                self.recursion_count.store(1, Ordering::Release);
                true
            }
            Err(_) => false, // Lost the race
        }
    }

    /// Release one acquisition level. Returns Err if not owned by this pid.
    pub fn release(&self, pid: u32) -> Result<u32, &'static str> {
        if !self.locked.load(Ordering::Acquire) {
            return Err("NtReleaseMutant: mutex is not locked");
        }
        if self.owner_pid.load(Ordering::Acquire) != pid {
            return Err("NtReleaseMutant: caller does not own this mutex");
        }
        let prev_count = self.recursion_count.fetch_sub(1, Ordering::AcqRel);
        if prev_count == 1 {
            // Last release — unlock completely.
            self.owner_pid.store(0, Ordering::Release);
            // (A swap, so that it's seen before `wake` looks for waiters.)
            self.locked.swap(false, Ordering::SeqCst);
            futex::wake(self.key(), u32::MAX);
        }
        Ok(prev_count)
    }

    /// What a wait for it sleeps on.
    pub fn key(&self) -> futex::Key {
        crate::nt::io::key_of(self)
    }

    pub fn is_locked(&self) -> bool { self.locked.load(Ordering::Acquire) }
    pub fn owner(&self) -> u32 { self.owner_pid.load(Ordering::Acquire) }
    pub fn recursion(&self) -> u32 { self.recursion_count.load(Ordering::Acquire) }
}

impl KernelObject for MutexObject {
    fn obj_type(&self) -> ObjectType { ObjectType::Mutex }
    fn debug_name(&self) -> &str { self.name.as_deref().unwrap_or("<unnamed mutex>") }
}

// =====================================================================
// -----| Semaphore Object |-----
// =====================================================================
//
// Classic counting semaphore with a configurable ceiling.
// acquire() decrements the count (returns false if at zero — caller must wait).
// release() increments the count up to max_count.

pub struct SemaphoreObject {
    pub name: Option<String>,
    pub count: AtomicI32,
    pub max_count: i32,
}

impl SemaphoreObject {
    pub fn new(name: Option<String>, initial_count: i32, max_count: i32) -> Self {
        Self { name, count: AtomicI32::new(initial_count), max_count }
    }

    /// Non-blocking acquire. Returns false if the semaphore is at zero.
    pub fn try_acquire(&self) -> bool {
        let mut current = self.count.load(Ordering::Acquire);
        loop {
            if current <= 0 { return false; }
            match self.count.compare_exchange(current, current - 1, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => return true,
                Err(actual) => current = actual, // Retry with the freshly observed value
            }
        }
    }

    /// Release `release_count` units. Returns the previous count, or Err on overflow.
    pub fn release(&self, release_count: i32) -> Result<i32, &'static str> {
        // Never above the maximum, not even for a moment: a wait could take
        // what isn't there, and `give_back` would find no room.
        let more = |count: i32| count.checked_add(release_count).filter(|&c| c <= self.max_count);
        let Ok(prev) = self.count.fetch_update(Ordering::SeqCst, Ordering::Acquire, more) else {
            return Err("NtReleaseSemaphore: count would exceed maximum");
        };
        futex::wake(self.key(), u32::MAX);
        Ok(prev)
    }

    /// Undo a `try_acquire`, for a wait that couldn't take everything it
    /// wanted. At the maximum there's nothing to undo: a release meanwhile
    /// succeeded only because this one was gone.
    pub fn give_back(&self) {
        let more = |count: i32| (count < self.max_count).then_some(count + 1);
        if self.count.fetch_update(Ordering::SeqCst, Ordering::Acquire, more).is_ok() {
            futex::wake(self.key(), u32::MAX);
        }
    }

    /// What a wait for it sleeps on.
    pub fn key(&self) -> futex::Key {
        crate::nt::io::key_of(self)
    }

    pub fn current_count(&self) -> i32 { self.count.load(Ordering::Acquire) }
}

impl KernelObject for SemaphoreObject {
    fn obj_type(&self) -> ObjectType { ObjectType::Semaphore }
    fn debug_name(&self) -> &str { self.name.as_deref().unwrap_or("<unnamed semaphore>") }
}

// =====================================================================
// -----| Section Object (Shared Memory / Memory-Mapped File) |-----
// =====================================================================
//
// What CreateFileMapping and NtCreateSection make: pages that belong to the
// section itself, so every view of it, in any process, maps the same
// physical memory (nt/demand.rs, nt/section.rs). A page is allocated the
// first time a view touches it, and they go when the last handle and view do.
// A section over a file maps the file's own pages (nt/file.rs), which reads,
// writes and every other section of the file share.

pub struct SectionObject {
    pub name: Option<String>,
    pub size: u64,
    pub page_protection: u32, // PAGE_READONLY (0x02), PAGE_READWRITE (0x04), etc.
    /// Each page's physical address once touched (0: not yet). None for a
    /// file's section: its pages are the file's (nt/file.rs).
    frames: Mutex<Vec<u64>>,
    pub file: Option<crate::nt::file::MappedFile>,
    /// Made with a security descriptor that lets nobody open it: a handle
    /// can be duplicated with the access it has, or less, but no more.
    pub guarded: bool,
    /// An image's (SEC_IMAGE): the file it's of, which can't change while
    /// this lives. Made only by a program that could load that file itself,
    /// so another that's given it may load it too (nt/section.rs).
    pub image: Option<crate::nt::file::ImageHold>,
}

impl SectionObject {
    pub fn of_image(size: u64, page_protection: u32, image: crate::nt::file::ImageHold) -> Self {
        Self { name: None, size, page_protection, frames: Mutex::new(Vec::new()), file: None, guarded: false, image: Some(image) }
    }

    pub fn new(size: u64, page_protection: u32, file: Option<Arc<crate::nt::file::SharedFile>>) -> Self {
        let pages = if file.is_some() { 0 } else { size.div_ceil(4096) as usize };
        let file = file.map(crate::nt::file::MappedFile::new);
        Self { name: None, size, page_protection, frames: Mutex::new(alloc::vec![0; pages]), file, guarded: false, image: None }
    }

    /// Whether views of it can write to its pages.
    pub fn writable(&self) -> bool {
        matches!(self.page_protection & 0xFF, 0x04 | 0x40) // PAGE_READWRITE, PAGE_EXECUTE_READWRITE
    }

    /// The physical page behind page `index`, brought in if it's the first time.
    pub fn frame(&self, index: usize) -> Option<u64> {
        if let Some(file) = &self.file {
            return file.frame(index as u64, self.writable());
        }
        let mut frames = self.frames.lock();
        let slot = frames.get_mut(index)?;
        if *slot == 0 {
            let f = crate::mm::memory::allocate_frame()?;
            let phys = f.start_address().as_u64();
            let bytes = unsafe {
                core::slice::from_raw_parts_mut((crate::mm::memory::get_phys_mem_offset().as_u64() + phys) as *mut u8, 4096)
            };
            bytes.fill(0);
            *slot = phys;
        }
        Some(*slot)
    }
}

impl Drop for SectionObject {
    fn drop(&mut self) {
        for &phys in self.frames.get_mut().iter().filter(|&&p| p != 0) {
            crate::mm::memory::deallocate_frame(x86_64::structures::paging::PhysFrame::containing_address(x86_64::PhysAddr::new(phys)));
        }
    }
}

// =====================================================================
// -----| Directory, Timer |-----
// =====================================================================

/// A symbolic link object (NtCreateSymbolicLinkObject): a name for a target
/// string. Nothing follows links when opening other objects; programs read
/// them (Cygwin keeps "winpid.N" links whose target is its own PID).
pub struct LinkObject {
    pub target: alloc::vec::Vec<u16>,
}

/// An object directory (NtCreateDirectoryObject): only a name, which objects
/// created relative to it are named under (nt/ipc.rs).
pub struct DirectoryObject {
    pub name: String,
}

/// An NT timer: signalled once its due time (in ticks) has passed; a
/// synchronization timer resets when a wait takes it, a periodic one is
/// due again `period` ms later.
pub struct TimerObject {
    pub manual: bool,
    pub due: core::sync::atomic::AtomicU64,
    pub period: AtomicU32,
    pub fired: Signal,
}

impl TimerObject {
    pub fn new(manual: bool) -> Self {
        Self { manual, due: core::sync::atomic::AtomicU64::new(0), period: AtomicU32::new(0), fired: Signal::new(false) }
    }

    /// Has it come due? (Fires it, and sets the next due time if periodic.)
    pub fn check(&self) -> bool {
        let due = self.due.load(Ordering::Acquire);
        if due != 0 && crate::arch::interrupts::TICKS.load(Ordering::Relaxed) >= due {
            let period = self.period.load(Ordering::Acquire) as u64;
            let next = if period > 0 { due + period } else { 0 };
            if self.due.compare_exchange(due, next, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                self.fired.put(true);
            }
        }
        self.fired.is_on()
    }

    /// A wait takes it: a synchronization timer is reset. Returns what
    /// `give_back` needs.
    pub fn take(&self) -> Option<u32> {
        if !self.check() {
            return None;
        }
        if self.manual { Some(0) } else { self.fired.take() }
    }

    /// Undo a `take`, for a wait that couldn't take everything it wanted. Set
    /// anew since (NtSetTimer), or come due again, it stays as that left it.
    pub fn give_back(&self, taken: u32) {
        if !self.manual && self.fired.give_back(taken) {
            futex::wake(crate::nt::io::key_of(&self.due), u32::MAX);
        }
    }
}

pub const PAGE_READONLY:   u32 = 0x02;
pub const PAGE_READWRITE:  u32 = 0x04;
pub const PAGE_EXECUTE:    u32 = 0x10;
pub const PAGE_EXECUTE_RW: u32 = 0x40;

impl KernelObject for SectionObject {
    fn obj_type(&self) -> ObjectType { ObjectType::Section }
    fn debug_name(&self) -> &str { self.name.as_deref().unwrap_or("<unnamed section>") }
}

// =====================================================================
// -----| Handle Table |-----
// =====================================================================
//
// Each process owns a HandleTable. A Handle is just a u32: 0 is never one,
// and the others are four times an index (from 1) into the process's private
// entry array. As on Windows, a handle's low two bits are the program's own:
// they're ignored here. (OVERLAPPED.hEvent's low bit asks for no completion
// packet, so a handle of ours must have it clear.)
//
// We avoid the `Any` / `downcast` pattern (which requires std) by storing
// the concrete object type as a `KernelObjectRef` enum alongside the
// access mask. Typed accessors simply pattern-match on this enum.

pub type Handle = u32;
pub const INVALID_HANDLE_VALUE: Handle = 0xFFFFFFFF;

/// Typed wrapper so we can recover concrete Arc<T> without Any/downcast.
#[derive(Clone)]
pub enum KernelObjectRef {
    Event(Arc<EventObject>),
    Mutex(Arc<MutexObject>),
    Semaphore(Arc<SemaphoreObject>),
    Section(Arc<SectionObject>),
    Console(Arc<crate::nt::console::Console>),
    File(Arc<crate::nt::file::FileObject>),
    Process(Arc<crate::sched::process::Process>),
    Thread(Arc<crate::nt::process::ThreadObj>),
    /// An end of a pipe, named or not (nt/pipe.rs).
    Pipe(Arc<crate::nt::pipe::PipeEnd>),
    /// A completion port (nt/io.rs).
    Port(Arc<crate::nt::io::PortHandle>),
    /// A job (nt/job.rs).
    Job(Arc<crate::nt::job::JobHandle>),
    /// The NUL device: reads end at once, writes go nowhere.
    Null,
    /// The folder every named pipe is in (\Device\NamedPipe\): names
    /// relative to it are pipes'.
    PipeFolder,
    /// A Winsock socket (nt/socket.rs).
    Socket(Arc<crate::nt::socket::SocketObj>),
    /// A console screen buffer: a console's output side (console.rs).
    ConsoleBuffer(Arc<crate::nt::console::BufferObj>),
    Directory(Arc<DirectoryObject>),
    Timer(Arc<TimerObject>),
    Link(Arc<LinkObject>),
    /// A 3D render target or texture (nt/gpu3d.rs).
    Gpu3d(Arc<crate::nt::gpu3d::Gpu3d>),
    /// A sound stream (nt/sound.rs).
    Sound(Arc<crate::nt::sound::SoundHandle>),
    /// A device a Windows driver made, opened by name (ntos/io.rs).
    Device(Arc<crate::nt::ntos::io::DeviceHandle>),
    /// A window station, and a desktop in one (nt/winsta.rs).
    Station(Arc<crate::nt::winsta::Station>),
    Desktop(Arc<crate::nt::winsta::Desktop>),
    /// An access token (security/token.rs).
    Token(Arc<crate::security::token::Token>),
}

impl KernelObjectRef {
    pub fn obj_type(&self) -> ObjectType {
        match self {
            Self::Event(_)     => ObjectType::Event,
            Self::Mutex(_)     => ObjectType::Mutex,
            Self::Semaphore(_) => ObjectType::Semaphore,
            Self::Section(_)   => ObjectType::Section,
            Self::Console(_)   => ObjectType::Console,
            Self::File(_)      => ObjectType::File,
            Self::Process(_)   => ObjectType::Process,
            Self::Thread(_)    => ObjectType::Thread,
            Self::Pipe(_)      => ObjectType::File,
            Self::Port(_)      => ObjectType::IoCompletion,
            Self::Null | Self::PipeFolder => ObjectType::File,
            Self::Socket(_)    => ObjectType::File,
            Self::ConsoleBuffer(_) => ObjectType::Console,
            Self::Directory(_) => ObjectType::Directory,
            Self::Timer(_)     => ObjectType::Event,
            Self::Link(_)      => ObjectType::Directory,
            Self::Gpu3d(_)     => ObjectType::File,
            Self::Sound(_)     => ObjectType::File,
            Self::Device(_)    => ObjectType::File,
            Self::Station(_)   => ObjectType::WindowStation,
            Self::Desktop(_)   => ObjectType::Desktop,
            Self::Token(_)     => ObjectType::Token,
            Self::Job(_)       => ObjectType::Job,
        }
    }
}

/// In `HandleEntry::attributes`: SetHandleInformation cleared
/// HANDLE_FLAG_INHERIT (handles are inheritable unless told otherwise).
pub const HANDLE_NO_INHERIT: u32 = 0x8000_0000;

#[derive(Clone)]
pub struct HandleEntry {
    pub object:      KernelObjectRef,
    pub access_mask: u32,
    pub attributes:  u32,
}

pub struct HandleTable {
    /// entries[0] is always None — handle 0 is reserved as invalid.
    entries: Vec<Option<HandleEntry>>,
}

impl HandleTable {
    pub fn new() -> Self {
        let mut entries = Vec::new();
        entries.push(None); // Slot 0 = invalid
        Self { entries }
    }

    /// Handles open in the table.
    pub fn count(&self) -> usize { self.entries.iter().flatten().count() }
    fn index(handle: Handle) -> usize {
        (handle >> 2) as usize
    }

    /// Allocate a new handle for the given object. Returns the opaque handle value.
    pub fn allocate_ref(&mut self, object: KernelObjectRef, access_mask: u32, attributes: u32) -> Handle {
        for (i, slot) in self.entries.iter_mut().enumerate().skip(1) {
            if slot.is_none() {
                *slot = Some(HandleEntry { object, access_mask, attributes });
                return (i * 4) as Handle;
            }
        }
        let handle = (self.entries.len() * 4) as Handle;
        self.entries.push(Some(HandleEntry { object, access_mask, attributes }));
        handle
    }

    /// Convenience: allocate an event handle.
    pub fn allocate_event(&mut self, obj: Arc<EventObject>, access_mask: u32) -> Handle {
        self.allocate_ref(KernelObjectRef::Event(obj), access_mask, 0)
    }
    pub fn allocate_mutex(&mut self, obj: Arc<MutexObject>, access_mask: u32) -> Handle {
        self.allocate_ref(KernelObjectRef::Mutex(obj), access_mask, 0)
    }
    pub fn allocate_semaphore(&mut self, obj: Arc<SemaphoreObject>, access_mask: u32) -> Handle {
        self.allocate_ref(KernelObjectRef::Semaphore(obj), access_mask, 0)
    }
    pub fn allocate_section(&mut self, obj: Arc<SectionObject>, access_mask: u32) -> Handle {
        self.allocate_ref(KernelObjectRef::Section(obj), access_mask, 0)
    }

    /// A copy of every inheritable handle, at the same values.
    pub fn duplicate_all(&self) -> Self {
        let entries = self
            .entries
            .iter()
            .map(|e| e.as_ref().filter(|e| e.attributes & HANDLE_NO_INHERIT == 0).cloned())
            .collect();
        Self { entries }
    }

    /// Copies of just `these`, at the same values. None: one isn't a handle
    /// here, or isn't for children.
    pub fn duplicate_these(&self, these: &[u64]) -> Option<Self> {
        let mut entries = Vec::new();
        entries.resize_with(self.entries.len(), || None);
        for &h in these {
            let i = Self::index(u32::try_from(h).ok()?);
            *entries.get_mut(i)? = Some(self.entries.get(i)?.as_ref().filter(|e| e.attributes & HANDLE_NO_INHERIT == 0)?.clone());
        }
        Some(Self { entries })
    }

    /// A process this table holds a handle to.
    pub fn find_process(&self, pid: u32) -> Option<Arc<crate::sched::process::Process>> {
        self.entries.iter().flatten().find_map(|e| match &e.object {
            KernelObjectRef::Process(p) if p.pid == pid => Some(p.clone()),
            _ => None,
        })
    }

    /// The access `handle` was given.
    pub fn access(&self, handle: Handle) -> Option<u32> {
        self.entries.get(Self::index(handle))?.as_ref().map(|e| e.access_mask)
    }

    /// Whether children get a copy of `handle` (HANDLE_FLAG_INHERIT).
    pub fn inheritable(&self, handle: Handle) -> Option<bool> {
        let e = self.entries.get(Self::index(handle))?.as_ref()?;
        Some(e.attributes & HANDLE_NO_INHERIT == 0)
    }

    pub fn set_inheritable(&mut self, handle: Handle, inherit: bool) -> bool {
        match self.entries.get_mut(Self::index(handle)).and_then(|e| e.as_mut()) {
            Some(e) => {
                if inherit {
                    e.attributes &= !HANDLE_NO_INHERIT;
                } else {
                    e.attributes |= HANDLE_NO_INHERIT;
                }
                true
            }
            None => false,
        }
    }

    /// Get the raw enum ref for any handle.
    pub fn get_ref(&self, handle: Handle) -> Option<&KernelObjectRef> {
        let idx = Self::index(handle);
        if idx == 0 || idx >= self.entries.len() { return None; }
        self.entries[idx].as_ref().map(|e| &e.object)
    }

    /// Typed accessors — return None on wrong type or invalid handle.
    pub fn as_event(&self, handle: Handle) -> Option<Arc<EventObject>> {
        match self.get_ref(handle)? {
            KernelObjectRef::Event(e) => Some(e.clone()),
            _ => None,
        }
    }
    pub fn as_mutex(&self, handle: Handle) -> Option<Arc<MutexObject>> {
        match self.get_ref(handle)? {
            KernelObjectRef::Mutex(m) => Some(m.clone()),
            _ => None,
        }
    }
    pub fn as_semaphore(&self, handle: Handle) -> Option<Arc<SemaphoreObject>> {
        match self.get_ref(handle)? {
            KernelObjectRef::Semaphore(s) => Some(s.clone()),
            _ => None,
        }
    }
    pub fn as_section(&self, handle: Handle) -> Option<Arc<SectionObject>> {
        match self.get_ref(handle)? {
            KernelObjectRef::Section(s) => Some(s.clone()),
            _ => None,
        }
    }

    /// Return the ObjectType for a live handle without cloning.
    pub fn get_type(&self, handle: Handle) -> Option<ObjectType> {
        Some(self.get_ref(handle)?.obj_type())
    }

    /// Check if a handle grants a specific access right.
    pub fn check_access(&self, handle: Handle, required: u32) -> bool {
        let idx = Self::index(handle);
        if idx == 0 || idx >= self.entries.len() { return false; }
        self.entries[idx].as_ref().map_or(false, |e| e.access_mask & required == required)
    }

    /// Take a handle out. Let the table's lock go before dropping what it
    /// referred to (`Process::close_handle` does): the last handle to an
    /// object can end other programs' requests, or write a file back.
    pub fn take(&mut self, handle: Handle) -> Option<HandleEntry> {
        let idx = Self::index(handle);
        if idx == 0 || idx >= self.entries.len() { return None; }
        self.entries[idx].take()
    }

    /// Take every handle out of the table, to be dropped without its lock.
    ///
    /// Called during process teardown — without it the object manager kept a
    /// reference to every kernel object the dead process ever opened, so
    /// events/mutants/sections were never actually released.
    pub fn take_all(&mut self) -> Vec<HandleEntry> {
        self.entries.iter_mut().filter_map(|e| e.take()).collect()
    }

    /// Every handle, its access, and whether children get it.
    pub fn list(&self) -> Vec<(Handle, u32, bool)> {
        let one = |(i, e): (usize, &Option<HandleEntry>)| e.as_ref().map(|e| ((i * 4) as Handle, e.access_mask, e.attributes & HANDLE_NO_INHERIT == 0));
        self.entries.iter().enumerate().filter_map(one).collect()
    }

    pub fn live_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_some()).count()
    }
}

// =====================================================================
// -----| Object Namespace |-----
// =====================================================================
//
// The NT namespace is a directory tree — names only, no stored objects.
// Object lookup goes through HandleTable; the namespace is for listing.

pub struct NamespaceNode {
    pub name:     String,
    pub children: Vec<NamespaceNode>,
}

impl NamespaceNode {
    pub fn dir(name: &str) -> Self {
        Self { name: String::from(name), children: Vec::new() }
    }

    fn child(&self, name: &str) -> Option<&NamespaceNode> {
        self.children.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }

    fn child_mut(&mut self, name: &str) -> Option<&mut NamespaceNode> {
        self.children.iter_mut().find(|c| c.name.eq_ignore_ascii_case(name))
    }
}

pub struct ObjectNamespace {
    root: NamespaceNode,
}

impl ObjectNamespace {
    pub fn new() -> Self {
        let mut root = NamespaceNode::dir("\\");

        let mut device = NamespaceNode::dir("Device");
        device.children.push(NamespaceNode::dir("HarddiskVolume0"));
        device.children.push(NamespaceNode::dir("Keyboard0"));
        device.children.push(NamespaceNode::dir("Pipe"));
        device.children.push(NamespaceNode::dir("Null"));
        device.children.push(NamespaceNode::dir("Console"));
        root.children.push(device);

        root.children.push(NamespaceNode::dir("BaseNamedObjects"));
        root.children.push(NamespaceNode::dir("Sessions"));
        root.children.push(NamespaceNode::dir("KernelObjects"));
        root.children.push(NamespaceNode::dir("??"));

        Self { root }
    }

    fn split_path(path: &str) -> Vec<&str> {
        path.split('\\').filter(|s| !s.is_empty()).collect()
    }

    /// List the children of a directory node.
    pub fn list_dir(&self, path: &str) -> Vec<&str> {
        let segs = Self::split_path(path);
        let mut node = &self.root;
        for seg in &segs {
            match node.child(seg) {
                Some(n) => node = n,
                None    => return Vec::new(),
            }
        }
        node.children.iter().map(|c| c.name.as_str()).collect()
    }

    /// Register a named entry (creates intermediate dirs as needed).
    pub fn insert(&mut self, path: &str) -> Result<(), &'static str> {
        let segs = Self::split_path(path);
        if segs.is_empty() { return Err("Empty namespace path"); }
        let mut node = &mut self.root;
        for seg in &segs[..segs.len() - 1] {
            if node.child(seg).is_none() {
                node.children.push(NamespaceNode::dir(seg));
            }
            node = node.child_mut(seg).unwrap();
        }
        let leaf = segs.last().unwrap();
        if node.child(leaf).is_none() {
            node.children.push(NamespaceNode::dir(leaf));
        }
        Ok(())
    }

    /// Remove a named entry.
    pub fn remove(&mut self, path: &str) -> bool {
        let segs = Self::split_path(path);
        if segs.is_empty() { return false; }
        let mut node = &mut self.root;
        for seg in &segs[..segs.len() - 1] {
            match node.child_mut(seg) {
                Some(n) => node = n,
                None    => return false,
            }
        }
        let leaf = segs.last().unwrap();
        let before = node.children.len();
        node.children.retain(|c| !c.name.eq_ignore_ascii_case(leaf));
        node.children.len() < before
    }
}

// =====================================================================
// -----| Object Manager |-----
// =====================================================================
//
// The ObjectManager is the single authority for creating and looking up
// kernel objects. It owns the namespace tree and provides factory methods
// that both construct the object and register it if a name is supplied.

pub struct ObjectManager {
    pub namespace: ObjectNamespace,
    next_obj_id:   u64,
}

impl ObjectManager {
    pub const fn new() -> Self {
        Self {
            namespace:   ObjectNamespace { root: NamespaceNode {
                name:     String::new(),
                children: Vec::new(),
            }},
            next_obj_id: 1,
        }
    }

    /// Call once from kernel_main to populate the namespace tree.
    pub fn init(&mut self) {
        self.namespace = ObjectNamespace::new();
        println!("[OBJMGR] Namespace initialised. Standard NT directories created.");
        println!("[OBJMGR]   \\Device\\       — Hardware device objects");
        println!("[OBJMGR]   \\BaseNamedObjects\\ — User-visible named sync primitives");
        println!("[OBJMGR]   \\??\\            — DOS device aliases");
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_obj_id;
        self.next_obj_id += 1;
        id
    }

    // ----- Factory: Event -----

    pub fn create_event(
        &mut self,
        name: Option<&str>,
        auto_reset: bool,
        initial_state: bool,
    ) -> Arc<EventObject> {
        let obj = Arc::new(EventObject::new(name.map(String::from), auto_reset, initial_state));
        if let Some(n) = name {
            let path = alloc::format!("\\BaseNamedObjects\\{}", n);
            let _ = self.namespace.insert(&path);
        }
        println!("[OBJMGR] CreateEvent: {} auto_reset={} initial_state={}",
            name.unwrap_or("<anon>"), auto_reset, initial_state);
        obj
    }

    // ----- Factory: Mutex -----

    pub fn create_mutex(
        &mut self,
        name: Option<&str>,
        initially_owned: bool,
    ) -> Arc<MutexObject> {
        let obj = Arc::new(MutexObject::new(name.map(String::from), initially_owned));
        if let Some(n) = name {
            let path = alloc::format!("\\BaseNamedObjects\\{}", n);
            let _ = self.namespace.insert(&path);
        }
        println!("[OBJMGR] CreateMutex: {} initially_owned={}",
            name.unwrap_or("<anon>"), initially_owned);
        obj
    }

    // ----- Factory: Semaphore -----

    pub fn create_semaphore(
        &mut self,
        name: Option<&str>,
        initial_count: i32,
        max_count: i32,
    ) -> Arc<SemaphoreObject> {
        let obj = Arc::new(SemaphoreObject::new(name.map(String::from), initial_count, max_count));
        if let Some(n) = name {
            let path = alloc::format!("\\BaseNamedObjects\\{}", n);
            let _ = self.namespace.insert(&path);
        }
        println!("[OBJMGR] CreateSemaphore: {} count={}/{}",
            name.unwrap_or("<anon>"), initial_count, max_count);
        obj
    }

    // ----- Factory: Section -----

    pub fn create_section(
        &mut self,
        name: Option<&str>,
        size: usize,
        page_protection: u32,
    ) -> Arc<SectionObject> {
        let obj = Arc::new(SectionObject::new(size as u64, page_protection, None));
        if let Some(n) = name {
            let path = alloc::format!("\\BaseNamedObjects\\{}", n);
            let _ = self.namespace.insert(&path);
        }
        println!("[OBJMGR] CreateSection: {} size={} prot={:#x}",
            name.unwrap_or("<anon>"), size, page_protection);
        obj
    }

}

// Global singleton — initialised lazily by init().
pub static OBJECT_MANAGER: Mutex<ObjectManager> = Mutex::new(ObjectManager::new());

/// Call from kernel_main after the heap is ready.
pub fn init() {
    OBJECT_MANAGER.lock().init();
}

// =====================================================================
// -----| NT Status Codes |-----
// =====================================================================

pub const STATUS_SUCCESS:                u64 = 0x00000000;
pub const STATUS_PENDING:                u64 = 0x00000103;
pub const STATUS_TIMEOUT:                u64 = 0x00000102;
pub const STATUS_OBJECT_NAME_EXISTS:     u64 = 0x40000000;
pub const STATUS_INVALID_HANDLE:         u64 = 0xC0000008;
pub const STATUS_ACCESS_DENIED:          u64 = 0xC0000022;
pub const STATUS_OBJECT_NAME_NOT_FOUND:  u64 = 0xC0000034;
pub const STATUS_OBJECT_NAME_COLLISION:  u64 = 0xC0000035;
pub const STATUS_NOT_IMPLEMENTED:        u64 = 0xC0000002;
pub const STATUS_INVALID_PARAMETER:      u64 = 0xC000000D;
pub const STATUS_NO_MEMORY:              u64 = 0xC0000017;
pub const STATUS_SEMAPHORE_LIMIT:        u64 = 0xC0000047;
pub const STATUS_MUTANT_NOT_OWNED:       u64 = 0xC0000046;

// =====================================================================
// -----| Access Masks |-----
// =====================================================================

pub const SYNCHRONIZE:             u32 = 0x00100000;
pub const EVENT_MODIFY_STATE:      u32 = 0x0002;
pub const EVENT_ALL_ACCESS:        u32 = 0x1F0003;
pub const MUTANT_QUERY_STATE:      u32 = 0x0001;
pub const MUTANT_ALL_ACCESS:       u32 = 0x1F0001;
pub const SEMAPHORE_MODIFY_STATE:  u32 = 0x0002;
pub const SEMAPHORE_ALL_ACCESS:    u32 = 0x1F0003;
pub const SECTION_QUERY:           u32 = 0x0001;
pub const SECTION_MAP_WRITE:       u32 = 0x0002;
pub const SECTION_MAP_READ:        u32 = 0x0004;
pub const SECTION_ALL_ACCESS:      u32 = 0x1F01FF;

// =====================================================================
// -----| NT Syscall Dispatcher |-----
// =====================================================================
//
// This free function is called by the WindowsSubsystem syscall handler
// for any syscall ID that maps to an Object Manager operation.
// Keeping this logic here prevents subsystem.rs from growing unboundedly.
//
// Simplified arg conventions (real NT passes pointer-heavy structs):
//   NtCreateEvent    (0x48): arg0=name_ptr|0, arg1=auto_reset, arg2=init_state
//   NtOpenEvent      (0x78): arg0=name_ptr    (currently stubbed — returns INVALID)
//   NtSetEvent       (0x0E): arg0=handle
//   NtClearEvent     (0xCE): arg0=handle
//   NtCreateMutant   (0x5C): arg0=name_ptr|0, arg1=initial_owner, arg2=_
//   NtReleaseMutant  (0xAB): arg0=handle
//   NtCreateSemaphore(0x5E): arg0=name_ptr|0, arg1=init_count,   arg2=max_count
//   NtReleaseSemaphore(0xAC): arg0=handle,    arg1=release_count, arg2=_
//   NtCreateSection  (0x4A): arg0=name_ptr|0, arg1=size,         arg2=protection
//   NtClose          (0x0F): arg0=handle
//   NtWaitForSingleObject(0x04): arg0=handle, arg1=timeout_ms (0=poll), arg2=_
//
// Return value is an NTSTATUS code packed into u64.

pub fn dispatch_nt_object_syscall(syscall_id: u64, arg0: u64, arg1: u64, arg2: u64) -> u64 {
    // We need the caller's handle table — get it through the active process.
    use crate::sched::process::PROCESSOR;

    let process_arc = match PROCESSOR.lock().get_active() {
        Some(p) => p,
        None => {
            println!("[OBJMGR] NT syscall {:#x} called with no active process!", syscall_id);
            return STATUS_ACCESS_DENIED;
        }
    };
    let pid = process_arc.pid;

    match syscall_id {

        // ----- NtCreateEvent -----
        0x48 => {
            let auto_reset    = arg1 != 0;
            let initial_state = arg2 != 0;
            let obj = OBJECT_MANAGER.lock().create_event(None, auto_reset, initial_state);
            let handle = process_arc.handles.lock().allocate_event(obj, EVENT_ALL_ACCESS);
            println!("[OBJMGR] NtCreateEvent -> handle {}", handle);
            handle as u64
        }

        // ----- NtOpenEvent -----
        // arg0 = either a PUNICODE_STRING pointer (user address) or a raw
        //        handle value when the caller passes a pre-created handle.
        //
        // Naming convention for VEILOS simplified ABI:
        //   arg0 >= 0x1000  → treat as a user-space pointer to a
        //                     null-terminated UTF-16LE name string;
        //                     look up in \BaseNamedObjects\.
        //   arg0 < 0x1000   → treat as an existing handle (duplicate / alias).
        //   arg0 == 0       → anonymous; create a new unnamed event.
        //
        // arg1 = desired access mask (EVENT_ALL_ACCESS = 0x1F0003).
        // arg2 = auto_reset flag (used only when creating a new anonymous event).
        0x78 => {
            const EVENT_ALL_ACCESS: u32 = 0x001F_0003;
            let desired_access = if arg1 == 0 { EVENT_ALL_ACCESS } else { arg1 as u32 };

            if arg0 == 0 {
                // Fully anonymous: create a new auto-reset event in the non-signaled state.
                let obj = OBJECT_MANAGER.lock().create_event(None, arg2 != 0, false);
                let handle = process_arc.handles.lock().allocate_event(obj, desired_access);
                println!("[OBJMGR] NtOpenEvent (anon) -> handle {}", handle);
                handle as u64

            } else if arg0 < 0x1000 {
                // Handle-alias path: arg0 is already a valid handle in this
                // process's handle table.  Verify it refers to an event and
                // return a new handle entry pointing to the same Arc.
                let existing = process_arc.handles.lock().as_event(arg0 as Handle);
                match existing {
                    Some(ev) => {
                        let handle = process_arc.handles.lock().allocate_event(ev, desired_access);
                        println!("[OBJMGR] NtOpenEvent alias handle={} -> {}", arg0, handle);
                        handle as u64
                    }
                    None => {
                        println!("[OBJMGR] NtOpenEvent: alias handle {} is not an event", arg0);
                        INVALID_HANDLE_VALUE as u64
                    }
                }

            } else {
                // Named-object path: arg0 is a user-space pointer to a
                // null-terminated ASCII or UTF-16LE string.
                // We read it as ASCII (byte-by-byte, stopping at NUL or NUL-word).
                let name = {
                    let ptr = crate::arch::usercopy::User::<u8>::at(arg0);
                    let mut s = alloc::string::String::new();
                    for i in 0..256usize {
                        let b = ptr.add(i).get();
                        if b == 0 { break; }
                        // Skip the high byte of UTF-16LE pairs (every odd byte = 0x00
                        // for ASCII-range names).
                        if b != 0x00 { s.push(b as char); }
                    }
                    s
                };

                if name.is_empty() {
                    // Pointer exists but name is empty → anonymous.
                    let obj = OBJECT_MANAGER.lock().create_event(None, arg2 != 0, false);
                    let handle = process_arc.handles.lock().allocate_event(obj, desired_access);
                    println!("[OBJMGR] NtOpenEvent (empty name, anon) -> handle {}", handle);
                    return handle as u64;
                }

                println!("[OBJMGR] NtOpenEvent: looking up '{}' in \\BaseNamedObjects\\", name);

                // Check whether an event with this name already exists in any
                // live process's handle table.  We search all processes for
                // a named EventObject matching `name`.
                let existing_obj: Option<alloc::sync::Arc<EventObject>> = {
                    let procs = crate::sched::process::PROCESSOR.lock();
                    procs.processes.iter().find_map(|p| {
                        let table = p.handles.lock();
                        // Scan all handle entries for a matching named event.
                        table.entries.iter().flatten().find_map(|entry| {
                            if let KernelObjectRef::Event(ref ev) = entry.object {
                                if ev.name.as_deref()
                                    .map(|n| n.eq_ignore_ascii_case(&name))
                                    .unwrap_or(false)
                                {
                                    return Some(ev.clone());
                                }
                            }
                            None
                        })
                    })
                };

                match existing_obj {
                    Some(ev) => {
                        // Found — open a new handle to the same Arc.
                        let handle = process_arc.handles.lock().allocate_event(ev, desired_access);
                        println!("[OBJMGR] NtOpenEvent '{}' -> handle {}", name, handle);
                        handle as u64
                    }
                    None => {
                        // Not found — create a new named event so the caller
                        // can proceed (matches Windows behaviour for
                        // CreateEvent with a name that doesn't yet exist).
                        let obj = OBJECT_MANAGER.lock().create_event(
                            Some(&name), arg2 != 0, false,
                        );
                        let handle = process_arc.handles.lock().allocate_event(obj, desired_access);
                        println!("[OBJMGR] NtOpenEvent '{}' not found, created -> handle {}", name, handle);
                        handle as u64
                    }
                }
            }
        }

        // ----- NtSetEvent -----
        0x0E => {
            let handle = arg0 as Handle;
            match process_arc.handles.lock().as_event(handle) {
                Some(ev) => { ev.set(); println!("[OBJMGR] NtSetEvent handle={}", handle); STATUS_SUCCESS }
                None     => { println!("[OBJMGR] NtSetEvent: invalid handle {}", handle); STATUS_INVALID_HANDLE }
            }
        }

        // ----- NtClearEvent / NtResetEvent -----
        0xCE | 0x9D => {
            let handle = arg0 as Handle;
            match process_arc.handles.lock().as_event(handle) {
                Some(ev) => { ev.reset(); println!("[OBJMGR] NtResetEvent handle={}", handle); STATUS_SUCCESS }
                None     => { println!("[OBJMGR] NtResetEvent: invalid handle {}", handle); STATUS_INVALID_HANDLE }
            }
        }

        // ----- NtCreateMutant -----
        0x5C => {
            let initially_owned = arg1 != 0;
            let obj = OBJECT_MANAGER.lock().create_mutex(None, initially_owned);
            let handle = process_arc.handles.lock().allocate_mutex(obj, MUTANT_ALL_ACCESS);
            println!("[OBJMGR] NtCreateMutant -> handle {}", handle);
            handle as u64
        }

        // ----- NtOpenMutant -----
        0x77 => {
            println!("[OBJMGR] NtOpenMutant: user-mode name resolution not yet implemented.");
            INVALID_HANDLE_VALUE as u64
        }

        // ----- NtReleaseMutant -----
        0xAB => {
            let handle = arg0 as Handle;
            match process_arc.handles.lock().as_mutex(handle) {
                Some(m) => {
                    match m.release(pid) {
                        Ok(prev) => {
                            println!("[OBJMGR] NtReleaseMutant handle={} (was recursion={})", handle, prev);
                            STATUS_SUCCESS
                        }
                        Err(e) => {
                            println!("[OBJMGR] NtReleaseMutant FAILED: {}", e);
                            STATUS_MUTANT_NOT_OWNED
                        }
                    }
                }
                None => { println!("[OBJMGR] NtReleaseMutant: invalid handle {}", handle); STATUS_INVALID_HANDLE }
            }
        }

        // ----- NtCreateSemaphore -----
        0x5E => {
            let initial_count = arg1 as i32;
            let max_count     = if arg2 == 0 { i32::MAX } else { arg2 as i32 };
            let obj = OBJECT_MANAGER.lock().create_semaphore(None, initial_count, max_count);
            let handle = process_arc.handles.lock().allocate_semaphore(obj, SEMAPHORE_ALL_ACCESS);
            println!("[OBJMGR] NtCreateSemaphore -> handle {}", handle);
            handle as u64
        }

        // ----- NtOpenSemaphore -----
        0x7A => {
            println!("[OBJMGR] NtOpenSemaphore: user-mode name resolution not yet implemented.");
            INVALID_HANDLE_VALUE as u64
        }

        // ----- NtReleaseSemaphore -----
        0xAC => {
            let handle        = arg0 as Handle;
            let release_count = if arg1 == 0 { 1 } else { arg1 as i32 };
            match process_arc.handles.lock().as_semaphore(handle) {
                Some(sem) => {
                    match sem.release(release_count) {
                        Ok(prev) => {
                            println!("[OBJMGR] NtReleaseSemaphore handle={} released {} (was {})", handle, release_count, prev);
                            STATUS_SUCCESS
                        }
                        Err(e) => {
                            println!("[OBJMGR] NtReleaseSemaphore FAILED: {}", e);
                            STATUS_SEMAPHORE_LIMIT
                        }
                    }
                }
                None => { println!("[OBJMGR] NtReleaseSemaphore: invalid handle {}", handle); STATUS_INVALID_HANDLE }
            }
        }

        // ----- NtCreateSection -----
        0x4A => {
            let size       = arg1 as usize;
            let protection = if arg2 == 0 { PAGE_READWRITE } else { arg2 as u32 };
            if size == 0 {
                println!("[OBJMGR] NtCreateSection: size cannot be zero");
                return STATUS_INVALID_PARAMETER;
            }
            let obj = OBJECT_MANAGER.lock().create_section(None, size, protection);
            let handle = process_arc.handles.lock().allocate_section(obj, SECTION_ALL_ACCESS);
            println!("[OBJMGR] NtCreateSection -> handle {} ({} bytes)", handle, size);
            handle as u64
        }

        // ----- NtOpenSection -----
        0x79 => {
            println!("[OBJMGR] NtOpenSection: user-mode name resolution not yet implemented.");
            INVALID_HANDLE_VALUE as u64
        }

        // ----- NtClose -----
        0x0F => {
            let handle = arg0 as Handle;
            let closed = process_arc.close_handle(handle);
            if closed {
                println!("[OBJMGR] NtClose: handle {} freed", handle);
                STATUS_SUCCESS
            } else {
                println!("[OBJMGR] NtClose: invalid handle {}", handle);
                STATUS_INVALID_HANDLE
            }
        }

        // ----- NtWaitForSingleObject -----
        // We implement a non-blocking "try-once" check. True blocking waits
        // require integrating with the Task executor (future work).
        0x04 => {
            let handle   = arg0 as Handle;
            let _timeout = arg1;

            let obj_type = match process_arc.handles.lock().get_type(handle) {
                Some(t) => t,
                None => {
                    println!("[OBJMGR] NtWaitForSingleObject: invalid handle {}", handle);
                    return STATUS_INVALID_HANDLE;
                }
            };

            match obj_type {
                ObjectType::Event => {
                    if let Some(ev) = process_arc.handles.lock().as_event(handle) {
                        if ev.test_and_consume() {
                            println!("[OBJMGR] NtWait(Event): signaled — returning SUCCESS");
                            return STATUS_SUCCESS;
                        }
                    }
                }
                ObjectType::Mutex => {
                    if let Some(m) = process_arc.handles.lock().as_mutex(handle) {
                        if m.try_acquire(pid) {
                            println!("[OBJMGR] NtWait(Mutex): acquired — returning SUCCESS");
                            return STATUS_SUCCESS;
                        }
                    }
                }
                ObjectType::Semaphore => {
                    if let Some(s) = process_arc.handles.lock().as_semaphore(handle) {
                        if s.try_acquire() {
                            println!("[OBJMGR] NtWait(Semaphore): acquired — returning SUCCESS");
                            return STATUS_SUCCESS;
                        }
                    }
                }
                t => {
                    println!("[OBJMGR] NtWaitForSingleObject: unsupported object type {:?}", t);
                    return STATUS_NOT_IMPLEMENTED;
                }
            }

            println!("[OBJMGR] NtWaitForSingleObject handle={}: not ready — STATUS_TIMEOUT", handle);
            STATUS_TIMEOUT
        }

        _ => STATUS_NOT_IMPLEMENTED,
    }
}

impl KernelObjectRef {
    /// Are they the same object, not only alike?
    pub fn same(&self, other: &Self) -> bool {
        macro_rules! same {
            ($($kind:ident)*) => {
                match (self, other) {
                    $((Self::$kind(a), Self::$kind(b)) => Arc::ptr_eq(a, b),)*
                    (Self::Null, Self::Null) | (Self::PipeFolder, Self::PipeFolder) => true,
                    _ => false,
                }
            };
        }
        same!(Event Mutex Semaphore Section Console File Process Thread Pipe Port Socket ConsoleBuffer Directory Timer Link Gpu3d Sound Device Station Desktop Token)
    }
}

/// NtCompareObjects(first, second).
pub fn compare(proc: &crate::sched::process::Process, a: u64, b: u64) -> nt_abi::NtStatus {
    const NOT_SAME_OBJECT: nt_abi::NtStatus = 0xC000_01ACu32 as nt_abi::NtStatus;
    let object = |h| crate::nt::process::object(proc, h);
    match (object(a), object(b)) {
        (Some(a), Some(b)) if a.same(&b) => status::SUCCESS,
        (Some(_), Some(_)) => NOT_SAME_OBJECT,
        _ => status::INVALID_HANDLE,
    }
}

impl KernelObjectRef {
    /// Its type's name among Windows' object types. (A console's handles are
    /// files there.)
    fn type_name(&self) -> &'static str {
        match self {
            Self::Timer(_) => return "Timer",
            Self::Link(_) => return "SymbolicLink",
            _ => {}
        }
        match self.obj_type() {
            ObjectType::Event => "Event",
            ObjectType::Mutex => "Mutant",
            ObjectType::Semaphore => "Semaphore",
            ObjectType::Section => "Section",
            ObjectType::File | ObjectType::Console => "File",
            ObjectType::Directory => "Directory",
            ObjectType::Process => "Process",
            ObjectType::Thread => "Thread",
            ObjectType::WindowStation => "WindowStation",
            ObjectType::Desktop => "Desktop",
            ObjectType::IoCompletion => "IoCompletion",
            ObjectType::Token => "Token",
            ObjectType::Job => "Job",
        }
    }

    /// Its whole name among NT's (`\Device\...`), if it has one.
    fn full_name(&self) -> Option<String> {
        use crate::nt::ipc::canonical;
        const SESSION: &str = "\\Sessions\\1";
        Some(match self {
            Self::File(f) => alloc::format!("\\Device\\HarddiskVolume0{}", f.current_path().replace('/', "\\")),
            Self::Pipe(p) if p.name().is_empty() => String::from("\\Device\\NamedPipe"),
            Self::Pipe(p) => alloc::format!("\\Device\\NamedPipe\\{}", p.name().trim_start_matches("\\\\.\\pipe\\")),
            Self::PipeFolder => String::from("\\Device\\NamedPipe\\"),
            Self::Null => String::from("\\Device\\Null"),
            Self::Console(_) | Self::ConsoleBuffer(_) => String::from("\\Device\\ConDrv"),
            Self::Socket(_) => String::from("\\Device\\Afd"),
            Self::Station(s) => alloc::format!("{SESSION}\\Windows\\WindowStations\\{}", s.name()),
            Self::Desktop(d) => alloc::format!("\\{}", d.name()),
            Self::Directory(d) if canonical(&d.name).is_empty() => alloc::format!("{SESSION}\\BaseNamedObjects"),
            Self::Directory(d) => alloc::format!("{SESSION}\\BaseNamedObjects\\{}", canonical(&d.name)),
            _ => {
                let name = crate::nt::ipc::name_of(self)?;
                if name.starts_with("AppContainerNamedObjects\\") { alloc::format!("{SESSION}\\{name}") } else { alloc::format!("{SESSION}\\BaseNamedObjects\\{name}") }
            }
        })
    }
}

/// NtQueryObject(handle, class, out*, length, ReturnLength*):
/// ObjectBasicInformation, ObjectNameInformation, ObjectTypeInformation and
/// ObjectHandleFlagInformation.
pub fn query(proc: &crate::sched::process::Process, handle: u64, class: u32, out: u64, length: usize, needed: u64) -> nt_abi::NtStatus {
    use crate::arch::usercopy;
    use crate::mm::memory::user_ptr_writable;
    let Some(object) = crate::nt::process::object(proc, handle) else { return status::INVALID_HANDLE };
    // (The pseudo-handles aren't in the table.)
    let small = u32::try_from(handle).ok();
    let (inherit, access, handles) = {
        let table = proc.handles.lock();
        (
            small.and_then(|h| table.inheritable(h)).unwrap_or(false),
            small.and_then(|h| table.access(h)).unwrap_or(0x001F_FFFF),
            table.entries.iter().flatten().filter(|e| e.object.same(&object)).count() as u32,
        )
    };
    let mut info = Vec::new();
    match class {
        0 => {
            // OBJECT_BASIC_INFORMATION: Attributes, GrantedAccess, HandleCount,
            // PointerCount, then sizes that aren't kept. The counts are of
            // this process's handles.
            info.resize(56, 0u8);
            for (i, v) in [if inherit { 2 } else { 0 }, access, handles, handles].into_iter().enumerate() {
                info[i * 4..i * 4 + 4].copy_from_slice(&u32::to_le_bytes(v));
            }
        }
        1 => {
            // OBJECT_NAME_INFORMATION: a UNICODE_STRING (all zeros: no name),
            // then its text.
            info.resize(16, 0u8);
            if let Some(name) = object.full_name() {
                let name: Vec<u8> = name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
                // Its lengths are 16 bits.
                let Ok(size) = u16::try_from(name.len()) else { return 0xC000_0106u32 as nt_abi::NtStatus }; // STATUS_NAME_TOO_LONG
                info[0..2].copy_from_slice(&(size - 2).to_le_bytes());
                info[2..4].copy_from_slice(&size.to_le_bytes());
                info[8..16].copy_from_slice(&(out.wrapping_add(16)).to_le_bytes());
                info.extend_from_slice(&name);
            }
        }
        2 => {
            // OBJECT_TYPE_INFORMATION: 104 bytes, of which the name is what's
            // known here, then its text.
            let name: Vec<u8> = object.type_name().encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            info.resize(104, 0u8);
            info[0..2].copy_from_slice(&(name.len() as u16 - 2).to_le_bytes());
            info[2..4].copy_from_slice(&(name.len() as u16).to_le_bytes());
            info[8..16].copy_from_slice(&out.wrapping_add(104).to_le_bytes());
            info.extend_from_slice(&name);
        }
        4 => info.extend_from_slice(&[inherit as u8, 0]), // Inherit, ProtectFromClose
        _ => {
            crate::serial_println!("[NT] NtQueryObject class {} isn't implemented yet", class);
            return status::INVALID_INFO_CLASS;
        }
    }
    if needed != 0 && !(user_ptr_writable(needed, 4) && usercopy::write(needed, &(info.len() as u32).to_le_bytes())) {
        return status::ACCESS_VIOLATION;
    }
    if length < info.len() {
        return status::INFO_LENGTH_MISMATCH;
    }
    if !user_ptr_writable(out, info.len()) || !usercopy::write(out, &info) {
        return status::ACCESS_VIOLATION;
    }
    status::SUCCESS
}
