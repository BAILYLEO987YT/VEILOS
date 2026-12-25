// =============================================================================
// VEILOS: job objects (WIN32_DESIGN.md, processes)
// =============================================================================
//
// A job holds processes and what they start, so all of them can be limited,
// watched or ended together. A process in a job can be put in another only if
// that one is inside the first (Windows 8's nested jobs): `parent` leads
// outwards, and a process counts in every job on the way.
//
// Kept: how many processes there may be, how much memory each may commit,
// ending them all when the last handle closes, whether children may leave, what
// they may do on the screen, and the completion port's messages. Other limits
// (the whole job's memory, time, CPUs) are refused by name rather than accepted
// and not kept.
//
// Of what a job can keep off the screen, other programs' windows, the
// clipboard and desktops are checked at each call (`ui_allowed`). System
// settings, the display's, other programs' atoms and ending the session are
// out of every program's reach here.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use nt_abi::{job as abi, status, CompletionEntry, NtStatus};
use spin::Mutex;

use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::io::Port;
use crate::nt::objects::KernelObjectRef;
use crate::sched::process::Process;

#[derive(Default)]
struct State {
    parent: Option<Arc<Job>>,
    members: Vec<Weak<Process>>,
    /// Places kept for processes being started (`Place`).
    coming: u32,
    flags: u32,
    /// JOB_OBJECT_LIMIT_ACTIVE_PROCESS.
    most: u32,
    /// JOB_OBJECT_LIMIT_PROCESS_MEMORY, in bytes.
    memory: u64,
    /// JOB_OBJECT_UILIMIT_*.
    ui: u32,
    port: Option<(Arc<Port>, u64)>,
    /// Every process it ever had, and those ended for going over a limit.
    total: u32,
    refused: u32,
    /// CPU time of those that have gone (TSC cycles).
    cycles: u64,
}

#[derive(Default)]
pub struct Job {
    state: Mutex<State>,
}

/// What handles refer to: when the last one goes, so may the processes.
pub struct JobHandle(pub Arc<Job>);

impl Drop for JobHandle {
    fn drop(&mut self) {
        if self.0.state.lock().flags & abi::KILL_ON_JOB_CLOSE != 0 {
            self.0.end_all(0);
        }
    }
}

static NAMED: Mutex<BTreeMap<String, Weak<JobHandle>>> = Mutex::new(BTreeMap::new());

fn say(port: &Option<(Arc<Port>, u64)>, message: u32, pid: u32) {
    if let Some((p, key)) = port {
        p.post(CompletionEntry { key: *key, context: pid as u64, status: 0, information: message as u64 });
    }
}

/// `job` and the jobs it's in.
fn outwards(job: Option<Arc<Job>>) -> impl Iterator<Item = Arc<Job>> {
    core::iter::successors(job, |j| j.state.lock().parent.clone())
}

/// `job` is `outer`, or inside it.
fn within(job: Option<Arc<Job>>, outer: &Arc<Job>) -> bool {
    outwards(job).any(|j| Arc::ptr_eq(&j, outer))
}

impl Job {
    fn members(&self) -> Vec<Arc<Process>> {
        self.state.lock().members.iter().filter_map(Weak::upgrade).collect()
    }

    pub fn end_all(&self, code: i32) {
        for p in self.members() {
            crate::nt::process::kill_process(&p, code);
        }
    }

    /// Keep a place for a process. False: it's full, and its port is told.
    fn keep_place(&self) -> bool {
        let mut s = self.state.lock();
        if s.flags & abi::ACTIVE_PROCESS != 0 && s.members.len() as u32 + s.coming >= s.most {
            say(&s.port, abi::MSG_ACTIVE_PROCESS_LIMIT, 0);
            return false;
        }
        s.coming += 1;
        true
    }

    fn enter(&self, p: &Arc<Process>) {
        let mut s = self.state.lock();
        s.coming -= 1;
        s.total += 1;
        s.members.push(Arc::downgrade(p));
        say(&s.port, abi::MSG_NEW_PROCESS, p.pid);
    }
}

