// -----| native VEILOS apps |-----
//
// The subsystem a native app (NATIVE_ABI_DESIGN.md) runs with. The loader
// (exec/loader.rs) gives a PE whose subsystem is `veil_abi::SUBSYSTEM_VEIL`
// a `VeilSubsystem` holding what its `.veil` manifest declared; every system
// call the app makes through veil.dll arrives in `handle_syscall` below.
//
// The rules every call keeps:
// - A pointer the app passes is checked before the kernel touches it
//   (mm::memory::user_ptr_ok to read, user_ptr_writable to write), and then
//   copied with arch::usercopy, which turns a page another thread freed in
//   between into an error too: a bad pointer is VEIL_BAD_POINTER, never a
//   kernel fault.
// - An ability the manifest didn't declare is refused (VEIL_DENIED) and
//   logged (log.rs). The abilities are fixed when the app starts, for the
//   mode it started in (§9), and on top of them the user's own limits (their
//   role's capabilities, who owns a file) still apply.
// - A 32-bit argument is read from the low half of its register only: the
//   x64 calling convention leaves the upper half undefined.
//
// A Windows program with a manifest (veilpack pack --windows) reaches these
// calls too, through the bridge (NATIVE_ABI_DESIGN.md §8): its
// WindowsSubsystem holds a VeilSubsystem made with `new_bridge`, and passes it
// every call in the VEIL_BASE block. It gets crews, threads, wait/wake,
// memory, system information, app windows and the mesh calls, with the same
// ability checks and log; its files and console stay Win32's (`BRIDGE_LEAVES`),
// and its mesh pieces run on this machine (mesh.rs). Its own network goes
// through Winsock, checked by net.rs as a native app's sockets are; it may
// open native sockets too.

pub mod log;
pub mod cell;
mod clipboard;
mod file;
pub mod grants;
pub mod hw;
pub mod mesh;
pub mod mode;
pub mod net;
mod process;
mod ring;
mod selfcheck;
mod sound;
mod thread;
pub mod ui;
pub use ui::builtin;
pub mod package;
pub mod vault;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use veil_abi::{call, status, Handle, Status};

use crate::nt::subsystem::{Subsystem, SubsystemType};
use crate::sched::process::Process;

/// What the loader read from the app's manifest, fixed for the life of the
/// process.
#[derive(Clone)]
pub struct App {
    /// Reverse-domain id ("org.example.hello"): names it in the activity log.
    pub id: String,
    /// The name the user sees.
    pub name: String,
    pub version: String,
    /// Its exe's VFS path: the module its mesh kernels are sent as.
    pub exe: String,
    /// The VFS folder its exe is in ("/tests"; "/" for the root): its own
    /// files, which it reaches by relative paths and whose use isn't logged.
    pub folder: String,
    /// What the manifest declares (veil_abi::ability bits): `base` in both
    /// modes, and the extra grants of each (§10). Fixed for the life of the
    /// process; which of the two profiles is in force is `mode`.
    pub base: u64,
    pub security_grants: u64,
    pub performance_grants: u64,
    /// The mode it runs in now and the abilities that gives it (mode.rs
    /// changes both on a switch). Shared by every copy of the App (its
    /// windows hold one), so a switch reaches them all at once.
    pub mode: Arc<AppMode>,
    /// It has a console (a terminal window, or its parent's): the manifest
    /// didn't say `console = false`.
    pub console: bool,
    /// The manifest's UI scripts, paths inside its folder, in load order.
    pub ui_scripts: Vec<String>,
    /// The manifest's `placement` (veil_abi::placement): where it asks to
    /// run before any of its code does (hw.rs).
    pub placement: u32,
    /// A cell (cell.rs, sec.cells): what its app gave it, which is all it
    /// ever has. None for an app.
    pub cell: Option<CellLimit>,
    /// The network endpoints its manifest declares (net.rs: perf.flows and
    /// sec.endpoints). A cell has its app's.
    pub endpoints: Arc<net::Endpoints>,
}

