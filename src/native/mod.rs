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
// and its mesh pieces run on this machine (mesh.rs).

pub mod log;
mod file;
pub mod hw;
pub mod mesh;
mod process;
mod thread;
pub mod ui;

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
    /// The abilities in force (veil_abi::ability bits).
    pub abilities: u64,
    /// Started in Performance Mode (else Security Mode).
    pub performance: bool,
    /// It has a console (a terminal window, or its parent's): the manifest
    /// didn't say `console = false`.
    pub console: bool,
    /// The manifest's UI scripts, paths inside its folder, in load order.
    pub ui_scripts: Vec<String>,
    /// The manifest's `placement` (veil_abi::placement): where it asks to
    /// run before any of its code does (hw.rs).
    pub placement: u32,
}

impl App {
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
    /// memory budget and its output.
    run: Option<Arc<mesh::KernelRun>>,
    /// Its exe as sent to other nodes, read on its first mesh submission.
    module: spin::Mutex<Option<Arc<crate::net::mesh_kernel::Module>>>,
    /// A Windows program using the bridge (§8): its threads start through
    /// ntdll, and the calls in `BRIDGE_LEAVES` aren't its.
    windows: bool,
    /// Where it runs (hw.rs); the process's `placed_cpus` holds the same set.
    placement: spin::Mutex<hw::Placed>,
}

impl VeilSubsystem {
    /// `placed`: where it starts (hw::initial), which the loader also puts
    /// in the process's `placed_cpus`.
    pub fn new(app: App, placed: Option<hw::Placed>) -> Self {
        Self {
            app,
            handles: spin::Mutex::new(Handles::new()),
            run: None,
            module: spin::Mutex::new(None),
            windows: false,
            placement: spin::Mutex::new(placed.unwrap_or_default()),
        }
    }

    /// A Windows program's native calls (its WindowsSubsystem holds this).
    pub fn new_bridge(app: App, placed: Option<hw::Placed>) -> Self {
        Self { windows: true, ..Self::new(app, placed) }
    }

    /// The call is one this kernel does for this process (veil_sys_has).
    fn has(&self, id: u64) -> bool {
        IMPLEMENTED.contains(&id) && !(self.windows && BRIDGE_LEAVES.contains(&id))
    }

