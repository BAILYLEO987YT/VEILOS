//! Task Manager: the programs running, how much of the CPUs and of memory
//! each takes, which aren't responding, and End task, as Windows' Task
//! Manager has them (Ctrl+Shift+Esc, Start, Search).
//!
//! - CPU: each process's share of all the CPUs over the last second, from
//!   its threads' time on them (sched::kthread::cpu_time, counted at each
//!   switch). "System (VEILOS)" is the rest of the time the CPUs weren't
//!   idle: the desktop, drivers, the kernel.
//! - Memory: the pages each process has in memory (mm::memory::
//!   resident_user_bytes, Windows' working set); the kernel's heap for
//!   System.
//! - Status: "Not responding" when one of its windows hasn't taken its
//!   messages for 5 s (nt::user::update_hung), "Ending" once ended and not
//!   gone yet.
//! - End task (the button, or Delete): ends the process at once, as
//!   Windows' End task does. Your own programs, or as an administrator any
//!   (logged).
//!
//! The same "isn't responding" question Windows asks when a window that
//! isn't responding is closed (`ask_hung`): End now, or Wait.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::gui::desktop::DESKTOP_WM;
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};
use crate::userland::apps::{ScrollArea, Scrollable, BAR_W};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Col {
    Name,
    Pid,
    Status,
    User,
    Cpu,
    Memory,
}

const COLS: [(Col, &str); 6] = [
    (Col::Name, "Name"),
    (Col::Pid, "PID"),
    (Col::Status, "Status"),
    (Col::User, "User"),
    (Col::Cpu, "CPU"),
    (Col::Memory, "Memory"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Running,
    NotResponding,
    Ending,
}

#[derive(Clone)]
struct Row {
    pid: u32,
    name: String,
    /// Its window's title, if it has one.
    window: String,
    user: String,
    status: Status,
    /// Thousandths of all the CPUs.
    cpu: u32,
    mem: u64,
}

/// A reading of the counters, to take the next one from.
struct Sample {
    tsc: u64,
    idle: u64,
    per_pid: Vec<(u32, u64)>,
}

pub struct TaskManager {
    pub window_id: u32,
    rows: Vec<Row>,
    /// The process picked (kept by pid as the list is read again).
    picked: Option<u32>,
    sort: Col,
    desc: bool,
    top: usize,
    grab: Option<i32>,
    last: Option<Sample>,
    /// Thousandths of all the CPUs busy over the last second.
    total_cpu: u32,
    mem_used: u64,
    mem_total: u64,
}

const TOOLBAR_H: i32 = 38;
const HEADER_H: i32 = 22;
const ROW_H: i32 = 20;
/// The System row's pid (no process has it).
const SYSTEM: u32 = 0;
/// How often the figures are read again.
const SAMPLE_MS: u64 = 1000;

pub static TASK_MANAGER_POOL: [Mutex<TaskManager>; 1] = [Mutex::new(TaskManager::new())];
static WINDOW: AtomicU32 = AtomicU32::new(0);
static LAST_TICK: AtomicU64 = AtomicU64::new(0);

pub fn owns(id: u32) -> bool {
    id != 0 && WINDOW.load(Ordering::Acquire) == id
}

/// Open the Task Manager, or bring it to the front.
pub fn open() {
    let existing = WINDOW.load(Ordering::Acquire);
    let live = existing != 0 && DESKTOP_WM.lock().windows.iter().any(|w| w.id == existing);
    if live {
        let mut wm = DESKTOP_WM.lock();
        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == existing) {
            if w.state == crate::gui::desktop::WindowState::Minimized {
                w.state = crate::gui::desktop::WindowState::Normal;
            }
            w.dirty = true;
        }
        wm.focus(existing);
        return;
    }
    let id = DESKTOP_WM.lock().open_cascaded("taskmgr", "Task Manager", 120, 70, 700, 480, 0);
    WINDOW.store(id, Ordering::Release);
    let mut tm = TASK_MANAGER_POOL[0].lock();
    *tm = TaskManager::new();
    tm.window_id = id;
    tm.sample();
}

