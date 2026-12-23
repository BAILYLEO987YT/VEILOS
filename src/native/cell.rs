// -----| native calls: cells (sec.cells) |-----
//
// NATIVE_ABI_DESIGN.md §10. A cell is part of an app run as a process of
// its own with fewer abilities, so that a bug in it (a file parser handed a
// hostile file, a plugin) reaches only what the cell may do. It is the mesh
// kernel's mechanism (§5), run here and kept running:
//
// - The cell runs an export of the app's own exe (the very file the app was
//   loaded from: the loader checks it is the same open file), as
//   `int32_t cell(VeilCellStart *start)`, and ends with what it returns.
// - Its abilities are those the app gave it, each one the app had in force:
//   never sec.cells, so cells don't start cells. It shares the app's mode
//   state (`App::cell`), so a mode switch or a drop by the app takes from
//   the cell what it takes from the app, at once; what the cell drops is
//   its own. It runs in the app's mode (`policy::follow_app`), as the same
//   user, with no console and no placement of its own, and within a memory
//   budget (`mesh::Budget`).
// - The app and the cell talk through a channel: a section mapped into both
//   (veil_abi::cell has the layout), two pipes of framed messages that
//   veil.dll's veil_cell_send / veil_cell_recv keep. The kernel never reads
//   the pipes. What it does: map the channel; key veil_wait / veil_wake on
//   an address in it by the channel and the offset, not by the process
//   (`shared_key`), so one side's wake reaches the other's waiter; and when
//   the cell ends, mark the channel GONE and wake every index, so the app
//   never waits on a cell that isn't there.
// - The cell ends when its function returns, when the app closes it, and
//   when the app ends (`process_ending`, from the app's on_exit).

use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use veil_abi::{ability, cell, cell_side, cell_state, status, CellChannel, CellInfo, CellSpec, CellStart, Handle, Status};

use super::{deadline, get, log, mesh::Budget, put, App, Object, VeilSubsystem};
use crate::nt::objects::SectionObject;
use crate::sched::futex::{self, Key, Waited};
use crate::sched::process::Process;

/// Futex key spaces of channels: above every pid.
const CHANNEL_SPACE: u32 = 0x8000_0000;
static NEXT_CHANNEL: AtomicU32 = AtomicU32::new(1);

/// The key a cell's end is waited on (veil_cell_wait): past the channel.
const ENDED_KEY: u64 = u64::MAX & !3;

/// The exit code of a cell its app closed or left by ending.
const CLOSED_CODE: i32 = status::GONE as i32;

const PAGE_READWRITE: u32 = 0x04;

/// One cell, held by the app's handle, the app's list and the cell's own
/// subsystem.
pub struct Cell {
    /// Its channel's futex key space.
    space: u32,
    pub app_pid: u32,
    pid: AtomicU32,
    proc: spin::Mutex<Weak<Process>>,
    pub export: String,
    pub given: u64,
    section: Arc<SectionObject>,
    /// The physical address of the channel's header page.
    header: u64,
    pub mapped: u64,
    pub pipe_size: u32,
    /// Where the app and the cell see the channel (0: not mapped there).
    app_view: AtomicU64,
    cell_view: AtomicU64,
    ended: AtomicBool,
    code: AtomicI32,
}

impl Cell {
    fn key(&self, off: u64) -> Key {
        Key { space: self.space, addr: off }
    }

    /// The channel offset of `addr` in the view at `view` (0: none).
    fn offset_in(&self, view: u64, addr: u64) -> Option<u64> {
        (view != 0 && addr >= view && addr - view < self.mapped).then(|| addr - view)
    }

    fn set_state(&self, bits: u32) {
        let at = crate::mm::memory::get_phys_mem_offset().as_u64() + self.header + cell::STATE;
        unsafe { (*(at as *const AtomicU32)).fetch_or(bits, Ordering::SeqCst) };
    }

    pub fn has_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// End the cell's process, if it still runs.
    fn stop(&self) {
        if let Some(p) = self.proc.lock().upgrade() {
            crate::nt::process::kill_process(&p, CLOSED_CODE);
        }
    }
}

