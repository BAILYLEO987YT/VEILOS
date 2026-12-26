// -----| native calls: mesh kernels |-----
//
// NATIVE_ABI_DESIGN.md §5. Two sides:
//
// - An app with the `mesh` ability sends a piece of work, a kernel of its
//   own exe, to a paired node (veil_mesh_submit), waits for it
//   (veil_mesh_wait), and takes its output (veil_mesh_read) or runs it here
//   when the node failed. The jobs and their connections are
//   net/mesh_kernel.rs's; here are the calls' checks and the handles.
// - On the node, the kernel runs in a process of its own started for it
//   (net/mesh_kernel.rs's server, through the loader with a KernelLaunch):
//   no abilities at all, so no files, network or windows; a memory budget
//   (`KernelRun`); its input in pages of its own; and veil_mesh_output, the
//   one call only such a process has, for its output.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;
use veil_abi::{ability, mesh, mesh_state, status, Handle, MeshJob, MeshResult, Status};

use super::{deadline, get, log, put, Object, VeilSubsystem};
use crate::arch::usercopy;
use crate::net::mesh_kernel::{self, Ended, Job};
use crate::sched::process::Process;

/// The memory a process with a limit may use (a mesh kernel run, a cell):
/// its image, its stacks and what it allocated, charged as they're made.
pub struct Budget {
    used: AtomicU64,
    max: u64,
}

impl Budget {
    pub fn new(max: u64) -> Arc<Self> {
        Arc::new(Self { used: AtomicU64::new(0), max })
    }

    /// Charge `bytes`; false, charging nothing, if they don't fit.
    pub fn charge(&self, bytes: u64) -> bool {
        let max = self.max;
        self.used.fetch_update(Ordering::AcqRel, Ordering::Acquire, |m| m.checked_add(bytes).filter(|&t| t <= max)).is_ok()
    }

    pub fn release(&self, bytes: u64) {
        let _ = self.used.fetch_update(Ordering::AcqRel, Ordering::Acquire, |m| Some(m.saturating_sub(bytes)));
    }

    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Acquire)
    }

    pub fn max(&self) -> u64 {
        self.max
    }
}

/// A mesh kernel's process on the node that runs it: what it may use and
/// what it gave back.
pub struct KernelRun {
    output: Mutex<Vec<u8>>,
    /// It tried to give more than veil_abi::mesh::OUTPUT_MAX.
    pub too_big: AtomicBool,
    /// Its memory (veil_abi::mesh::MEMORY_MAX).
    pub budget: Arc<Budget>,
}

impl KernelRun {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { output: Mutex::new(Vec::new()), too_big: AtomicBool::new(false), budget: Budget::new(mesh::MEMORY_MAX) })
    }

    pub fn take_output(&self) -> Vec<u8> {
        core::mem::take(&mut *self.output.lock())
    }
}

/// How the loader starts a mesh kernel run (loader::LaunchOptions::kernel).
pub struct KernelLaunch {
    /// The kernel: an export of the module.
    pub export: String,
    pub input: Vec<u8>,
    pub run: Arc<KernelRun>,
    /// Who sent it, for the activity log ("veilos-node (1a2b-...)").
    pub from: String,
}