/// A process's place in the job it's to be started in, and in the jobs that
/// is in: kept from before it's made, so none goes over its limit.
#[derive(Default)]
pub struct Place {
    job: Option<Arc<Job>>,
    kept: Vec<Arc<Job>>,
}

impl Place {
    /// In `job`, whose outer jobs up to `have` (not included) the process
    /// isn't in yet.
    fn new(job: Option<Arc<Job>>, have: Option<&Arc<Job>>) -> Result<Self, NtStatus> {
        let mut place = Place { job: job.clone(), kept: Vec::new() };
        for j in outwards(job) {
            if have.is_some_and(|h| Arc::ptr_eq(h, &j)) {
                break;
            }
            if !j.keep_place() {
                return Err(status::QUOTA_EXCEEDED);
            }
            place.kept.push(j);
        }
        Ok(place)
    }

    pub fn take(mut self, p: &Arc<Process>) {
        for j in core::mem::take(&mut self.kept) {
            j.enter(p);
        }
        if let Some(j) = self.job.take() {
            *p.job.lock() = Some(j);
            hold_to(p);
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        for j in &self.kept {
            j.state.lock().coming -= 1;
        }
    }
}

/// `job` may hold a process that's in `now`: it's inside that one, or can be
/// put there, never having held any.
fn nest(job: &Arc<Job>, now: &Option<Arc<Job>>) -> bool {
    let Some(now) = now else { return true };
    if within(Some(job.clone()), now) {
        return true;
    }
    let around = within(Some(now.clone()), job);
    let mut s = job.state.lock();
    if around || s.parent.is_some() || s.total != 0 || s.coming != 0 {
        return false;
    }
    s.parent = Some(now.clone());
    true
}

/// Where a process `parent` starts goes: its parent's job, unless it may
/// leave that, then those `listed` (PROC_THREAD_ATTRIBUTE_JOB_LIST).
pub fn place_for_child(parent: &Process, breakaway: bool, listed: &[Arc<Job>]) -> Result<Place, NtStatus> {
    let mut job = parent.job.lock().clone();
    if let Some(j) = &job {
        if breakaway && j.state.lock().flags & (abi::BREAKAWAY_OK | abi::SILENT_BREAKAWAY_OK) == 0 {
            return Err(status::ACCESS_DENIED);
        }
    }
    while let Some(j) = job.clone() {
        let s = j.state.lock();
        let leaves = s.flags & abi::SILENT_BREAKAWAY_OK != 0 || breakaway && s.flags & abi::BREAKAWAY_OK != 0;
        if !leaves {
            break;
        }
        job = s.parent.clone();
    }
    for l in listed {
        if !nest(l, &job) {
            return Err(status::ACCESS_DENIED);
        }
        job = Some(l.clone());
    }
    Place::new(job, None)
}

/// Hold `p` to what its jobs say now: of each limit, the tightest.
fn hold_to(p: &Process) {
    let (mut memory, mut ui) = (0, 0);
    for j in outwards(p.job.lock().clone()) {
        let s = j.state.lock();
        if s.flags & abi::PROCESS_MEMORY != 0 {
            memory = if memory == 0 { s.memory } else { s.memory.min(memory) };
        }
        ui |= s.ui;
    }
    crate::nt::demand::set_most(p.cr3, memory);
    p.ui_limits.store(ui, Ordering::Release);
}

/// The running program asked for more memory than its job lets it have.
pub fn over_memory() {
    let Some(p) = crate::sched::process::syscall_process() else { return };
    crate::serial_println!("[JOB] pid {}: refused memory past its job's limit", p.pid);
    for j in outwards(p.job.lock().clone()) {
        let s = j.state.lock();
        if s.flags & abi::PROCESS_MEMORY != 0 {
            say(&s.port, abi::MSG_PROCESS_MEMORY_LIMIT, p.pid);
        }
    }
}

/// Whether `proc`'s jobs let it make this system call.
pub fn ui_allowed(proc: &Process, id: u32, a0: u64, a1: u64) -> bool {
    use nt_abi::{sent, sys, winsta};
    let limits = proc.ui_limits.load(Ordering::Acquire);
    if limits == 0 {
        return true;
    }
    // A window of a program outside its job.
    let others = |hwnd: u64| {
        let Some((pid, _)) = crate::nt::user::owner_of(hwnd).filter(|w| w.0 != proc.pid) else { return false };
        let theirs = crate::sched::process::PROCESSOR.lock().find(pid).and_then(|p| p.job.lock().clone());
        let own = proc.job.lock().clone();
        !own.is_some_and(|j| within(theirs, &j))
    };
    let kept_from = match id {
        sys::VEIL_CLIP_GET | sys::VEIL_CLIP_FORMATS | sys::VEIL_CLIP_READ => abi::UI_READ_CLIPBOARD,
        sys::VEIL_CLIP_SET | sys::VEIL_CLIP_PUBLISH => abi::UI_WRITE_CLIPBOARD,
        sys::VEIL_WINSTA if matches!(a0, winsta::CREATE_DESKTOP | winsta::SWITCH_DESKTOP) => abi::UI_DESKTOP,
        sys::VEIL_USER_POST | sys::VEIL_USER_INFO | sys::VEIL_USER_GET_POS | sys::VEIL_USER_OPEN_SURFACE
        | sys::VEIL_USER_SHOW_WINDOW | sys::VEIL_USER_SET_POS if others(a0) => abi::UI_HANDLES,
        sys::VEIL_USER_SENT if a0 == sent::ASK && others(a1) => abi::UI_HANDLES,
        _ => 0,
    };
    limits & kept_from == 0
}

/// Its CPU time, before that's forgotten.
pub fn count_time(p: &Process) {
    let cycles = crate::sched::kthread::cpu_time(p.pid);
    for j in outwards(p.job.lock().clone()) {
        j.state.lock().cycles += cycles;
    }
}

/// `p` has ended.
pub fn process_ended(p: &Arc<Process>) {
    let code = p.exit_code.lock().unwrap_or(0) as u32;
    let job = p.job.lock().clone();
    for j in outwards(job) {
        let mut s = j.state.lock();
        s.members.retain(|m| Weak::as_ptr(m) != Arc::as_ptr(p));
        // (An exception's code: it wasn't the program's own decision.)
        let message = if code >= 0xC000_0000 { abi::MSG_ABNORMAL_EXIT_PROCESS } else { abi::MSG_EXIT_PROCESS };
        say(&s.port, message, p.pid);
        if s.members.is_empty() {
            say(&s.port, abi::MSG_ACTIVE_PROCESS_ZERO, 0);
        }
    }
}

// -----| system calls |-----

/// A job by its handle, which must have all of `access`.
fn find(proc: &Process, h: u64, access: u32) -> Result<Arc<Job>, NtStatus> {
    match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Job(j)) => {
            let has = proc.handles.lock().access(h as u32).unwrap_or(0);
            if has & access == access { Ok(j.0.clone()) } else { Err(status::ACCESS_DENIED) }
        }
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

/// The jobs whose handles are at `list` (user memory), `n` of them.
pub fn listed(proc: &Process, list: u64, n: u64) -> Result<Vec<Arc<Job>>, NtStatus> {
    if n > 64 {
        return Err(status::INVALID_PARAMETER);
    }
    if !ptr_ok(list, n as usize * 8) {
        return Err(status::ACCESS_VIOLATION);
    }
    (0..n).map(|i| find(proc, unsafe { core::ptr::read_unaligned((list + i * 8) as *const u64) }, abi::ASSIGN_PROCESS)).collect()
}

const ALL_ACCESS: u32 = 0x001F_003F;

/// GENERIC_* and MAXIMUM_ALLOWED, as a job's own rights.
fn rights(access: u32) -> u32 {
    let mut a = access & ALL_ACCESS;
    for (generic, own) in [(0x8000_0000, abi::QUERY), (0x4000_0000, abi::ASSIGN_PROCESS | abi::SET_ATTRIBUTES | abi::TERMINATE), (0x1000_0000, ALL_ACCESS), (0x0200_0000, ALL_ACCESS)] {
        if access & generic != 0 {
            a |= own;
        }
    }
    a
}

/// NtCreateJobObject and NtOpenJobObject(out*, access, attributes*).
pub fn create(proc: &Process, out: u64, access: u64, attrs: u64, open: bool) -> NtStatus {
    const OBJ_OPENIF: u32 = 0x80;
    const OBJ_INHERIT: u32 = 2;
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let (name, flags) = match crate::nt::ipc::attr_name(proc, attrs) {
        Ok(n) => n,
        Err(s) => return s,
    };
    let name = name.filter(|n| !n.is_empty());
    let mut table = NAMED.lock();
    table.retain(|_, w| w.strong_count() != 0);
    let there = name.as_ref().and_then(|n| table.get(n)).and_then(Weak::upgrade);
    let (job, st) = match there {
        Some(j) if open => (j, status::SUCCESS),
        Some(j) if flags & OBJ_OPENIF != 0 => (j, status::OBJECT_NAME_EXISTS),
        Some(_) => return status::OBJECT_NAME_COLLISION,
        None if open => return if name.is_some() { status::OBJECT_NAME_NOT_FOUND } else { status::OBJECT_NAME_INVALID },
        None => {
            let j = Arc::new(JobHandle(Arc::new(Job::default())));
            if let Some(n) = name {
                table.insert(n, Arc::downgrade(&j));
            }
            (j, status::SUCCESS)
        }
    };
    drop(table);
    let kept = if flags & OBJ_INHERIT != 0 { 0 } else { crate::nt::objects::HANDLE_NO_INHERIT };
    let h = proc.handles.lock().allocate_ref(KernelObjectRef::Job(job), rights(access as u32), kept);
    unsafe { core::ptr::write_unaligned(out as *mut u64, h as u64) };
    st
}

/// NtAssignProcessToJobObject(job, process).
pub fn assign(proc: &Arc<Process>, h: u64, process: u64) -> NtStatus {
    const SET_QUOTA_TERMINATE: u32 = 0x101;
    let job = match find(proc, h, abi::ASSIGN_PROCESS) {
        Ok(j) => j,
        Err(s) => return s,
    };
    let p = match crate::nt::process::object_or_self(proc, process) {
        Some(KernelObjectRef::Process(p)) => p,
        Some(_) => return status::OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    if let Some(access) = u32::try_from(process).ok().and_then(|h| proc.handles.lock().access(h)) {
        if access & SET_QUOTA_TERMINATE != SET_QUOTA_TERMINATE {
            return status::ACCESS_DENIED;
        }
    }
    if !p.is_alive() {
        return status::PROCESS_IS_TERMINATING;
    }
    // One at a time: what it's in now decides where it can go.
    static ASSIGNING: Mutex<()> = Mutex::new(());
    let _one = ASSIGNING.lock();
    let now = p.job.lock().clone();
    if within(now.clone(), &job) || !nest(&job, &now) {
        return status::ACCESS_DENIED;
    }
    match Place::new(Some(job.clone()), now.as_ref()) {
        Ok(place) => place.take(&p),
        Err(s) => {
            // Over the limit: it ends, as on Windows.
            job.state.lock().refused += 1;
            crate::nt::process::kill_process(&p, s);
            return s;
        }
    }
    // (If it ended meanwhile, nobody will take it out again.)
    if p.ended.load(Ordering::Acquire) {
        for j in outwards(Some(job)) {
            j.state.lock().members.retain(|m| Weak::as_ptr(m) != Arc::as_ptr(&p));
        }
    }
    status::SUCCESS
}

/// NtTerminateJobObject(job, code).
pub fn terminate(proc: &Process, h: u64, code: i32) -> NtStatus {
    match find(proc, h, abi::TERMINATE) {
        Ok(j) => {
            // (The caller too, if it's in there: as this call returns.)
            j.end_all(code);
            status::SUCCESS
        }
        Err(s) => s,
    }
}

/// NtIsProcessInJob(process, job): job 0 is any.
pub fn holds(proc: &Arc<Process>, process: u64, h: u64) -> NtStatus {
    let p = match crate::nt::process::object_or_self(proc, process) {
        Some(KernelObjectRef::Process(p)) => p,
        Some(_) => return status::OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    let now = p.job.lock().clone();
    let is = if h == 0 {
        now.is_some()
    } else {
        match find(proc, h, abi::QUERY) {
            Ok(j) => within(now, &j),
            Err(s) => return s,
        }
    };
    if is { status::PROCESS_IN_JOB } else { status::PROCESS_NOT_IN_JOB }
}

/// The job's limits have changed: its processes are held to them.
/// (`members` has those of the jobs inside it too.)
fn within_it(job: &Job) {
    job.members().iter().for_each(|p| hold_to(p));
}

/// NtSetInformationJobObject(job, class, info*, length).
pub fn set(proc: &Process, h: u64, class: u32, info: u64, length: usize) -> NtStatus {
    let job = match find(proc, h, abi::SET_ATTRIBUTES) {
        Ok(j) => j,
        Err(s) => return s,
    };
    let refuse = |what: &str, value: u32| {
        crate::serial_println!("[JOB] pid {}: {} {:#x} asked of a job aren't kept here", proc.pid, what, value);
        status::NOT_SUPPORTED
    };
    let need = match class {
        abi::BASIC_LIMIT => abi::BASIC_LIMIT_SIZE,
        abi::EXTENDED_LIMIT => abi::EXTENDED_LIMIT_SIZE,
        abi::BASIC_UI => 4,
        abi::COMPLETION_PORT => 16,
        _ => return refuse("class", class),
    };
    if length != need {
        return status::INFO_LENGTH_MISMATCH;
    }
    let mut buf = [0u8; abi::EXTENDED_LIMIT_SIZE];
    if !ptr_ok(info, need) || !crate::arch::usercopy::read(info, &mut buf[..need]) {
        return status::ACCESS_VIOLATION;
    }
    let u32_at = |i: usize| u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
    let u64_at = |i: usize| u32_at(i) as u64 | (u32_at(i + 4) as u64) << 32;
    match class {
        abi::BASIC_UI => {
            if u32_at(0) & !abi::UI_ALL != 0 {
                return refuse("UI restrictions", u32_at(0) & !abi::UI_ALL);
            }
            job.state.lock().ui = u32_at(0);
            within_it(&job);
        }
        abi::COMPLETION_PORT => {
            let (key, port) = (u64_at(0), u64_at(8));
            let port = match crate::nt::process::object(proc, port) {
                Some(KernelObjectRef::Port(p)) => Some((p.0.clone(), key)),
                None if port == 0 => None,
                Some(_) => return status::OBJECT_TYPE_MISMATCH,
                None => return status::INVALID_HANDLE,
            };
            // Those already in it are told of too.
            let members = job.members();
            let mut s = job.state.lock();
            s.port = port;
            for p in &members {
                say(&s.port, abi::MSG_NEW_PROCESS, p.pid);
            }
        }
        _ => {
            // (No program here puts up a box when it fails, so
            // DIE_ON_UNHANDLED_EXCEPTION is how it always is.)
            let mut kept = abi::ACTIVE_PROCESS;
            if class == abi::EXTENDED_LIMIT {
                kept |= abi::PROCESS_MEMORY | abi::DIE_ON_UNHANDLED_EXCEPTION | abi::BREAKAWAY_OK | abi::SILENT_BREAKAWAY_OK | abi::KILL_ON_JOB_CLOSE;
            }
            let flags = u32_at(abi::LIMIT_FLAGS);
            if flags & !kept != 0 {
                return refuse("limits", flags & !kept);
            }
            let memory = if flags & abi::PROCESS_MEMORY != 0 { u64_at(abi::LIMIT_PROCESS_MEMORY) } else { 0 };
            if flags & abi::PROCESS_MEMORY != 0 && memory < 4096 {
                return status::INVALID_PARAMETER;
            }
            {
                let mut s = job.state.lock();
                s.flags = flags;
                s.most = u32_at(abi::LIMIT_ACTIVE_PROCESSES);
                s.memory = memory;
            }
            within_it(&job);
        }
    }
    status::SUCCESS
}

/// NtQueryInformationJobObject(job, class, info*, length, needed*): job 0 is
/// the caller's own.
pub fn query(proc: &Process, h: u64, class: u32, out: u64, length: usize, needed: u64) -> NtStatus {
    let job = if h == 0 { proc.job.lock().clone().ok_or(status::ACCESS_DENIED) } else { find(proc, h, abi::QUERY) };
    let job = match job {
        Ok(j) => j,
        Err(s) => return s,
    };
    let members = job.members();
    let mut buf = Vec::new();
    let mut st = status::SUCCESS;
    let mut least = 0;
    match class {
        abi::BASIC_ACCOUNTING => {
            // User time (what the programs used, in 100 ns; the kernel's
            // isn't told apart), kernel time, both of this period, page
            // faults, and the processes: ever, now, ended by a limit.
            let s = job.state.lock();
            let cycles = s.cycles + members.iter().map(|p| crate::sched::kthread::cpu_time(p.pid)).sum::<u64>();
            let time = (cycles as u128 * 10_000_000 / crate::arch::time::tsc_hz().max(1) as u128) as u64;
            for v in [time, 0, time, 0] {
                buf.extend_from_slice(&v.to_le_bytes());
            }
            for v in [0, s.total, s.members.len() as u32, s.refused] {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        abi::BASIC_LIMIT | abi::EXTENDED_LIMIT => {
            let s = job.state.lock();
            buf.resize(if class == abi::BASIC_LIMIT { abi::BASIC_LIMIT_SIZE } else { abi::EXTENDED_LIMIT_SIZE }, 0);
            buf[abi::LIMIT_FLAGS..abi::LIMIT_FLAGS + 4].copy_from_slice(&s.flags.to_le_bytes());
            buf[abi::LIMIT_ACTIVE_PROCESSES..abi::LIMIT_ACTIVE_PROCESSES + 4].copy_from_slice(&s.most.to_le_bytes());
            if class == abi::EXTENDED_LIMIT {
                buf[abi::LIMIT_PROCESS_MEMORY..abi::LIMIT_PROCESS_MEMORY + 8].copy_from_slice(&s.memory.to_le_bytes());
            }
        }
        abi::BASIC_UI => buf.extend_from_slice(&job.state.lock().ui.to_le_bytes()),
        abi::PROCESS_ID_LIST => {
            // How many there are, how many are listed, and those.
            least = 8;
            let room = length.saturating_sub(8) / 8;
            let listed = members.len().min(room);
            buf.extend_from_slice(&(members.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(listed as u32).to_le_bytes());
            for p in &members[..listed] {
                buf.extend_from_slice(&(p.pid as u64).to_le_bytes());
            }
            if listed < members.len() {
                st = status::BUFFER_OVERFLOW;
            }
        }
        _ => return status::NOT_SUPPORTED,
    }
    if length < buf.len().max(least) {
        return status::INFO_LENGTH_MISMATCH;
    }
    if !out_ok(out, buf.len()) || !crate::arch::usercopy::write(out, &buf) {
        return status::ACCESS_VIOLATION;
    }
    if out_ok(needed, 4) {
        crate::arch::usercopy::put(needed, buf.len() as u32);
    }
    st
}