/// A cell's abilities: it shares its app's `AppMode` (so a switch or a drop
/// by the app reaches it at once), less what the app didn't give it and
/// what it dropped itself.
#[derive(Clone)]
pub struct CellLimit {
    /// What the app gave it at the start.
    pub given: u64,
    /// What of that it hasn't dropped (its own sec.drop).
    left: Arc<core::sync::atomic::AtomicU64>,
}

impl CellLimit {
    pub fn new(given: u64) -> Self {
        Self { given, left: Arc::new(core::sync::atomic::AtomicU64::new(given)) }
    }
}

/// An app's mode and the abilities in force (`App::mode`).
pub struct AppMode {
    performance: core::sync::atomic::AtomicBool,
    abilities: core::sync::atomic::AtomicU64,
    /// What it gave up for good (veil_ability_drop, sec.drop): never in
    /// force again, in either mode.
    dropped: core::sync::atomic::AtomicU64,
}

impl App {
    /// The abilities in force now: `base` and the grants of its mode, less
    /// what it dropped.
    pub fn abilities(&self) -> u64 {
        use core::sync::atomic::Ordering;
        let ab = self.mode.abilities.load(Ordering::Acquire) & !self.mode.dropped.load(Ordering::Acquire);
        match &self.cell {
            Some(c) => ab & c.left.load(Ordering::Acquire),
            None => ab,
        }
    }

    /// What it dropped for good (a cell: what it dropped, and what its app
    /// did).
    pub fn dropped(&self) -> u64 {
        use core::sync::atomic::Ordering;
        let app = self.mode.dropped.load(Ordering::Acquire);
        match &self.cell {
            Some(c) => app | (c.given & !c.left.load(Ordering::Acquire)),
            None => app,
        }
    }

    /// Give up `bits` for good (grants.rs): gone from every profile at once.
    /// A cell gives them up for itself, never for its app.
    pub fn drop_abilities(&self, bits: u64) {
        use core::sync::atomic::Ordering;
        match &self.cell {
            Some(c) => {
                c.left.fetch_and(!bits, Ordering::AcqRel);
            }
            None => {
                self.mode.dropped.fetch_or(bits, Ordering::AcqRel);
            }
        }
    }

    /// Does it run in Performance Mode now (its profile's mode)?
    pub fn performance(&self) -> bool {
        self.mode.performance.load(core::sync::atomic::Ordering::Acquire)
    }

    /// The abilities its manifest gives it in Performance Mode (`true`) or
    /// Security Mode.
    pub fn profile(&self, performance: bool) -> u64 {
        self.base | if performance { self.performance_grants } else { self.security_grants }
    }

    /// The abilities and mode state for starting in `performance`.
    pub fn mode_for(base: u64, security_grants: u64, performance_grants: u64, performance: bool) -> Arc<AppMode> {
        Arc::new(AppMode {
            performance: core::sync::atomic::AtomicBool::new(performance),
            abilities: core::sync::atomic::AtomicU64::new(base | if performance { performance_grants } else { security_grants }),
            dropped: core::sync::atomic::AtomicU64::new(0),
        })
    }

    /// Put its other profile in force (mode.rs, at the end of a switch):
    /// the grants of the mode it leaves are gone at once, whether or not it
    /// answered the switch. Abilities it dropped for good stay dropped
    /// (`abilities` masks them).
    pub fn set_profile(&self, performance: bool) {
        use core::sync::atomic::Ordering;
        self.mode.abilities.store(self.profile(performance), Ordering::Release);
        self.mode.performance.store(performance, Ordering::Release);
    }

    /// No abilities at all, in either mode (a mesh kernel run, §5).
    pub fn strip(&mut self) {
        self.base = 0;
        self.security_grants = 0;
        self.performance_grants = 0;
        self.mode = Self::mode_for(0, 0, 0, self.performance());
        self.endpoints = Arc::new(net::Endpoints::default());
    }