    /// A mesh kernel run's process (its abilities already taken away).
    pub fn new_kernel(app: App, run: Arc<mesh::KernelRun>) -> Self {
        Self { run: Some(run), ..Self::new(app, None) }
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

    /// Ok if the app declared `bit`; else the refusal is logged and the
    /// call gets VEIL_DENIED.
    fn need(&self, proc: &Process, bit: u64, target: &str) -> Result<(), Status> {
        if self.app.abilities & bit != 0 {
            return Ok(());
        }
        log::refused(proc, &self.app, bit, target, "not declared in its manifest", true);
        Err(status::DENIED)
    }
}

/// Every call this kernel does (veil_sys_has).
const IMPLEMENTED: &[u64] = &[
    call::EXIT,
    call::MEM_ALLOC,
    call::MEM_FREE,
    call::MEM_PROTECT,
    call::FILE_OPEN,
    call::FILE_READ,
    call::FILE_WRITE,
    call::FILE_CLOSE,
    call::FILE_STAT,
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
    call::MESH_SUBMIT,
    call::MESH_WAIT,
    call::MESH_READ,
    call::MESH_CLOSE,
    call::MESH_OUTPUT,
    call::HW_LIST,
    call::HW_PLACE,
    call::HW_PLACEMENT,
];

/// What a Windows program does through Win32 instead (§8): its files and its
/// console (opened, read and written as a Windows program's are), and a
/// mesh kernel's output (a Windows program's pieces never run on a node).
/// It gets VEIL_NOT_IMPLEMENTED, and veil_sys_has says 0.
const BRIDGE_LEAVES: &[u64] = &[
    call::FILE_OPEN,
    call::FILE_READ,
    call::FILE_WRITE,
    call::FILE_CLOSE,
    call::FILE_STAT,
    call::CONSOLE_WRITE,
    call::MESH_OUTPUT,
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
            call::FILE_READ | call::FILE_WRITE => crate::arch::interrupts::syscall_stack_arg(4),
            _ => Some(0),
        };
        let Some(proc) = crate::sched::process::PROCESSOR.lock().get_active() else {
            return status::INVALID_ARGUMENT as u64;
        };
        let proc: &Arc<Process> = &proc;
        ret(match id {
            call::EXIT => process::exit(proc, &self.app, a0 as u32 as i32),
            call::MEM_ALLOC => process::mem_alloc(proc, &self.app, self.run.as_deref(), a0, a1 as u32, a2),
            call::MEM_FREE => process::mem_free(proc, self.run.as_deref(), a0),
            call::MEM_PROTECT => process::mem_protect(proc, &self.app, a0, a1, a2 as u32),
            call::FILE_OPEN => file::open(self, proc, a0, a1, a2 as u32, a3),
            call::FILE_READ | call::FILE_WRITE => match a4 {
                Some(done) => file::io(self, a0, a1, a2, a3, done, id == call::FILE_WRITE),
                None => Err(status::BAD_POINTER),
            },
            call::FILE_CLOSE => file::close(self, a0),
            call::FILE_STAT => file::stat(self, proc, a0, a1, a2),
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
            call::WAIT => thread::wait(proc, a0, a1 as u32, a2),
            call::WAKE => thread::wake(proc, a0, a1 as u32),
            call::SYS_VERSION => put(a0, veil_abi::ABI_VERSION).map(|()| status::OK),
            call::SYS_HAS => Ok(self.has(a0) as Status),
            call::SYS_TOPOLOGY => thread::topology(self, a0),
            call::SYS_CLOCK => put(a0, crate::arch::time::now_ns()).map(|()| status::OK),
            call::UI_OPEN => ui::open(self, proc, a0, a1),
            call::UI_CLOSE => ui::close(self, a0),
            call::UI_SET => ui::set(self, a0, a1, a2, a3),
            call::UI_NEXT_EVENT => ui::next_event(self, a0, a1, a2),
            call::UI_RELOAD => ui::reload(self, a0),
            call::UI_CANVAS_INFO => ui::canvas_info(self, a0, a1, a2, a3),
            call::UI_CANVAS_PRESENT => ui::canvas_present(self, a0, a1, a2, a3),
            call::MESH_SUBMIT => mesh::submit(self, proc, a0, a1),
            call::MESH_WAIT => mesh::wait(self, a0, a1, a2),
            call::MESH_READ => mesh::read(self, a0, a1, a2),
            call::MESH_CLOSE => mesh::close(self, a0),
            call::MESH_OUTPUT => mesh::output(self, a0, a1),
            call::HW_LIST => hw::list(self, proc, a0 as u32, a1, a2, a3),
            call::HW_PLACE => hw::place(self, proc, a0, a1),
            call::HW_PLACEMENT => hw::current(self, a0 as u32, a1),
            _ => Err(status::UNKNOWN_CALL),
        })
    }

    fn on_exit(&self, proc: &Process) {
        // Its files close (and are written back once nothing else has them
        // open); its threads have all stopped; its windows go.
        let handles = core::mem::take(&mut self.handles.lock().map);
        let mut windows = Vec::new();
        for (_, o) in handles {
            match o {
                Object::Window(w) => windows.push(w),
                // Its jobs on other nodes are called off.
                Object::MeshJob(j) => j.cancel(),
                _ => {}
            }
        }
        ui::app_ended(windows);
        // A kernel run's start was its one line (log::kernel_started).
        if self.run.is_none() {
            log::ended(proc, &self.app);
        }
    }

    fn is_background(&self) -> bool {
        self.run.is_some()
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