/// From the GUI loop: once a second, which windows aren't responding, and
/// the Task Manager's figures if it's open. True if something to draw
/// changed.
pub fn tick(ms: u64) -> bool {
    if ms.saturating_sub(LAST_TICK.load(Ordering::Relaxed)) < SAMPLE_MS {
        return false;
    }
    LAST_TICK.store(ms, Ordering::Relaxed);
    let mut changed = crate::nt::user::update_hung();
    // The question goes once its program responds again (or has ended), as
    // on Windows: closing it then works as usual.
    let asked = ASK.lock().as_ref().map(|a| a.0);
    if let Some(pid) = asked {
        if !crate::nt::user::is_hung_process(pid) {
            *ASK.lock() = None;
            changed = true;
        }
    }
    let id = WINDOW.load(Ordering::Acquire);
    if id != 0 {
        let open = DESKTOP_WM.try_lock().is_some_and(|wm| wm.windows.iter().any(|w| w.id == id));
        if open {
            if let Some(mut tm) = TASK_MANAGER_POOL[0].try_lock() {
                tm.sample();
                changed = true;
            }
            if let Some(mut wm) = DESKTOP_WM.try_lock() {
                if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
                    w.dirty = true;
                }
            }
        } else {
            WINDOW.store(0, Ordering::Release);
        }
    }
    changed
}

fn user_name(uid: u32) -> String {
    if uid == 0 {
        return String::from("SYSTEM");
    }
    crate::security::users::USER_DB.lock().users.iter().find(|u| u.uid == uid)
        .map_or_else(|| format!("#{}", uid), |u| u.username.clone())
}

/// 12.3 MB, as the list shows memory.
fn mem_text(b: u64) -> String {
    let mb = b as f64 / (1024.0 * 1024.0);
    if mb >= 100.0 {
        format!("{} MB", (mb + 0.5) as u64)
    } else {
        let t = (mb * 10.0 + 0.5) as u64;
        format!("{}.{} MB", t / 10, t % 10)
    }
}

fn cpu_text(thousandths: u32) -> String {
    format!("{}.{}%", thousandths / 10, thousandths % 10)
}

/// May the signed-in user end process `pid` (owned by `uid`)? Their own;
/// any, as an administrator.
fn may_end(uid: u32) -> Result<(), &'static str> {
    let me = crate::security::access::session_uid();
    if uid != 0 && uid == me {
        return Ok(());
    }
    crate::security::users::authorize(crate::security::users::Action::AdminTask)
        .map_err(|_| "it isn't yours: only an administrator can end another account's or the system's programs")
}

/// End process `pid` at once (End task, End now). Says why not, if not.
pub fn end_task(pid: u32) -> Result<String, &'static str> {
    if pid == SYSTEM {
        return Err("VEILOS itself can't be ended (Restart is in Start)");
    }
    let p = crate::sched::process::PROCESSOR.lock().find(pid).ok_or("it has already ended")?;
    let uid = p.uid.load(Ordering::Relaxed);
    may_end(uid)?;
    let name = p.name.clone();
    // Windows' End task: exit code 1.
    crate::nt::process::kill_process(&p, 1);
    if uid != crate::security::access::session_uid() {
        crate::security::access::seclog(&format!("ended {} (pid {}) of {}", name, pid, user_name(uid)));
    }
    crate::serial_println!("[TASKMGR] ended {} (pid {})", name, pid);
    Ok(name)
}

impl TaskManager {
    pub const fn new() -> Self {
        TaskManager {
            window_id: 0, rows: Vec::new(), picked: None, sort: Col::Cpu, desc: true, top: 0, grab: None,
            last: None, total_cpu: 0, mem_used: 0, mem_total: 0,
        }
    }