    /// What to call it in a message: its name, else its id.
    fn name_or_id(&self) -> &str {
        if self.name.is_empty() { &self.id } else { &self.name }
    }

    /// `path` (a normalised VFS path) is the app's folder or inside it. An
    /// app in the root folder has no folder of its own: everything it
    /// touches is logged.
    fn owns(&self, path: &str) -> bool {
        if self.folder == "/" {
            return false;
        }
        let (p, f) = (path.to_ascii_lowercase(), self.folder.to_ascii_lowercase());
        p == f || (p.len() > f.len() && p.starts_with(&f) && p.as_bytes()[f.len()] == b'/')
    }
}

/// What a handle stands for.
pub enum Object {
    File(file::OpenFile),
    Thread(Arc<crate::nt::process::ThreadObj>),
    Crew(Arc<thread::Crew>),
    Window(Arc<ui::AppWindow>),
    MeshJob(Arc<crate::net::mesh_kernel::Job>),
    Ring(Arc<ring::Ring>),
    Cell(Arc<cell::Cell>),
    Socket(Arc<crate::nt::socket::SocketObj>),
    Sound(Arc<crate::nt::sound::SoundHandle>),
}

/// The most handles an app has at once.
const HANDLES_MAX: usize = 4096;

/// The app's handles: files, threads, crews, windows.
pub struct Handles {
    next: Handle,
    map: BTreeMap<Handle, Object>,
}

impl Handles {
    fn new() -> Self {
        Self { next: 4, map: BTreeMap::new() }
    }

    fn insert(&mut self, o: Object) -> Option<Handle> {
        if self.map.len() >= HANDLES_MAX {
            return None;
        }
        // Multiples of 4, never 0, not reused until the counter wraps
        // (which 2^62 handles never reach).
        let h = self.next;
        self.next += 4;
        self.map.insert(h, o);
        Some(h)
    }

    fn get(&self, h: Handle) -> Option<&Object> {
        self.map.get(&h)
    }

    fn remove(&mut self, h: Handle) -> Option<Object> {
        self.map.remove(&h)
    }

    /// Remove `h` if it is the kind `is` accepts.
    fn remove_if(&mut self, h: Handle, is: impl Fn(&Object) -> bool) -> Option<Object> {
        if self.map.get(&h).is_some_and(is) { self.map.remove(&h) } else { None }
    }
}

pub struct VeilSubsystem {
    app: App,
    handles: spin::Mutex<Handles>,
    /// It runs a mesh kernel for another node (net/mesh_kernel.rs): its
    /// output.
    run: Option<Arc<mesh::KernelRun>>,
    /// Its memory limit (a mesh kernel run, a cell): what it allocates and
    /// the threads it starts are charged to it.
    budget: Option<Arc<mesh::Budget>>,
    /// The file it was loaded from (a native app's own), which its cells
    /// run.
    exe: Option<Arc<crate::nt::file::SharedFile>>,
    /// Its cells (cell.rs, sec.cells), until each is closed.
    cells: spin::Mutex<Vec<Arc<cell::Cell>>>,
    /// It is a cell: the one it is.
    cell: Option<Arc<cell::Cell>>,
    /// Its exe as sent to other nodes, read on its first mesh submission.
    module: spin::Mutex<Option<Arc<crate::net::mesh_kernel::Module>>>,
    /// A Windows program using the bridge (§8): its threads start through
    /// ntdll, and the calls in `BRIDGE_LEAVES` aren't its.
    windows: bool,
    /// Where it runs (hw.rs); the process's `placed_cpus` holds the same set.
    placement: spin::Mutex<hw::Placed>,
    /// Its mode events and the switch it is in (mode.rs).
    modes: mode::ModeQueue,
    /// Folders inside its own whose files are written back
    /// (veil_file_scratch), as VFS paths.
    scratch: spin::Mutex<Vec<String>>,
    /// Its rings (ring.rs, perf.rings), until each has stopped and its
    /// poller has left: whether or not a handle still names it.
    rings: spin::Mutex<Vec<Arc<ring::Ring>>>,
    /// What its lookups of declared names found, and what its network rules
    /// did (net.rs).
    flows: net::FlowState,
    /// Its vault, once opened (vault.rs, sec.vault): opened again when the
    /// signed-in user changes or the vault was bound elsewhere or deleted.
    vault: spin::Mutex<Option<Arc<vault::Vault>>>,
}