/// How the loader starts a cell (loader::LaunchOptions::cell).
pub struct CellLaunch {
    /// Its App: the app's, limited (`App::cell`).
    pub app: App,
    /// The file the app was loaded from: the cell runs the same one.
    pub exe: Arc<crate::nt::file::SharedFile>,
    pub arg: u64,
    pub cell: Arc<Cell>,
    pub budget: Arc<Budget>,
}

impl CellLaunch {
    pub fn export(&self) -> &str {
        &self.cell.export
    }

    pub fn section(&self) -> Arc<SectionObject> {
        self.cell.section.clone()
    }

    /// What the cell's function is given, once the channel is at `view` in
    /// its process (the loader maps it there).
    pub fn start_block(&self, view: u64) -> CellStart {
        self.cell.cell_view.store(view, Ordering::Release);
        CellStart {
            size: core::mem::size_of::<CellStart>() as u32,
            flags: 0,
            arg: self.arg,
            abilities: self.cell.given,
            channel: CellChannel { base: view, pipe_size: self.cell.pipe_size, side: cell_side::CELL, ..Default::default() },
        }
    }
}

/// The key veil_wait / veil_wake use for `addr` if it is in a channel this
/// process maps: the same in the app and its cell.
pub(super) fn shared_key(sub: &VeilSubsystem, addr: u64) -> Option<Key> {
    if let Some(c) = sub.cell.as_ref() {
        if let Some(off) = c.offset_in(c.cell_view.load(Ordering::Acquire), addr) {
            return Some(c.key(off));
        }
    }
    let cells = sub.cells.lock();
    cells.iter().find_map(|c| c.offset_in(c.app_view.load(Ordering::Acquire), addr).map(|off| c.key(off)))
}

fn cell_of(sub: &VeilSubsystem, h: Handle) -> Result<Arc<Cell>, Status> {
    match sub.handles.lock().get(h) {
        Some(Object::Cell(c)) => Ok(c.clone()),
        _ => Err(status::BAD_HANDLE),
    }
}