    /// Read the processes and the counters again.
    fn sample(&mut self) {
        let procs: Vec<_> = crate::sched::process::PROCESSOR.lock().processes.iter()
            .filter(|p| p.pid != 0 && !p.ended.load(Ordering::Acquire))
            .cloned()
            .collect();
        let alive: Vec<u32> = procs.iter().map(|p| p.pid).collect();
        crate::sched::kthread::forget_cpu_time_except(&alive);

        let tsc = unsafe { core::arch::x86_64::_rdtsc() };
        let idle = crate::sched::kthread::idle_time();
        let per_pid: Vec<(u32, u64)> = alive.iter().map(|&pid| (pid, crate::sched::kthread::cpu_time(pid))).collect();
        let ncpu = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire).count_ones().max(1) as u64;
        // Thousandths of all the CPUs over the time since the last reading.
        let share = |d: u64, dt: u64| -> u32 { if dt == 0 { 0 } else { (d.saturating_mul(1000) / (dt * ncpu)).min(1000) as u32 } };
        let (cpu_of, total) = match &self.last {
            Some(last) => {
                let dt = tsc.wrapping_sub(last.tsc);
                let before = |pid: u32| last.per_pid.iter().find(|x| x.0 == pid).map_or(0, |x| x.1);
                let cpu_of: Vec<(u32, u32)> = per_pid.iter().map(|&(pid, c)| (pid, share(c.saturating_sub(before(pid)), dt))).collect();
                let busy = 1000u32.saturating_sub(share(idle.wrapping_sub(last.idle), dt));
                (cpu_of, busy)
            }
            None => (Vec::new(), 0),
        };
        self.last = Some(Sample { tsc, idle, per_pid });
        self.total_cpu = total;