impl VeilSubsystem {
    /// `placed`: where it starts (hw::initial), which the loader also puts
    /// in the process's `placed_cpus`.
    pub fn new(app: App, placed: Option<hw::Placed>) -> Self {
        Self {
            app,
            handles: spin::Mutex::new(Handles::new()),
            run: None,
            budget: None,
            exe: None,
            cells: spin::Mutex::new(Vec::new()),
            cell: None,
            module: spin::Mutex::new(None),
            windows: false,
            placement: spin::Mutex::new(placed.unwrap_or_default()),
            modes: mode::ModeQueue::new(),
            scratch: spin::Mutex::new(Vec::new()),
            rings: spin::Mutex::new(Vec::new()),
            flows: net::FlowState::default(),
            vault: spin::Mutex::new(None),
        }
    }

    /// A Windows program's native calls (its WindowsSubsystem holds this).
    pub fn new_bridge(app: App, placed: Option<hw::Placed>) -> Self {
        Self { windows: true, ..Self::new(app, placed) }
    }

    /// A Windows program's bridge (§8), not a native app's own subsystem.
    pub fn is_bridge(&self) -> bool {
        self.windows
    }

    /// The call is one this kernel does for this process (veil_sys_has).
    fn has(&self, id: u64) -> bool {
        IMPLEMENTED.contains(&id) && !(self.windows && BRIDGE_LEAVES.contains(&id))
    }

    /// A mesh kernel run's process (its abilities already taken away).
    pub fn new_kernel(app: App, run: Arc<mesh::KernelRun>) -> Self {
        Self { budget: Some(run.budget.clone()), run: Some(run), ..Self::new(app, None) }
    }

    /// A cell's process (its App already limited, cell.rs).
    pub fn new_cell(app: App, c: Arc<cell::Cell>, budget: Arc<mesh::Budget>) -> Self {
        Self { budget: Some(budget), cell: Some(c), ..Self::new(app, None) }
    }

    /// The file it was loaded from (the loader, for an app's own process).
    pub fn with_exe(self, exe: Arc<crate::nt::file::SharedFile>) -> Self {
        Self { exe: Some(exe), ..self }
    }

    /// It is a cell (sec.cells).
    pub fn is_cell(&self) -> bool {
        self.cell.is_some()
    }

    /// The app's exe as its mesh kernels are sent: read and hashed once.
    fn module(&self) -> Result<Arc<crate::net::mesh_kernel::Module>, &'static str> {
        if let Some(m) = self.module.lock().as_ref() {
            return Ok(m.clone());
        }
        // Read with no lock held (a file read); a second thread doing the
        // same meanwhile just reads it twice.
        let m = crate::net::mesh_kernel::Module::read(&self.app.exe)?;
        Ok(self.module.lock().get_or_insert(m).clone())
    }

    /// Ok if `bit` is in force; else the refusal is logged and the call
    /// gets VEIL_DENIED. The log says why: given up (sec.drop), only in the
    /// other mode's profile, or not declared at all.
    fn need(&self, proc: &Process, bit: u64, target: &str) -> Result<(), Status> {
        if self.app.abilities() & bit != 0 {
            return Ok(());
        }
        let why = if self.app.cell.as_ref().is_some_and(|c| c.given & bit == 0) {
            "not given to this cell by its app"
        } else if self.app.dropped() & bit != 0 {
            "given up for good with sec.drop"
        } else if self.app.profile(!self.app.performance()) & bit != 0 {
            if self.app.performance() { "only in its Security Mode profile" } else { "only in its Performance Mode profile" }
        } else {
            "not declared in its manifest"
        };
        log::refused(proc, &self.app, bit, target, why, true);
        Err(status::DENIED)
    }
}