/// Read the export's name.
fn export_name(spec: &CellSpec) -> Result<String, Status> {
    if spec.export_len == 0 || spec.export_len > cell::EXPORT_MAX as u64 {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_ok(spec.export, spec.export_len as usize) {
        return Err(status::BAD_POINTER);
    }
    let mut v = alloc::vec![0u8; spec.export_len as usize];
    if !crate::arch::usercopy::read(spec.export, &mut v) {
        return Err(status::BAD_POINTER);
    }
    let s = String::from_utf8(v).map_err(|_| status::INVALID_ARGUMENT)?;
    if s.chars().any(|c| c.is_control()) {
        return Err(status::INVALID_ARGUMENT);
    }
    Ok(s)
}

/// Unmap the app's end of `c`'s channel.
fn unmap_app_view(proc: &Process, c: &Cell) {
    let base = c.app_view.swap(0, Ordering::AcqRel);
    if base == 0 {
        return;
    }
    if let Some((_, stale)) = crate::nt::demand::remove_section_view(base) {
        stale.finish(proc.cr3);
        let _ = proc.vad.lock().unmap_view_of_section(base);
    }
}

/// veil_cell_start(spec, out).
pub fn start(sub: &VeilSubsystem, proc: &Arc<Process>, spec_ptr: u64, out: u64) -> Result<Status, Status> {
    let size: u32 = get(spec_ptr)?;
    if (size as usize) < core::mem::size_of::<CellSpec>() {
        return Err(status::TOO_SMALL);
    }
    let spec: CellSpec = get(spec_ptr)?;
    let out_size: u32 = get(out)?;
    if (out_size as usize) < core::mem::size_of::<CellInfo>() {
        return Err(status::TOO_SMALL);
    }
    let pipe = if spec.pipe_size == 0 { cell::PIPE_DEFAULT } else { spec.pipe_size };
    let memory = if spec.memory_max == 0 { cell::MEMORY_DEFAULT } else { spec.memory_max };
    let valid = spec.flags == 0
        && spec.abilities & !ability::ALL == 0
        && spec.abilities & ability::SEC_CELLS == 0
        && pipe.is_power_of_two()
        && (cell::PIPE_MIN..=cell::PIPE_MAX).contains(&pipe)
        && memory <= cell::MEMORY_MAX;
    if !valid {
        return Err(status::INVALID_ARGUMENT);
    }
    let export = export_name(&spec)?;
    if !crate::mm::memory::user_ptr_writable(out, core::mem::size_of::<CellInfo>()) {
        return Err(status::BAD_POINTER);
    }
    sub.need(proc, ability::SEC_CELLS, "starting a cell")?;
    // The cell gets nothing the app doesn't have in force now.
    for (bit, _) in ability::NAMES.iter().filter(|(b, _)| spec.abilities & b != 0) {
        sub.need(proc, *bit, "giving it to a cell")?;
    }
    let exe = sub.exe.clone().ok_or(status::NOT_IMPLEMENTED)?;
    if sub.cells.lock().len() >= cell::MAX as usize {
        return Err(status::BUSY);
    }

    // The channel: the header page, then both pipes.
    let mapped = cell::DATA_OFFSET + 2 * pipe as u64;
    let section = Arc::new(SectionObject::new(mapped, PAGE_READWRITE, None));
    let header = section.frame(0).ok_or(status::NO_MEMORY)?;
    let app_view = proc.vad.lock().record_view(0, mapped as usize, PAGE_READWRITE, section.clone(), 0).map_err(|_| status::NO_MEMORY)?;
    {
        use x86_64::structures::paging::PageTableFlags as F;
        crate::nt::demand::add_section_view(app_view, mapped, section.clone(), 0, F::PRESENT | F::USER_ACCESSIBLE | F::WRITABLE | F::NO_EXECUTE, false);
    }
    let c = Arc::new(Cell {
        space: CHANNEL_SPACE | (NEXT_CHANNEL.fetch_add(1, Ordering::Relaxed) & !CHANNEL_SPACE),
        app_pid: proc.pid,
        pid: AtomicU32::new(0),
        proc: spin::Mutex::new(Weak::new()),
        export,
        given: spec.abilities,
        section,
        header,
        mapped,
        pipe_size: pipe,
        app_view: AtomicU64::new(app_view),
        cell_view: AtomicU64::new(0),
        ended: AtomicBool::new(false),
        code: AtomicI32::new(0),
    });
    let mut app = sub.app.clone();
    app.base &= spec.abilities;
    app.security_grants &= spec.abilities;
    app.performance_grants &= spec.abilities;
    app.cell = Some(super::CellLimit::new(spec.abilities));
    app.console = false;
    let path = exe.path();
    let options = crate::exec::loader::LaunchOptions {
        console: crate::exec::loader::ConsoleChoice::None,
        parent_pid: proc.pid,
        cell: Some(CellLaunch { app, exe, arg: spec.arg, cell: c.clone(), budget: Budget::new(memory) }),
        ..Default::default()
    };
    let mut fa = crate::mm::memory::GlobalFrameAllocator;
    let child = match crate::exec::loader::load_and_spawn_pe_with(&path, options, &mut fa) {
        Ok(p) => p,
        Err(e) => {
            crate::serial_println!("[NATIVE] pid {} ({}): cell {} not started: {}", proc.pid, sub.app.id, c.export, e);
            unmap_app_view(proc, &c);
            return Err(crate::exec::loader::launch_status(e));
        }
    };
    c.pid.store(child.pid, Ordering::Release);
    *c.proc.lock() = Arc::downgrade(&child);
    sub.cells.lock().push(c.clone());
    let handle = match sub.handles.lock().insert(Object::Cell(c.clone())) {
        Some(h) => h,
        None => {
            close_cell(sub, proc, &c);
            return Err(status::NO_MEMORY);
        }
    };
    let info = CellInfo {
        size: core::mem::size_of::<CellInfo>() as u32,
        pid: child.pid,
        handle,
        mapped,
        channel: CellChannel { base: app_view, pipe_size: pipe, side: cell_side::APP, ..Default::default() },
    };
    if let Err(e) = put(out, info) {
        let _ = close(sub, proc, handle);
        return Err(e);
    }
    log::grant(
        proc,
        &sub.app,
        alloc::format!(
            "cell {} started as pid {}, abilities: {}; {} KiB pipes, {} MiB of memory (sec.cells)",
            c.export,
            child.pid,
            super::ability_names(c.given),
            pipe / 1024,
            memory >> 20
        ),
    );
    Ok(status::OK)
}

/// veil_cell_wait(cell, timeout_ms, code).
pub fn wait(sub: &VeilSubsystem, h: Handle, timeout_ms: u64, code: u64) -> Result<Status, Status> {
    if !crate::mm::memory::user_ptr_writable(code, 4) {
        return Err(status::BAD_POINTER);
    }
    let c = cell_of(sub, h)?;
    if !c.has_ended() {
        if timeout_ms == 0 {
            return Err(status::TIMEOUT);
        }
        match futex::wait(c.key(ENDED_KEY), || Some(!c.has_ended()), deadline(timeout_ms)) {
            Ok(Waited::Stopped) => {
                crate::exec::loader::kill_if_requested();
                return Err(status::TIMEOUT);
            }
            Ok(Waited::TimedOut) if !c.has_ended() => return Err(status::TIMEOUT),
            _ => {}
        }
        if !c.has_ended() {
            return Err(status::TIMEOUT);
        }
    }
    put(code, c.code.load(Ordering::Acquire))?;
    Ok(status::OK)
}

/// Stop `c`, unmap the app's end and forget it.
fn close_cell(sub: &VeilSubsystem, proc: &Process, c: &Arc<Cell>) {
    c.stop();
    unmap_app_view(proc, c);
    sub.cells.lock().retain(|x| !Arc::ptr_eq(x, c));
}

/// veil_cell_close(cell).
pub fn close(sub: &VeilSubsystem, proc: &Process, h: Handle) -> Result<Status, Status> {
    let c = match sub.handles.lock().remove_if(h, |o| matches!(o, Object::Cell(_))) {
        Some(Object::Cell(c)) => c,
        _ => return Err(status::BAD_HANDLE),
    };
    let running = !c.has_ended();
    close_cell(sub, proc, &c);
    if running {
        log::grant(proc, &sub.app, alloc::format!("cell {} (pid {}) closed while it ran", c.export, c.pid.load(Ordering::Acquire)));
    }
    Ok(status::OK)
}

/// The app is ending (its threads have all stopped): its cells end too.
/// Their channels' app ends go with its address space.
pub(super) fn process_ending(sub: &VeilSubsystem) {
    let cells = core::mem::take(&mut *sub.cells.lock());
    for c in cells {
        c.stop();
    }
}

/// The cell's own process ended, however it ended (its on_exit): the app
/// learns it from the channel's state and from veil_cell_wait.
pub(super) fn cell_ended(c: &Cell, proc: &Process) {
    let code = (*proc.exit_code.lock()).unwrap_or(0);
    c.code.store(code, Ordering::Release);
    c.ended.store(true, Ordering::Release);
    c.set_state(cell_state::GONE);
    for off in [
        cell::STATE,
        cell::TO_CELL_HEAD,
        cell::TO_CELL_TAIL,
        cell::TO_APP_HEAD,
        cell::TO_APP_TAIL,
        ENDED_KEY,
    ] {
        futex::wake(c.key(off), u32::MAX);
    }
    crate::serial_println!("[NATIVE] cell {} (pid {}) of pid {} ended with code {:#x}", c.export, proc.pid, c.app_pid, code);
}

/// What follows the abilities changed for the app (grants::refresh): the
/// same for each of its cells, which share its mode state. On the way into
/// Security Mode a cell also loses write access to code it made writable,
/// as its app does (mode.rs).
pub(super) fn refresh_cells(sub: &VeilSubsystem, to_security: bool) {
    let cells: Vec<Arc<Cell>> = sub.cells.lock().clone();
    for c in cells {
        let Some(p) = c.proc.lock().upgrade() else { continue };
        if !p.is_alive() {
            continue;
        }
        if to_security {
            let ranges = crate::mm::address_space::with(p.cr3, || p.vad.lock().revoke_writable_code());
            for &(a, b) in &ranges {
                crate::arch::smp::tlb_shootdown(p.cr3, a, b);
            }
        }
        if let Some(v) = p.subsystem.veil() {
            super::grants::refresh(&p, v, to_security);
        }
    }
}