/// The byte range `ptr .. ptr + len` of the app's memory, copied.
fn read_bytes(ptr: u64, len: u64, max: usize) -> Result<Vec<u8>, Status> {
    if len > max as u64 {
        return Err(status::INVALID_ARGUMENT);
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    if !crate::mm::memory::user_ptr_ok(ptr, len as usize) {
        return Err(status::BAD_POINTER);
    }
    let mut v = Vec::new();
    v.try_reserve_exact(len as usize).map_err(|_| status::NO_MEMORY)?;
    v.resize(len as usize, 0);
    if !usercopy::read(ptr, &mut v) {
        return Err(status::BAD_POINTER);
    }
    Ok(v)
}

fn job_of(sub: &VeilSubsystem, handle: Handle) -> Result<Arc<Job>, Status> {
    match sub.handles.lock().get(handle) {
        Some(Object::MeshJob(j)) => Ok(j.clone()),
        _ => Err(status::BAD_HANDLE),
    }
}

/// veil_mesh_submit(job, out).
pub fn submit(sub: &VeilSubsystem, proc: &Process, spec: u64, out: u64) -> Result<Status, Status> {
    let size: u32 = get(spec)?;
    // `here_ns` and `pieces` came later: an app built before them hasn't
    // got them, and they stay 0.
    if (size as usize) < core::mem::offset_of!(MeshJob, here_ns) {
        return Err(status::TOO_SMALL);
    }
    let len = (size as usize).min(core::mem::size_of::<MeshJob>()) & !7;
    let bytes = read_bytes(spec, len as u64, len)?;
    let mut job = MeshJob::default();
    // MeshJob is plain integers, and `bytes` is its first `len` bytes.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), &mut job as *mut MeshJob as *mut u8, len) };
    let spec = job;
    if spec.flags != 0 || spec.export_len == 0 || spec.timeout_ms > mesh::TIMEOUT_MAX {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_writable(out, 8) {
        return Err(status::BAD_POINTER);
    }
    let export = String::from_utf8(read_bytes(spec.export, spec.export_len, mesh::EXPORT_MAX)?).map_err(|_| status::INVALID_ARGUMENT)?;
    if export.chars().any(|c| c.is_control()) {
        return Err(status::INVALID_ARGUMENT);
    }
    sub.need(proc, ability::MESH, "sending work to paired nodes")?;
    // A Windows program's pieces run here (NATIVE_ABI_DESIGN.md §8): a node
    // runs a kernel in a native process with no abilities, and a Windows exe
    // can't be one (it needs the whole Win32 layer, whose calls abilities
    // don't limit), so its exe isn't sent anywhere.
    if sub.windows {
        return Err(status::RUN_LOCALLY);
    }
    let input = read_bytes(spec.input, spec.input_len, mesh::INPUT_MAX)?;
    let module = sub.module().map_err(|e| {
        crate::serial_println!("[NATIVE] pid {} ({}): its exe can't be sent: {}", proc.pid, sub.app.id, e);
        status::RUN_LOCALLY
    })?;
    let timeout = if spec.timeout_ms == 0 { mesh::TIMEOUT_DEFAULT } else { spec.timeout_ms };
    let (job, node) = mesh_kernel::submit(&sub.app.id, sub.app.name_or_id(), module, export, input, timeout, (spec.here_ns, spec.pieces), || {
        // Its id is its developer's: the package's key is pinned to it.
        crate::native::package::is_entry_of(&sub.app.id, &sub.app.exe)
    }).ok_or(status::RUN_LOCALLY)?;
    log::allowed(proc, &sub.app, ability::MESH, &alloc::format!("to {}", node));
    let handle = match sub.handles.lock().insert(Object::MeshJob(job.clone())) {
        Some(h) => h,
        None => {
            job.cancel();
            return Err(status::NO_MEMORY);
        }
    };
    if let Err(e) = put(out, handle) {
        if let Some(Object::MeshJob(j)) = sub.handles.lock().remove(handle) {
            j.cancel();
        }
        return Err(e);
    }
    Ok(status::OK)
}

/// veil_mesh_wait(job, timeout_ms, result).
pub fn wait(sub: &VeilSubsystem, handle: Handle, timeout_ms: u64, result: u64) -> Result<Status, Status> {
    let size: u32 = get(result)?;
    if (size as usize) < core::mem::size_of::<MeshResult>() {
        return Err(status::TOO_SMALL);
    }
    if !crate::mm::memory::user_ptr_writable(result, core::mem::size_of::<MeshResult>()) {
        return Err(status::BAD_POINTER);
    }
    let job = job_of(sub, handle)?;
    if !job.wait_ended(deadline(timeout_ms)) {
        return Err(status::TIMEOUT);
    }
    let mut r = MeshResult { size: core::mem::size_of::<MeshResult>() as u32, node: job.node(), ..Default::default() };
    match job.summary() {
        Some(Ended::Done(len)) => {
            r.state = mesh_state::DONE;
            r.output_len = len;
        }
        Some(Ended::Failed { reason, code }) => {
            r.state = mesh_state::FAILED;
            r.reason = reason;
            r.code = code;
        }
        // Ended but read already (another thread): nothing more to say.
        None => return Err(status::BAD_HANDLE),
    }
    put(result, r)?;
    Ok(status::OK)
}

/// veil_mesh_read(job, buf, len).
pub fn read(sub: &VeilSubsystem, handle: Handle, buf: u64, len: u64) -> Result<Status, Status> {
    let job = job_of(sub, handle)?;
    let Some(Ended::Done(n)) = job.summary() else {
        return Err(status::INVALID_ARGUMENT);
    };
    if len < n {
        return Err(status::TOO_SMALL);
    }
    if n != 0 && !crate::mm::memory::user_ptr_writable(buf, n as usize) {
        return Err(status::BAD_POINTER);
    }
    let output = job.take_output().ok_or(status::BAD_HANDLE)?;
    if !usercopy::write(buf, &output) {
        job.put_back(output);
        return Err(status::BAD_POINTER);
    }
    sub.handles.lock().remove_if(handle, |o| matches!(o, Object::MeshJob(_)));
    Ok(status::OK)
}

/// veil_mesh_prepare(timeout_ms, ready).
pub fn prepare(sub: &VeilSubsystem, proc: &Process, timeout_ms: u64, ready: u64) -> Result<Status, Status> {
    if ready != 0 && !crate::mm::memory::user_ptr_writable(ready, 4) {
        return Err(status::BAD_POINTER);
    }
    sub.need(proc, ability::MESH, "waking paired nodes for work")?;
    // Its pieces run here (as in `submit`), so nothing is woken for them.
    if sub.windows {
        return Err(status::RUN_LOCALLY);
    }
    let module = sub.module().map_err(|_| status::RUN_LOCALLY)?;
    let (up, waking) = mesh_kernel::prepare(&sub.app.id, sub.app.name_or_id(), &module.hash, deadline(timeout_ms), || {
        crate::native::package::is_entry_of(&sub.app.id, &sub.app.exe)
    })
    .ok_or(status::RUN_LOCALLY)?;
    if ready != 0 {
        put(ready, up as u32)?;
    }
    if waking != 0 { Err(status::TIMEOUT) } else { Ok(status::OK) }
}

/// veil_mesh_close(job).
pub fn close(sub: &VeilSubsystem, handle: Handle) -> Result<Status, Status> {
    match sub.handles.lock().remove_if(handle, |o| matches!(o, Object::MeshJob(_))) {
        Some(Object::MeshJob(j)) => {
            j.cancel();
            Ok(status::OK)
        }
        _ => Err(status::BAD_HANDLE),
    }
}

/// veil_mesh_output(data, len): only a kernel run's process has an output.
pub fn output(sub: &VeilSubsystem, data: u64, len: u64) -> Result<Status, Status> {
    let Some(run) = sub.run.as_ref() else {
        return Err(status::INVALID_ARGUMENT);
    };
    let room = {
        let o = run.output.lock();
        mesh::OUTPUT_MAX - o.len()
    };
    if len > room as u64 {
        run.too_big.store(true, Ordering::Release);
        return Err(status::TOO_SMALL);
    }
    let bytes = read_bytes(data, len, mesh::OUTPUT_MAX)?;
    let mut o = run.output.lock();
    if o.len() + bytes.len() > mesh::OUTPUT_MAX {
        // Another of its threads wrote meanwhile.
        run.too_big.store(true, Ordering::Release);
        return Err(status::TOO_SMALL);
    }
    o.extend_from_slice(&bytes);
    Ok(status::OK)
}