/// Every call this kernel does (veil_sys_has).
const IMPLEMENTED: &[u64] = &[
    call::EXIT,
    call::MEM_ALLOC,
    call::MEM_FREE,
    call::MEM_PROTECT,
    call::MEM_SEAL,
    call::MEM_STATS,
    call::ABILITY_DROP,
    call::SELF_CHECK,
    call::FILE_OPEN,
    call::FILE_READ,
    call::FILE_WRITE,
    call::FILE_CLOSE,
    call::FILE_STAT,
    call::FILE_SYNC,
    call::FILE_SCRATCH,
    call::FILE_LIST,
    call::CONSOLE_WRITE,
    call::THREAD_START,
    call::THREAD_EXIT,
    call::THREAD_JOIN,
    call::THREAD_DETACH,
    call::THREAD_CPU,
    call::THREAD_YIELD,
    call::CREW_CREATE,
    call::CREW_DESTROY,
    call::WAIT,
    call::WAKE,
    call::SYS_VERSION,
    call::SYS_HAS,
    call::SYS_TOPOLOGY,
    call::SYS_CLOCK,
    call::UI_OPEN,
    call::UI_CLOSE,
    call::UI_SET,
    call::UI_NEXT_EVENT,
    call::UI_RELOAD,
    call::UI_CANVAS_INFO,
    call::UI_CANVAS_PRESENT,
    call::UI_FIELD_SET,
    call::CLIPBOARD_GET,
    call::CLIPBOARD_SET,
    call::MESH_SUBMIT,
    call::MESH_WAIT,
    call::MESH_READ,
    call::MESH_CLOSE,
    call::MESH_PREPARE,
    call::MESH_OUTPUT,
    call::HW_LIST,
    call::HW_PLACE,
    call::HW_PLACEMENT,
    call::MODE_GET,
    call::MODE_NEXT_EVENT,
    call::MODE_READY,
    call::RING_CREATE,
    call::RING_ENTER,
    call::RING_DESTROY,
    call::CELL_START,
    call::CELL_WAIT,
    call::CELL_CLOSE,
    call::NET_OPEN,
    call::NET_BIND,
    call::NET_CONNECT,
    call::NET_LISTEN,
    call::NET_ACCEPT,
    call::NET_SEND,
    call::NET_SEND_TO,
    call::NET_RECV,
    call::NET_SHUTDOWN,
    call::NET_CLOSE,
    call::NET_ADDRESS,
    call::NET_RESOLVE,
    call::NET_POLL,
    call::NET_INFO,
    call::SOUND_OPEN,
    call::SOUND_WRITE,
    call::SOUND_INFO,
    call::SOUND_CONTROL,
    call::SOUND_CLOSE,
];

/// What a Windows program does through Win32 instead (§8): its files and its
/// console (opened, read and written as a Windows program's are), a mesh
/// kernel's output (a Windows program's pieces never run on a node), and
/// cells (a cell runs an export of a native exe, which a Windows program
/// isn't).
/// It gets VEIL_NOT_IMPLEMENTED, and veil_sys_has says 0.
const BRIDGE_LEAVES: &[u64] = &[
    call::FILE_OPEN,
    call::FILE_READ,
    call::FILE_WRITE,
    call::FILE_CLOSE,
    call::FILE_STAT,
    call::FILE_SYNC,
    call::FILE_SCRATCH,
    call::FILE_LIST,
    call::CONSOLE_WRITE,
    call::MESH_OUTPUT,
    call::CELL_START,
    call::CELL_WAIT,
    call::CELL_CLOSE,
];