        // A window's title for each (the desktop's, if it's free).
        let titles: Vec<(u32, String)> = DESKTOP_WM.try_lock()
            .map(|wm| wm.windows.iter().filter(|w| !w.frameless && w.owner_pid != 0).map(|w| (w.owner_pid, w.title.clone())).collect())
            .unwrap_or_default();
        let mut rows: Vec<Row> = procs.iter().map(|p| {
            let cpu = cpu_of.iter().find(|x| x.0 == p.pid).map_or(0, |x| x.1);
            let status = if p.dying.load(Ordering::Acquire) || !p.is_alive() {
                Status::Ending
            } else if crate::nt::user::is_hung_process(p.pid) {
                Status::NotResponding
            } else {
                Status::Running
            };
            Row {
                pid: p.pid,
                name: p.name.clone(),
                window: titles.iter().find(|t| t.0 == p.pid).map_or(String::new(), |t| t.1.clone()),
                user: user_name(p.uid.load(Ordering::Relaxed)),
                status,
                cpu,
                mem: if status == Status::Ending { 0 } else { crate::mm::memory::resident_user_bytes(p.cr3) },
            }
        }).collect();
        // The rest: VEILOS itself.
        let programs: u32 = rows.iter().map(|r| r.cpu).sum();
        rows.push(Row {
            pid: SYSTEM,
            name: String::from("System (VEILOS)"),
            window: String::from("the desktop, drivers, the kernel"),
            user: String::from("SYSTEM"),
            status: Status::Running,
            cpu: total.saturating_sub(programs),
            mem: crate::mm::allocator::heap_usage().0 as u64,
        });
        self.rows = rows;
        self.sort_rows();
        let total_frames = crate::mm::memory::total_frame_count() as u64;
        let free_frames = crate::mm::memory::free_frame_count() as u64;
        self.mem_total = total_frames * 4096;
        self.mem_used = total_frames.saturating_sub(free_frames) * 4096;
        if self.picked.is_some_and(|p| !self.rows.iter().any(|r| r.pid == p)) {
            self.picked = None;
        }
    }

    fn sort_rows(&mut self) {
        let (col, desc) = (self.sort, self.desc);
        self.rows.sort_by(|a, b| {
            let o = match col {
                Col::Name => a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()),
                Col::Pid => a.pid.cmp(&b.pid),
                Col::Status => (a.status as u8).cmp(&(b.status as u8)),
                Col::User => a.user.cmp(&b.user),
                Col::Cpu => a.cpu.cmp(&b.cpu),
                Col::Memory => a.mem.cmp(&b.mem),
            };
            let o = if desc { o.reverse() } else { o };
            o.then(a.pid.cmp(&b.pid))
        });
    }

    // -----| where things are |-----

    fn win_rect(&self) -> Option<Rect> {
        DESKTOP_WM.lock().windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect)
    }

    fn content(win: Rect) -> Rect {
        Rect::new(win.x + 1, win.y + 36, win.w.saturating_sub(2), win.h.saturating_sub(38))
    }

    fn end_button(win: Rect) -> Rect {
        let c = Self::content(win);
        Rect::new(c.x + c.w as i32 - 110, c.y + 7, 100, 24)
    }

    /// Each column's left edge and width: Name takes what the rest leave.
    fn columns(win: Rect) -> [(i32, i32); 6] {
        let c = Self::content(win);
        let right = c.x + c.w as i32 - BAR_W - 4;
        let fixed = [40, 124, 70, 56, 72]; // PID, Status, User, CPU, Memory
        let name_w = (right - c.x - 8 - fixed.iter().sum::<i32>()).max(100);
        let mut out = [(0, 0); 6];
        let mut x = c.x + 8;
        out[0] = (x, name_w);
        x += name_w;
        for (i, w) in fixed.iter().enumerate() {
            out[i + 1] = (x, *w);
            x += w;
        }
        out
    }

    fn pick_index(&self) -> Option<usize> {
        self.picked.and_then(|p| self.rows.iter().position(|r| r.pid == p))
    }

    fn pick(&mut self, i: usize) {
        if self.rows.is_empty() {
            return;
        }
        let i = i.min(self.rows.len() - 1);
        self.picked = Some(self.rows[i].pid);
        if let Some(win) = self.win_rect() {
            let rows = self.area(win).rows;
            if i < self.top {
                self.top = i;
            } else if i >= self.top + rows {
                self.top = i + 1 - rows;
            }
        }
    }

    fn end_picked(&mut self) {
        let Some(pid) = self.picked else { return };
        match end_task(pid) {
            Ok(_) => self.sample(),
            Err(e) => {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "End task", e);
            }
        }
    }

    // -----| input |-----

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let Some(win) = self.win_rect() else { return };
        if Self::end_button(win).contains(x, y) {
            self.end_picked();
            return;
        }
        let c = Self::content(win);
        let hy = c.y + TOOLBAR_H;
        if y >= hy && y < hy + HEADER_H {
            for (i, (x0, w)) in Self::columns(win).iter().enumerate() {
                if x >= *x0 && x < x0 + w {
                    let col = COLS[i].0;
                    // The same column again: the other way.
                    if self.sort == col {
                        self.desc = !self.desc;
                    } else {
                        self.sort = col;
                        self.desc = matches!(col, Col::Cpu | Col::Memory);
                    }
                    self.sort_rows();
                    return;
                }
            }
            return;
        }
        let a = self.area(win);
        if y >= a.y && y < a.y + a.h as i32 {
            let i = self.top + ((y - a.y) / ROW_H) as usize;
            if i < self.rows.len() {
                self.pick(i);
            }
        }
    }

    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        let Some(win) = self.win_rect() else { return };
        let page = self.area(win).rows.max(1);
        let at = self.pick_index();
        let to = match key {
            K::ArrowDown => at.map_or(0, |p| p + 1),
            K::ArrowUp => at.map_or(0, |p| p.saturating_sub(1)),
            K::PageDown => at.map_or(0, |p| p + page),
            K::PageUp => at.map_or(0, |p| p.saturating_sub(page)),
            K::Home => 0,
            K::End => usize::MAX,
            K::Delete => {
                self.end_picked();
                return;
            }
            _ => return,
        };
        self.pick(to);
    }

    pub fn on_key(&mut self, ch: char) {
        // Delete comes as a character too (0x7F).
        if ch == '\x7f' {
            self.end_picked();
        }
    }

    // -----| drawing |-----

    pub fn paint(&mut self) {
        let Some(win) = self.win_rect() else { return };
        let r = Renderer::new(0);
        let p = ACTIVE_THEME.lock().palette;
        let c = Self::content(win);
        r.fill_rect(c, p.background);

        // The whole machine, and End task.
        let n = self.rows.iter().filter(|r| r.pid != SYSTEM).count();
        let summary = format!("CPU {}    Memory {} of {}    {} program{}",
            cpu_text(self.total_cpu), mem_text(self.mem_used), mem_text(self.mem_total), n, if n == 1 { "" } else { "s" });
        let eb = Self::end_button(win);
        r.draw_text(&r.fit_text(&summary, eb.x - c.x - 20), c.x + 10, c.y + 14, p.text_primary);
        let can_end = self.picked.is_some_and(|p| p != SYSTEM);
        r.fill_rect(eb, if can_end { p.accent } else { p.surface });
        r.stroke_rect(eb, p.border);
        let label = "End task";
        r.draw_text(label, eb.x + (eb.w as i32 - r.text_width(label)) / 2, eb.y + 8,
            if can_end { p.titlebar_text } else { p.text_disabled });

        // Column headings: the one sorted by has an arrow.
        let hy = c.y + TOOLBAR_H;
        let cols = Self::columns(win);
        r.fill_rect(Rect::new(c.x, hy, c.w, HEADER_H as u32), p.surface);
        for (i, (col, name)) in COLS.iter().enumerate() {
            let text = if *col == self.sort { format!("{} {}", name, if self.desc { "v" } else { "^" }) } else { String::from(*name) };
            r.draw_text(&text, cols[i].0, hy + 7, p.text_secondary);
        }

        // The processes.
        let a = self.area(win);
        let right = c.x + c.w as i32 - BAR_W - 4;
        for (k, row) in self.rows.iter().enumerate().skip(self.top).take(a.rows) {
            let y = a.y + (k - self.top) as i32 * ROW_H;
            if self.picked == Some(row.pid) {
                r.fill_rect(Rect::new(c.x, y, (right - c.x) as u32, ROW_H as u32), p.selection);
            }
            let name = if row.window.is_empty() { row.name.clone() } else { format!("{}  ({})", row.name, row.window) };
            let pid = if row.pid == SYSTEM { String::from("-") } else { format!("{}", row.pid) };
            let (status, sc) = match row.status {
                Status::Running => ("Running", p.text_secondary),
                Status::NotResponding => ("Not responding", p.danger),
                Status::Ending => ("Ending", p.warning),
            };
            let cells: [(String, crate::gfx::graphics::Color); 6] = [
                (name, p.text_primary),
                (pid, p.text_secondary),
                (String::from(status), sc),
                (row.user.clone(), p.text_secondary),
                (cpu_text(row.cpu), p.text_primary),
                (mem_text(row.mem), p.text_primary),
            ];
            for (i, (text, colour)) in cells.iter().enumerate() {
                r.draw_text(&r.fit_text(text, cols[i].1 - 8), cols[i].0, y + 6, *colour);
            }
        }
        self.draw_bar(&r, a, p.surface, p.border, p.accent);
    }
}

