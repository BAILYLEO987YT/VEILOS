//! `veil_crew_for_each_mesh` (NATIVE_ABI_DESIGN.md §5): a crew job whose
//! pieces may also run on paired nodes.
//!
//! Every piece is claimed once, from the front, through `next`. The crew's
//! workers claim pieces and run the kernel here. The calling thread is the
//! feeder: it first sends pieces to the mesh (`veil_mesh_submit`) for as long
//! as the kernel takes them, then, between runs of pieces of its own, picks
//! up what came back and sends more. The kernel's broker decides how many a
//! node takes (`VEIL_RUN_LOCALLY` when none can take more now). A piece whose
//! node failed (dropped, timed out, refused, or the kernel failed there) runs
//! here, on the feeder, so every piece's result is the kernel's own.
//!
//! A piece is only claimed once its job exists: the feeder looks at `next`,
//! submits that piece, then moves `next` past it. If a worker claimed it in
//! between, the job is called off (`veil_mesh_close`) and the worker's run
//! stands.

use core::sync::atomic::{AtomicU64, Ordering};

use veil_abi::{mesh, mesh_state, status, Bytes, CrewGroup, MeshJob, MeshResult, MeshSink, Status};

use crate::{crew, sys};

/// `int32_t kernel(const uint8_t *input, uint64_t len, VeilMeshSink *sink)`.
pub type KernelFn = unsafe extern "C" fn(*const u8, u64, *mut MeshSink) -> i32;
/// `void done(void *ctx, uint64_t index, int32_t code, const uint8_t *output,
/// uint64_t len, uint32_t remote)`.
pub type DoneFn = unsafe extern "C" fn(*mut u8, u64, i32, *const u8, u64, u32);

/// Jobs the feeder keeps on the mesh at once (the broker limits each node
/// to what it says it can run).
const IN_FLIGHT_MAX: usize = 32;
/// How long the feeder sleeps on a job once there is nothing left to claim:
/// short, so the others' results are picked up too.
const POLL_MS: u64 = 50;

struct Run {
    export: u64,
    export_len: u64,
    kernel: KernelFn,
    pieces: *const Bytes,
    count: u64,
    done: DoneFn,
    ctx: u64,
    /// The first piece nobody has claimed.
    next: AtomicU64,
}

impl Run {
    fn piece(&self, i: u64) -> Bytes {
        unsafe { *self.pieces.add(i as usize) }
    }

    fn claim(&self) -> Option<u64> {
        let i = self.next.fetch_add(1, Ordering::AcqRel);
        (i < self.count).then_some(i)
    }
}

// -----| running a piece here |-----

/// The output of a kernel run here: pages from the kernel, doubled as needed.
struct Buffer {
    ptr: u64,
    len: u64,
    cap: u64,
    /// Why the output is incomplete (VEIL_TOO_SMALL: over
    /// VEIL_MESH_OUTPUT_MAX; VEIL_NO_MEMORY), or 0.
    short: Status,
}

unsafe extern "C" fn buffer_write(ctx: *mut u8, data: *const u8, len: u64) -> Status {
    let b = unsafe { &mut *(ctx as *mut Buffer) };
    if len == 0 {
        return status::OK;
    }
    let need = b.len.saturating_add(len);
    if need > mesh::OUTPUT_MAX as u64 {
        // Bigger than a node could return: the same limit here, so a piece
        // gives the same result wherever it runs.
        b.short = status::TOO_SMALL;
        return status::TOO_SMALL;
    }
    if need > b.cap {
        let cap = need.next_power_of_two().max(4096);
        let Some(p) = sys::alloc(cap as usize) else {
            b.short = status::NO_MEMORY;
            return status::NO_MEMORY;
        };
        if b.len != 0 {
            unsafe { core::ptr::copy_nonoverlapping(b.ptr as *const u8, p as *mut u8, b.len as usize) };
        }
        sys::free(b.ptr);
        b.ptr = p;
        b.cap = cap;
    }
    unsafe { core::ptr::copy_nonoverlapping(data, (b.ptr + b.len) as *mut u8, len as usize) };
    b.len = need;
    status::OK
}

/// Run piece `i` here and report it.
fn run_here(r: &Run, i: u64) {
    let input = r.piece(i);
    let mut buf = Buffer { ptr: 0, len: 0, cap: 0, short: 0 };
    let mut sink = MeshSink { write: buffer_write as *const () as u64, ctx: &mut buf as *mut Buffer as u64 };
    let mut code = unsafe { (r.kernel)(input.data as *const u8, input.len, &mut sink) };
    if code == 0 && buf.short != 0 {
        // Its output didn't fit: on a node that's a failure too.
        code = buf.short as i32;
    }
    unsafe { (r.done)(r.ctx as *mut u8, i, code, buf.ptr as *const u8, buf.len, 0) };
    sys::free(buf.ptr);
}