fn ret(r: Result<Status, Status>) -> u64 {
    match r {
        Ok(s) | Err(s) => s as u64,
    }
}

/// Write `value` to the app's memory at `ptr`, checked.
fn put<T: Copy>(ptr: u64, value: T) -> Result<(), Status> {
    if !crate::mm::memory::user_ptr_writable(ptr, core::mem::size_of::<T>()) || !crate::arch::usercopy::put(ptr, value) {
        return Err(status::BAD_POINTER);
    }
    Ok(())
}

/// Read a `T` from the app's memory at `ptr`, checked.
fn get<T: Copy + Default>(ptr: u64) -> Result<T, Status> {
    if !crate::mm::memory::user_ptr_ok(ptr, core::mem::size_of::<T>()) {
        return Err(status::BAD_POINTER);
    }
    crate::arch::usercopy::get(ptr).ok_or(status::BAD_POINTER)
}

/// A timeout in milliseconds as a TICKS deadline (None: no limit).
fn deadline(timeout_ms: u64) -> Option<u64> {
    if timeout_ms == veil_abi::WAIT_FOREVER {
        return None;
    }
    let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
    Some(now.saturating_add(timeout_ms))
}

impl Subsystem for VeilSubsystem {
    fn get_type(&self) -> SubsystemType {
        if self.windows { SubsystemType::WindowsNT } else { SubsystemType::VeilosNative }
    }