impl Scrollable for TaskManager {
    fn window_id(&self) -> u32 { self.window_id }
    fn area(&self, win: Rect) -> ScrollArea {
        let c = Self::content(win);
        let y = c.y + TOOLBAR_H + HEADER_H;
        let h = (c.y + c.h as i32 - y).max(ROW_H) as u32;
        ScrollArea { right: win.x + win.w as i32 - 1, y, h, rows: ((h as i32 / ROW_H) as usize).max(1) }
    }
    fn total(&self) -> usize { self.rows.len() }
    fn raw_top(&self) -> usize { self.top }
    fn set_top(&mut self, top: usize, _max: usize) { self.top = top; }
    fn grab(&self) -> Option<i32> { self.grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.grab = grab; }
}

// =====================================================================
// -----| "isn't responding": End now or Wait |-----
// =====================================================================

/// A window that isn't responding was closed: (its process, its title).
static ASK: Mutex<Option<(u32, String)>> = Mutex::new(None);

const ASK_W: i32 = 420;
const ASK_H: i32 = 120;

/// Ask whether to end `pid`, whose window `title` was closed while it
/// wasn't responding.
pub fn ask_hung(pid: u32, title: &str) {
    *ASK.lock() = Some((pid, String::from(title)));
}

pub fn asking() -> bool {
    ASK.try_lock().is_some_and(|a| a.is_some())
}