/// A worker's share: pieces until none are left.
unsafe extern "C" fn worker_task(ctx: *mut u8) {
    let r = unsafe { &*(ctx as *const Run) };
    while let Some(i) = r.claim() {
        run_here(r, i);
    }
}

// -----| the feeder |-----

struct Feeder {
    jobs: [(u64, u64); IN_FLIGHT_MAX],
    n: usize,
    /// The mesh may be tried (cleared for this run on any answer but
    /// VEIL_RUN_LOCALLY: no ability, an older kernel).
    on: bool,
    /// The mesh said "run it here": don't ask again until something changed
    /// (a piece done here or a job back).
    full: bool,
}

impl Feeder {
    /// Send pieces from `next` while the mesh takes them.
    fn fill(&mut self, r: &Run) {
        while self.on && !self.full && self.n < IN_FLIGHT_MAX {
            let i = r.next.load(Ordering::Acquire);
            if i >= r.count {
                return;
            }
            let input = r.piece(i);
            if input.len > mesh::INPUT_MAX as u64 {
                // Too big to send: it runs here, like any other.
                return;
            }
            let job = MeshJob {
                size: core::mem::size_of::<MeshJob>() as u32,
                flags: 0,
                export: r.export,
                export_len: r.export_len,
                input: input.data,
                input_len: input.len,
                timeout_ms: 0,
            };
            let mut handle = 0u64;
            let s = sys::mesh_submit(&job, &mut handle);
            if s == status::RUN_LOCALLY {
                self.full = true;
                return;
            }
            if s < 0 {
                self.on = false;
                return;
            }
            if r.next.compare_exchange(i, i + 1, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                self.jobs[self.n] = (i, handle);
                self.n += 1;
            } else {
                // A worker took it meanwhile: its run stands.
                sys::mesh_close(handle);
            }
        }
    }

    /// Look at job `k` (waiting up to `timeout_ms`); true if it's over
    /// (reported, or run here instead) and gone from the list.
    fn settle(&mut self, r: &Run, k: usize, timeout_ms: u64) -> bool {
        let (i, handle) = self.jobs[k];
        let mut res = MeshResult { size: core::mem::size_of::<MeshResult>() as u32, ..Default::default() };
        let s = sys::mesh_wait(handle, timeout_ms, &mut res);
        if s == status::TIMEOUT {
            return false;
        }
        self.n -= 1;
        self.jobs[k] = self.jobs[self.n];
        self.full = false;
        if s >= 0 && res.state == mesh_state::DONE {
            let len = res.output_len;
            let buf = if len == 0 { Some(0) } else { sys::alloc(len as usize) };
            if let Some(buf) = buf {
                if sys::mesh_read(handle, buf, len) >= 0 {
                    unsafe { (r.done)(r.ctx as *mut u8, i, 0, buf as *const u8, len, 1) };
                    sys::free(buf);
                    return true;
                }
                sys::free(buf);
            }
        }
        // It failed there (or its output couldn't be taken): run it here.
        sys::mesh_close(handle);
        run_here(r, i);
        true
    }

    /// Everything that has come back, without waiting.
    fn reap(&mut self, r: &Run) {
        let mut k = 0;
        while k < self.n {
            if !self.settle(r, k, 0) {
                k += 1;
            }
        }
    }
}

pub fn for_each_mesh(export: *const u8, export_len: u64, kernel: Option<KernelFn>, pieces: *const Bytes, count: u64, done: Option<DoneFn>, ctx: *mut u8) -> Status {
    let (Some(kernel), Some(done)) = (kernel, done) else {
        return status::INVALID_ARGUMENT;
    };
    if export.is_null() || export_len == 0 || export_len > mesh::EXPORT_MAX as u64 || (count != 0 && pieces.is_null()) {
        return status::INVALID_ARGUMENT;
    }
    if count == 0 {
        return status::OK;
    }
    let r = Run {
        export: export as u64,
        export_len,
        kernel,
        pieces,
        count,
        done,
        ctx: ctx as u64,
        next: AtomicU64::new(0),
    };
    let mut f = Feeder { jobs: [(0, 0); IN_FLIGHT_MAX], n: 0, on: true, full: false };
    // The mesh first, so with no workers (everything else on this thread)
    // the nodes still get their share before the rest runs here.
    f.fill(&r);
    let group = CrewGroup::default();
    let rp = &r as *const Run as *mut u8;
    for _ in 0..crew::workers() {
        crew::spawn(&group, worker_task, rp);
    }
    loop {
        f.reap(&r);
        f.fill(&r);
        if let Some(i) = r.claim() {
            run_here(&r, i);
            f.full = false;
            continue;
        }
        if f.n == 0 {
            break;
        }
        // Nothing left to claim: wait for the mesh's pieces.
        f.settle(&r, 0, POLL_MS);
    }
    crew::wait(&group);
    status::OK
}