    fn handle_syscall(&self, id: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
        if self.windows && BRIDGE_LEAVES.contains(&id) {
            return status::NOT_IMPLEMENTED as u64;
        }
        // The fifth argument is on the app's stack: read it before anything
        // can wait (the CPU's saved user RSP is then another thread's).
        let a4 = match id {
            call::FILE_READ | call::FILE_WRITE | call::NET_RECV | call::UI_FIELD_SET | call::FILE_LIST | call::SOUND_WRITE => crate::arch::interrupts::syscall_stack_arg(4),
            _ => Some(0),
        };
        // Borrowed from the thread's record, where the dispatcher holds it
        // for the call: veil_exit and veil_thread_exit don't return, and a
        // reference of this frame's own would never be let go.
        let Some(proc) = crate::sched::process::syscall_process() else {
            return status::INVALID_ARGUMENT as u64;
        };
        ret(match id {
            call::EXIT => process::exit(proc, &self.app, a0 as u32 as i32),
            call::MEM_ALLOC => if a1 as u32 & veil_abi::prot::SECRET != 0 {
                self.need(proc, veil_abi::ability::SEC_SECRET, "secret memory")
            } else {
                Ok(())
            }
            .and_then(|_| process::mem_alloc(proc, &self.app, self.budget.as_deref(), a0, a1 as u32, a2)),
            call::MEM_SEAL => self
                .need(proc, veil_abi::ability::SEC_SEAL, "sealing memory")
                .and_then(|_| process::mem_seal(proc, &self.app, a0, a1)),
            call::MEM_STATS => process::mem_stats(proc, &self.app, a0),
            call::ABILITY_DROP => grants::drop_abilities(self, proc, a0),
            call::SELF_CHECK => selfcheck::call(self, proc, a0),
            call::MEM_FREE => process::mem_free(proc, self.budget.as_deref(), a0),
            call::MEM_PROTECT => process::mem_protect(proc, &self.app, a0, a1, a2 as u32),
            call::FILE_OPEN => file::open(self, proc, a0, a1, a2 as u32, a3),
            call::FILE_READ | call::FILE_WRITE => match a4 {
                Some(done) => file::io(self, proc, a0, a1, a2, a3, done, id == call::FILE_WRITE),
                None => Err(status::BAD_POINTER),
            },
            call::FILE_CLOSE => file::close(self, a0),
            call::FILE_STAT => file::stat(self, proc, a0, a1, a2),
            call::FILE_SYNC => file::sync(self, a0),
            call::FILE_SCRATCH => file::scratch(self, proc, a0, a1),
            call::FILE_LIST => match a4 {
                Some(max) => file::list(self, proc, a0, a1, a2, a3, max),
                None => Err(status::BAD_POINTER),
            },
            call::CONSOLE_WRITE => file::console_write(proc, a0, a1),
            call::THREAD_START => thread::start(self, proc, a0, a1, a2 as u32, a3),
            call::THREAD_EXIT => thread::exit(proc, a0 as u32),
            call::THREAD_JOIN => thread::join(self, proc, a0, a1, a2),
            call::THREAD_DETACH => thread::detach(self, a0),
            call::THREAD_CPU => Ok(crate::arch::smp::cpu_index() as Status),
            call::THREAD_YIELD => {
                crate::sched::kthread::yield_now();
                Ok(status::OK)
            }
            call::CREW_CREATE => thread::crew_create(self, proc, a0, a1),
            call::CREW_DESTROY => thread::crew_destroy(self, a0),
            call::WAIT => thread::wait(self, proc, a0, a1 as u32, a2),
            call::WAKE => thread::wake(self, proc, a0, a1 as u32),
            call::SYS_VERSION => put(a0, veil_abi::ABI_VERSION).map(|()| status::OK),
            call::SYS_HAS => Ok(self.has(a0) as Status),
            call::SYS_TOPOLOGY => thread::topology(self, proc.pid, a0),
            call::SYS_CLOCK => put(a0, crate::arch::time::now_ns()).map(|()| status::OK),
            call::UI_OPEN => ui::open(self, proc, a0, a1),
            call::UI_CLOSE => ui::close(self, a0),
            call::UI_SET => ui::set(self, a0, a1, a2, a3),
            call::UI_NEXT_EVENT => ui::next_event(self, a0, a1, a2),
            call::UI_RELOAD => ui::reload(self, a0),
            call::UI_CANVAS_INFO => ui::canvas_info(self, a0, a1, a2, a3),
            call::UI_CANVAS_PRESENT => ui::canvas_present(self, a0, a1, a2, a3),
            call::UI_FIELD_SET => match a4 {
                Some(text_len) => ui::field_set(self, a0, a1, a2, a3, text_len),
                None => Err(status::BAD_POINTER),
            },
            call::CLIPBOARD_GET => clipboard::get_text(self, proc, a0, a1, a2),
            call::CLIPBOARD_SET => clipboard::set_text(self, proc, a0, a1),
            call::MESH_SUBMIT => mesh::submit(self, proc, a0, a1),
            call::MESH_WAIT => mesh::wait(self, a0, a1, a2),
            call::MESH_READ => mesh::read(self, a0, a1, a2),
            call::MESH_CLOSE => mesh::close(self, a0),
            call::MESH_PREPARE => mesh::prepare(self, proc, a0, a1),
            call::MESH_OUTPUT => mesh::output(self, a0, a1),
            call::HW_LIST => hw::list(self, proc, a0 as u32, a1, a2, a3),
            call::HW_PLACE => hw::place(self, proc, a0, a1),
            call::HW_PLACEMENT => hw::current(self, proc.pid, a0 as u32, a1),
            call::MODE_GET => mode::get_info(self, proc, a0),
            call::MODE_NEXT_EVENT => mode::next_event(self, a0, a1),
            call::MODE_READY => mode::ready(self, proc),
            call::RING_CREATE => ring::create(self, proc, a0, a1),
            call::RING_ENTER => ring::enter(self, proc, a0, a1 as u32, a2),
            call::RING_DESTROY => ring::destroy(self, proc, a0),
            call::CELL_START => cell::start(self, proc, a0, a1),
            call::CELL_WAIT => cell::wait(self, a0, a1, a2),
            call::CELL_CLOSE => cell::close(self, proc, a0),
            call::NET_OPEN => net::open(self, proc, a0 as u32, a1),
            call::NET_BIND => net::bind(self, proc, a0, a1),
            call::NET_CONNECT => net::connect(self, proc, a0, a1, a2),
            call::NET_LISTEN => net::listen(self, proc, a0, a1 as u32),
            call::NET_ACCEPT => net::accept(self, a0, a1, a2, a3),
            call::NET_SEND => net::send(self, a0, a1, a2, a3),
            call::NET_SEND_TO => net::send_to(self, proc, a0, a1, a2, a3),
            call::NET_RECV => match a4 {
                Some(from) => net::recv(self, a0, a1, a2, a3, from),
                None => Err(status::BAD_POINTER),
            },
            call::NET_SHUTDOWN => net::shutdown(self, a0, a1 as u32),
            call::NET_CLOSE => net::close(self, a0),
            call::NET_ADDRESS => net::address(self, a0, a1 as u32, a2),
            call::NET_RESOLVE => net::resolve(self, proc, a0, a1, a2, a3 as u32),
            call::NET_POLL => net::poll(self, a0, a1 as u32, a2),
            call::NET_INFO => net::info(self, a0),
            call::SOUND_OPEN => sound::open(self, proc, a0, a1),
            call::SOUND_WRITE => match a4 {
                Some(done) => sound::write(self, a0, a1, a2, a3, done),
                None => Err(status::BAD_POINTER),
            },
            call::SOUND_INFO => sound::info(self, a0, a1),
            call::SOUND_CONTROL => sound::control(self, a0, a1 as u32, a2),
            call::SOUND_CLOSE => sound::close(self, a0),
            _ => Err(status::UNKNOWN_CALL),
        })
    }