fn ask_rects() -> (Rect, Rect, Rect) {
    let (mx, mw, mh) = crate::gui::desktop::main_display();
    let panel = Rect::new(mx + (mw as i32 - ASK_W) / 2, (mh as i32 - ASK_H) / 2, ASK_W as u32, ASK_H as u32);
    let end = Rect::new(panel.x + ASK_W - 230, panel.y + ASK_H - 40, 110, 28);
    let wait = Rect::new(panel.x + ASK_W - 112, panel.y + ASK_H - 40, 96, 28);
    (panel, end, wait)
}

fn answer(end: bool) {
    let Some((pid, title)) = ASK.lock().take() else { return };
    if !end {
        return;
    }
    crate::serial_println!("[TASKMGR] {} wasn't responding: ending it", title);
    if let Err(e) = end_task(pid) {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "End task", e);
    }
}

pub fn paint_question() {
    let Some((_, title)) = ASK.lock().clone() else { return };
    let r = Renderer::new(0);
    let p = ACTIVE_THEME.lock().palette;
    let (panel, end, wait) = ask_rects();
    r.fill_rect(Rect::new(panel.x + 6, panel.y + 6, panel.w, panel.h), crate::gfx::graphics::Color { r: 0, g: 0, b: 0 });
    r.fill_rect(panel, p.surface);
    r.stroke_rect(panel, p.border);
    r.fill_rect(Rect::new(panel.x, panel.y, panel.w, 2), p.warning);
    r.draw_text(&r.fit_text(&format!("{} isn't responding", title), ASK_W - 32), panel.x + 16, panel.y + 18, p.text_primary);
    r.draw_text("End it now? Anything not saved in it is lost.", panel.x + 16, panel.y + 42, p.text_secondary);
    r.fill_rect(end, p.danger);
    r.draw_text("End now", end.x + (end.w as i32 - r.text_width("End now")) / 2, end.y + 10, p.titlebar_text);
    r.fill_rect(wait, p.background);
    r.stroke_rect(wait, p.border);
    r.draw_text("Wait", wait.x + (wait.w as i32 - r.text_width("Wait")) / 2, wait.y + 10, p.text_primary);
}

/// A press: true if the question took it (any press while it's up).
pub fn question_click(x: i32, y: i32) -> bool {
    if !asking() {
        return false;
    }
    let (_, end, wait) = ask_rects();
    if end.contains(x, y) {
        answer(true);
    } else if wait.contains(x, y) {
        answer(false);
    }
    true
}

/// A key while it's up: Enter ends it, Esc waits; every key is its.
pub fn question_key(ch: char) -> bool {
    if !asking() {
        return false;
    }
    match ch {
        '\n' | '\r' => answer(true),
        '\x1b' => answer(false),
        _ => {}
    }
    true
}
