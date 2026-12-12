// -----| native VEILOS apps |-----
//
// The subsystem a native app (NATIVE_ABI_DESIGN.md) runs with. The loader
// (exec/loader.rs) gives a PE whose subsystem is `veil_abi::SUBSYSTEM_VEIL`
// a `VeilSubsystem` holding what its `.veil` manifest declared; every system
// call the app makes through veil.dll arrives in `handle_syscall` below.
//
// The rules every call keeps:
// - A pointer the app passes is checked before the kernel touches it
//   (mm::memory::user_ptr_ok to read, user_ptr_writable to write); a bad one
//   is VEIL_BAD_POINTER, never a kernel fault.
// - An ability the manifest didn't declare is refused (VEIL_DENIED) and
//   logged (log.rs). The abilities are fixed when the app starts, for the
//   mode it started in (§9), and on top of them the user's own limits (their
//   role's capabilities, who owns a file) still apply.
// - A 32-bit argument is read from the low half of its register only: the
//   x64 calling convention leaves the upper half undefined.

pub mod log;
mod file;
mod process;

use alloc::string::String;
use alloc::sync::Arc;
use veil_abi::{call, status, Status};

use crate::nt::subsystem::{Subsystem, SubsystemType};
use crate::sched::process::Process;

/// What the loader read from the app's manifest, fixed for the life of the
/// process.
pub struct App {
    /// Reverse-domain id ("org.example.hello"): names it in the activity log.
    pub id: String,
    /// The name the user sees.
    pub name: String,
    pub version: String,
    /// The VFS folder its exe is in ("/tests"; "/" for the root): its own
    /// files, which it reaches by relative paths and whose use isn't logged.
    pub folder: String,
    /// The abilities in force (veil_abi::ability bits).
    pub abilities: u64,
    /// Started in Performance Mode (else Security Mode).
    pub performance: bool,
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

pub struct VeilSubsystem {
    app: App,
    files: spin::Mutex<file::Files>,
}

impl VeilSubsystem {
    pub fn new(app: App) -> Self {
        Self { app, files: spin::Mutex::new(file::Files::new()) }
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
    call::SYS_VERSION,
    call::SYS_HAS,
];

fn ret(r: Result<Status, Status>) -> u64 {
    match r {
        Ok(s) | Err(s) => s as u64,
    }
}

/// Write `value` to the app's memory at `ptr`, checked.
fn put<T: Copy>(ptr: u64, value: T) -> Result<(), Status> {
    if !crate::mm::memory::user_ptr_writable(ptr, core::mem::size_of::<T>()) {
        return Err(status::BAD_POINTER);
    }
    unsafe { core::ptr::write_unaligned(ptr as *mut T, value) };
    Ok(())
}

impl Subsystem for VeilSubsystem {
    fn get_type(&self) -> SubsystemType {
        SubsystemType::VeilosNative
    }

    fn handle_syscall(&self, id: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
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
            call::MEM_ALLOC => process::mem_alloc(proc, &self.app, a0, a1 as u32, a2),
            call::MEM_FREE => process::mem_free(proc, a0),
            call::MEM_PROTECT => process::mem_protect(proc, &self.app, a0, a1, a2 as u32),
            call::FILE_OPEN => file::open(self, proc, a0, a1, a2 as u32, a3),
            call::FILE_READ | call::FILE_WRITE => match a4 {
                Some(done) => file::io(self, a0, a1, a2, a3, done, id == call::FILE_WRITE),
                None => Err(status::BAD_POINTER),
            },
            call::FILE_CLOSE => file::close(self, a0),
            call::FILE_STAT => file::stat(self, proc, a0, a1, a2),
            call::CONSOLE_WRITE => file::console_write(proc, a0, a1),
            call::SYS_VERSION => put(a0, veil_abi::ABI_VERSION).map(|()| status::OK),
            call::SYS_HAS => Ok(IMPLEMENTED.contains(&a0) as Status),
            _ => Err(status::UNKNOWN_CALL),
        })
    }

    fn on_exit(&self, proc: &Process) {
        // Its files close (and are written back once nothing else has them open).
        self.files.lock().close_all();
        log::ended(proc, &self.app);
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