    fn on_exit(&self, proc: &Process) {
        // Its rings first: their pollers leave its page tables before
        // anything of it goes. Its cells end with it.
        ring::process_ending(self);
        cell::process_ending(self);
        // Its files close (and are written back once nothing else has them
        // open); its threads have all stopped; its windows go.
        let handles = core::mem::take(&mut self.handles.lock().map);
        let mut windows = Vec::new();
        for (_, o) in handles {
            match o {
                Object::Window(w) => windows.push(w),
                // Its jobs on other nodes are called off.
                Object::MeshJob(j) => j.cancel(),
                // Written back or through as its writes were.
                Object::File(f) => file::release(self, f),
                _ => {}
            }
        }
        ui::app_ended(windows);
        // A kernel run's start was its one line (log::kernel_started).
        if self.run.is_none() {
            log::ended(proc, &self.app);
        }
        // A cell: its app learns it has ended.
        if let Some(c) = &self.cell {
            cell::cell_ended(c, proc);
        }
    }

    /// A mesh kernel run or a cell: nobody's window, not in the mode popup
    /// (a cell is in its app's mode).
    fn is_background(&self) -> bool {
        self.run.is_some() || self.cell.is_some()
    }

    fn veil(&self) -> Option<&VeilSubsystem> {
        Some(self)
    }
}

/// A native app or bridged Windows program was just built (the loader,
/// before its first thread runs): what follows its grants is set up.
pub fn grants_started(proc: &Process) {
    if let Some(v) = proc.subsystem.veil() {
        grants::refresh(proc, v, false);
    }
}

/// How the loader names a manifest's abilities ("files.read, ui.notify"),
/// or "none".
pub fn ability_names(bits: u64) -> String {
    let mut out = String::new();
    for (bit, name) in veil_abi::ability::NAMES {
        if bits & bit != 0 {
            if !out.is_empty() {
                out.push_str(", ");
            }
            out.push_str(name);
        }
    }
    if out.is_empty() {
        out.push_str("none");
    }
    out
}
