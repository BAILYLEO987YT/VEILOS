// =============================================================================
// VEILOS: consoles for Windows console programs (WIN32_DESIGN.md, W2-W3, S5)
// =============================================================================
//
// A console-subsystem program gets one `Console` (its children share it).
// Like Windows', it has two sides, each with its own handles:
//
//   Input (CONIN$, standard input): a queue of input records, key events
//   above all, and a mode. In line mode a read takes keys until Enter,
//   editing the line as it goes (Backspace) and echoing it into the active
//   screen buffer, as Windows' console host does, only while a read waits.
//   Without it, a read takes the characters typed so far; with
//   ENABLE_VIRTUAL_TERMINAL_INPUT, keys like the arrows come as the escape
//   sequences a terminal sends.
//
//   Output (CONOUT$, standard output and error): screen buffers (conbuf.rs),
//   one of them active: the one a terminal window shows. Programs can make
//   more and switch between them.
//
// What goes to the active buffer is also copied to the serial log, a line at
// a time with the program's pid (the tests read it there).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use spin::Mutex;

use crate::nt::conbuf::ScreenBuffer;
use crate::nt::file::out_ok;

/// No terminal attached (yet).
const NO_TERMINAL: usize = usize::MAX;

pub const ENABLE_PROCESSED_INPUT: u32 = 0x1;
pub const ENABLE_LINE_INPUT: u32 = 0x2;
pub const ENABLE_ECHO_INPUT: u32 = 0x4;
pub const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x200;
const DEFAULT_INPUT_MODE: u32 = 0x1F7;

/// A console's size before a terminal shows it: Windows' default window,
/// with rows of history above.
pub const DEFAULT_COLUMNS: usize = 120;
pub const DEFAULT_ROWS: usize = 30;
pub const HISTORY_ROWS: usize = 1000;

/// INPUT_RECORD: EventType (u16, padded to 4), then the event (16 bytes).
pub type InputRecord = [u8; 20];

pub const KEY_EVENT: u16 = 1;
pub const WINDOW_BUFFER_SIZE_EVENT: u16 = 4;

/// A KEY_EVENT record.
pub fn key_record(down: bool, vk: u16, ch: u16, state: u32) -> InputRecord {
    let mut r = [0u8; 20];
    r[0..2].copy_from_slice(&KEY_EVENT.to_le_bytes());
    r[4..8].copy_from_slice(&(down as u32).to_le_bytes());
    r[8..10].copy_from_slice(&1u16.to_le_bytes()); // repeat count
    r[10..12].copy_from_slice(&vk.to_le_bytes());
    r[14..16].copy_from_slice(&ch.to_le_bytes());
    r[16..20].copy_from_slice(&state.to_le_bytes());
    r
}

/// A KEY_EVENT record with its scan code too, as a keyboard makes them.
pub fn key_record_scan(down: bool, vk: u16, scan: u16, ch: u16, state: u32) -> InputRecord {
    let mut r = key_record(down, vk, ch, state);
    r[12..14].copy_from_slice(&scan.to_le_bytes());
    r
}

/// A key event's (down, virtual key, character, control state).
fn key_of(r: &InputRecord) -> Option<(bool, u16, u16, u32)> {
    if u16::from_le_bytes([r[0], r[1]]) != KEY_EVENT {
        return None;
    }
    Some((
        u32::from_le_bytes(r[4..8].try_into().unwrap()) != 0,
        u16::from_le_bytes([r[10], r[11]]),
        u16::from_le_bytes([r[14], r[15]]),
        u32::from_le_bytes(r[16..20].try_into().unwrap()),
    ))
}

/// A screen buffer, as handles to it see it.
pub struct BufferObj {
    pub buf: Mutex<ScreenBuffer>,
    pub console: Weak<Console>,
}

impl BufferObj {
    /// Text into this buffer. Shown (and logged) if it's the active one.
    pub fn write_units(self: &Arc<Self>, units: &[u16]) {
        let title = {
            let mut b = self.buf.lock();
            b.write(units);
            b.title.take()
        };
        if let Some(console) = self.console.upgrade() {
            if let Some(t) = title {
                *console.title.lock() = t;
            }
            if console.is_active(self) {
                // A pseudo-console's host shows it, not the log or a terminal.
                if let Some(pty) = console.pty() {
                    pty.render(&console);
                    return;
                }
                // Output from a program holding secret memory (sec.secret)
                // isn't copied to the kernel log, which crash reports keep:
                // it may be the secret.
                let writer = unsafe { (*crate::sched::kthread::current_user()).pid };
                if !crate::native::grants::holds_secret(writer) {
                    console.to_serial(&String::from_utf16_lossy(units));
                }
                crate::userland::apps::TERMINAL_OUTPUT.store(true, Ordering::Release);
            }
        }
    }

    pub fn write_utf8(self: &Arc<Self>, bytes: &[u8]) {
        let units: Vec<u16> = String::from_utf8_lossy(bytes).encode_utf16().collect();
        self.write_units(&units);
    }
}

/// Console numbers, for the window value GetConsoleWindow gives.
static NEXT_CONSOLE_ID: AtomicU32 = AtomicU32::new(1);

pub struct Console {
    pid: u32,
    /// This console's number: the same in every process using it.
    pub id: u32,
    /// TERMINAL_POOL slot showing this console.
    terminal: AtomicUsize,
    /// The serial log's unfinished line.
    serial_line: Mutex<String>,
    /// The program has exited: no more input or output.
    finished: AtomicBool,
    me: Weak<Console>,
    active: Mutex<Arc<BufferObj>>,
    input: Mutex<VecDeque<InputRecord>>,
    pub input_mode: AtomicU32,
    /// Line mode: the line being typed, and typed lines (with "\r\n") not
    /// yet read.
    editing: Mutex<Vec<u16>>,
    ready: Mutex<VecDeque<u16>>,
    pub title: Mutex<Vec<u16>>,
    /// A pseudo-console's pipes (pty.rs), if it is one.
    pty: Mutex<Option<Arc<crate::nt::pty::Pty>>>,
    /// Its program is /SYSTEM/cmd.exe running one line typed in the Terminal
    /// (TerminalEmulator::run_line).
    line: Mutex<Option<Line>>,
}

/// One line of the Terminal's, and what it leaves for the next.
struct Line {
    /// The errorlevel of the line before.
    level: i32,
    /// The folder it's in at its end, and the environment if it changed.
    left: Option<(String, Option<Vec<u16>>)>,
}

/// VEIL_TERMINAL (nt_abi::terminal).
pub fn terminal_call(proc: &crate::sched::process::Process, op: u64, a: u64, b: u64, c: u64) -> nt_abi::NtStatus {
    use crate::nt::process::{read_environment, read_wide};
    use nt_abi::{status, terminal};
    match op {
        terminal::RUN => {
            let Some(line) = read_wide(a, 1024) else { return status::ACCESS_VIOLATION };
            if !out_ok(c, 8) {
                return status::ACCESS_VIOLATION;
            }
            let room = (unsafe { core::ptr::read_unaligned(c as *const u64) }).min(1 << 20) as usize;
            if !out_ok(b, room) {
                return status::ACCESS_VIOLATION;
            }
            let mut words = line.split_whitespace();
            let name = words.next().unwrap_or("").to_ascii_uppercase();
            if !crate::task::terminal::COMMANDS.contains(&name.as_str()) {
                return status::OBJECT_NAME_NOT_FOUND;
            }
            // A command acts as whoever is signed in: a program gets only
            // those that say something, and only the signed-in user's.
            let told = crate::task::command_line::TOLD.contains(&name.as_str()) && words.next().is_none();
            if !told || proc.uid.load(Ordering::Relaxed) != crate::security::access::session_uid() {
                return status::ACCESS_DENIED;
            }
            let mut lines = Vec::new();
            crate::task::terminal::execute_command_pub(&name, &mut lines);
            let mut text = String::new();
            for l in &lines {
                text.push_str(l);
                text.push_str("\r\n");
            }
            let mut n = text.len().min(room);
            while !text.is_char_boundary(n) {
                n -= 1;
            }
            unsafe {
                core::ptr::copy_nonoverlapping(text.as_ptr(), b as *mut u8, n);
                core::ptr::write_unaligned(c as *mut u64, n as u64);
            }
            status::SUCCESS
        }
        // (A program it starts shares its console, and isn't it.)
        terminal::LINE | terminal::LEFT => {
            let Some(console) = proc.console.as_ref().filter(|c| c.pid == proc.pid) else { return status::NOT_SUPPORTED };
            if op == terminal::LINE {
                let Some(level) = console.line.lock().as_ref().map(|l| l.level) else { return status::NOT_SUPPORTED };
                if !out_ok(a, 4) {
                    return status::ACCESS_VIOLATION;
                }
                unsafe { core::ptr::write_unaligned(a as *mut i32, level) };
                return status::SUCCESS;
            }
            let Some(folder) = read_wide(a, 32_000).and_then(|f| crate::nt::file::vfs_path(&f)) else { return status::ACCESS_VIOLATION };
            let environment = read_environment(b);
            if b != 0 && environment.is_none() {
                return status::ACCESS_VIOLATION;
            }
            match console.line.lock().as_mut() {
                Some(l) => l.left = Some((folder, environment)),
                None => return status::NOT_SUPPORTED,
            }
            status::SUCCESS
        }
        _ => status::INVALID_PARAMETER,
    }
}

impl Console {
    pub fn new(pid: u32) -> Arc<Self> {
        Arc::new_cyclic(|me: &Weak<Console>| Console {
            pid,
            id: NEXT_CONSOLE_ID.fetch_add(1, Ordering::Relaxed),
            terminal: AtomicUsize::new(NO_TERMINAL),
            serial_line: Mutex::new(String::new()),
            finished: AtomicBool::new(false),
            me: me.clone(),
            active: Mutex::new(Arc::new(BufferObj {
                buf: Mutex::new(ScreenBuffer::new(DEFAULT_COLUMNS, HISTORY_ROWS, DEFAULT_ROWS)),
                console: me.clone(),
            })),
            input: Mutex::new(VecDeque::new()),
            input_mode: AtomicU32::new(DEFAULT_INPUT_MODE),
            editing: Mutex::new(Vec::new()),
            ready: Mutex::new(VecDeque::new()),
            title: Mutex::new(Vec::new()),
            pty: Mutex::new(None),
            line: Mutex::new(None),
        })
    }

    /// CreatePseudoConsole: a console `width` by `height` (and no history,
    /// as Windows' are) whose host reads its screen from `output` and types
    /// into `input`.
    pub fn new_pty(input: Arc<crate::nt::pipe::PipeEnd>, output: Arc<crate::nt::pipe::PipeEnd>, width: usize, height: usize) -> Arc<Self> {
        let (width, height) = (width.clamp(1, 1000), height.clamp(1, 1000));
        let c = Self::new(0);
        *c.active().buf.lock() = ScreenBuffer::new(width, height, height);
        *c.pty.lock() = Some(crate::nt::pty::Pty::new(input, output, width, height));
        c
    }

    pub fn pty(&self) -> Option<Arc<crate::nt::pty::Pty>> {
        self.pty.lock().clone()
    }

    /// A pseudo-console's host sees the screen as it is now.
    pub fn render(&self) {
        if let Some(pty) = self.pty() {
            pty.render(self);
        }
    }

    /// What a pseudo-console's host has typed, as keys.
    fn pump(&self) {
        if let Some(pty) = self.pty() {
            pty.pump(self);
        }
    }

    /// ResizePseudoConsole: the host's terminal is now `width` by `height`.
    pub fn resize_pty(&self, width: usize, height: usize) {
        let Some(pty) = self.pty() else { return };
        let (width, height) = (width.clamp(1, 1000), height.clamp(1, 1000));
        let a = self.active();
        let changed = {
            let mut b = a.buf.lock();
            let changed = (b.width, b.height) != (width, height);
            b.resize(width, height);
            b.window = (0, 0, width, height);
            changed
        };
        pty.resized(width, height);
        if changed {
            self.size_event(width, height);
        }
        pty.render(self);
    }

    /// ClosePseudoConsole: the host's reads end once it has the last of the
    /// screen; the programs on the console end, as on Windows (CTRL_CLOSE_EVENT).
    pub fn close_pty(&self) {
        let Some(pty) = self.pty() else { return };
        pty.render(self);
        pty.close();
        self.ctrl_event(2, 0);
    }

    /// Its program runs one line of the Terminal's, after one that left
    /// `level`. (Said before the program first runs.)
    pub fn one_line(&self, level: i32) {
        *self.line.lock() = Some(Line { level, left: None });
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_live(&self) -> bool {
        !self.finished.load(Ordering::Acquire)
    }

    // -----| screen buffers |-----

    pub fn active(&self) -> Arc<BufferObj> {
        self.active.lock().clone()
    }

    /// active, without waiting (callers that may run in an interrupt).
    pub fn try_active(&self) -> Option<Arc<BufferObj>> {
        self.active.try_lock().map(|a| a.clone())
    }

    pub fn is_active(&self, b: &Arc<BufferObj>) -> bool {
        Arc::ptr_eq(&self.active.lock(), b)
    }

    /// CreateConsoleScreenBuffer: the size of the active one's window, no
    /// history (as Windows makes them).
    pub fn new_buffer(&self) -> Arc<BufferObj> {
        let (w, rows) = {
            let a = self.active();
            let b = a.buf.lock();
            (b.window.2, b.window.3)
        };
        Arc::new(BufferObj { buf: Mutex::new(ScreenBuffer::new(w, rows, rows)), console: self.me.clone() })
    }

    /// A WINDOW_BUFFER_SIZE_EVENT for the program: a buffer is now `w` by `h`.
    /// Windows sends these whatever ENABLE_WINDOW_INPUT says.
    pub fn size_event(&self, w: usize, h: usize) {
        let mut r = [0u8; 20];
        r[0..2].copy_from_slice(&WINDOW_BUFFER_SIZE_EVENT.to_le_bytes());
        r[4..6].copy_from_slice(&(w as i16).to_le_bytes());
        r[6..8].copy_from_slice(&(h.min(i16::MAX as usize) as i16).to_le_bytes());
        self.input.lock().push_back(r);
    }

    // -----| control events |-----

    /// The processes on this console (a program and the children sharing it).
    pub fn processes(&self) -> Vec<Arc<crate::sched::process::Process>> {
        let me = self.me.as_ptr();
        crate::sched::process::PROCESSOR
            .lock()
            .all()
            .into_iter()
            .filter(|p| p.is_alive() && p.current_console().is_some_and(|c| Arc::as_ptr(&c) == me))
            .collect()
    }

    /// CTRL_C_EVENT (0), CTRL_BREAK_EVENT (1), ...: each process on the
    /// console (or only `pid`, if not 0) runs its handlers on a new thread,
    /// started at kernel32's CtrlRoutine as on Windows. False if `pid` isn't
    /// on this console.
    pub fn ctrl_event(&self, event: u32, pid: u32) -> bool {
        let mut any = false;
        for p in self.processes() {
            if pid != 0 && p.pid != pid {
                continue;
            }
            any = true;
            let routine = p.ctrl_routine.load(Ordering::Acquire);
            if routine != 0 {
                let _ = crate::nt::process::spawn_thread(&p, routine, event as u64, 0);
            }
        }
        pid == 0 || any
    }

    /// Keys typed in the terminal. With processed input, Ctrl+C is a control
    /// event rather than a key; Ctrl+Break always is. (Keys a program writes
    /// with WriteConsoleInput stay keys, as on Windows.)
    pub fn typed(&self, records: &[InputRecord]) {
        let processed = self.input_mode.load(Ordering::Relaxed) & ENABLE_PROCESSED_INPUT != 0;
        let mut keep = Vec::new();
        for r in records {
            let kind = u16::from_le_bytes([r[0], r[1]]);
            let down = r[4] != 0;
            let vk = u16::from_le_bytes([r[10], r[11]]);
            let ch = u16::from_le_bytes([r[14], r[15]]);
            if kind == KEY_EVENT && vk == 0x03 {
                if down {
                    self.ctrl_event(1, 0);
                }
                continue;
            }
            if kind == KEY_EVENT && processed && vk == 0x43 && ch == 3 {
                if down {
                    self.drop_line();
                    self.ctrl_event(0, 0);
                }
                continue;
            }
            keep.push(*r);
        }
        self.push_input(&keep);
    }

    /// Ctrl+C in line mode: the line being typed goes.
    fn drop_line(&self) {
        self.editing.lock().clear();
    }

    pub fn set_active(&self, b: Arc<BufferObj>) {
        *self.active.lock() = b;
        crate::userland::apps::TERMINAL_OUTPUT.store(true, Ordering::Release);
    }

    /// Show this console in terminal pool slot `slot`, `columns` by `rows`:
    /// the buffer takes the terminal's width and the window its height. The
    /// caller also sets that terminal's `console`.
    pub fn attach(&self, slot: usize, columns: usize, rows: usize) {
        self.terminal.store(slot, Ordering::Release);
        // Before the program has looked: no event (Windows sends none at start).
        self.fit(columns, rows, false);
    }

    /// The terminal's size changed: the active buffer follows, and the
    /// program hears of it (WINDOW_BUFFER_SIZE_EVENT).
    pub fn resize(&self, columns: usize, rows: usize) {
        self.fit(columns, rows, true);
    }

    fn fit(&self, columns: usize, rows: usize, tell: bool) {
        let (columns, rows) = (columns.max(10), rows.max(2));
        let a = self.active();
        let changed = {
            let mut b = a.buf.lock();
            // (A change of window alone is news too: programs like node ask
            // for the window size when they hear of one.)
            let old = (b.width, b.height, b.window.2, b.window.3);
            // The buffer takes the terminal's width, and is at least as tall
            // as the window.
            let h = b.height.max(rows);
            if b.width != columns || b.height != h {
                b.resize(columns, h);
            }
            let rows = rows.min(b.height);
            let (_, t, _, _) = b.window;
            b.window = (0, t.min(b.height - rows), columns, rows);
            // Keep the cursor in view.
            let (_, y) = b.cursor;
            if y >= b.window.1 + rows {
                b.window.1 = y + 1 - rows;
            }
            ((b.width, b.height, b.window.2, b.window.3) != old).then_some((b.width, b.height))
        };
        if let Some((w, h)) = changed.filter(|_| tell) {
            self.size_event(w, h);
        }
    }

    // -----| output |-----

    /// Program output through WriteFile: UTF-8 (anything else shows as U+FFFD).
    pub fn write(&self, bytes: &[u8]) {
        self.active().write_utf8(bytes);
    }

    // -----| input |-----

    /// Input records from the terminal (or WriteConsoleInput).
    pub fn push_input(&self, records: &[InputRecord]) {
        self.input.lock().extend(records.iter().copied());
    }

    pub fn input_count(&self) -> usize {
        self.pump();
        self.input.lock().len()
    }

    pub fn flush_input(&self) {
        self.input.lock().clear();
        self.editing.lock().clear();
        self.ready.lock().clear();
    }

    /// Up to `max` records, removed unless `peek`.
    pub fn read_input(&self, max: usize, peek: bool) -> Vec<InputRecord> {
        self.pump();
        let mut q = self.input.lock();
        let n = q.len().min(max);
        if peek {
            q.iter().take(n).copied().collect()
        } else {
            q.drain(..n).collect()
        }
    }

    /// Text for ReadConsole/ReadFile, up to `max` units: None while there's
    /// nothing to give yet (the caller waits and asks again).
    pub fn read_text(&self, max: usize) -> Option<Vec<u16>> {
        self.pump();
        let mode = self.input_mode.load(Ordering::Relaxed);
        let max = max.max(1);
        // A typed line not all read yet comes first.
        {
            let mut ready = self.ready.lock();
            if !ready.is_empty() {
                let n = ready.len().min(max);
                return Some(ready.drain(..n).collect());
            }
        }
        if mode & ENABLE_LINE_INPUT != 0 {
            self.edit_line(mode);
            let mut ready = self.ready.lock();
            if ready.is_empty() {
                return None;
            }
            let n = ready.len().min(max);
            return Some(ready.drain(..n).collect());
        }
        // Characters as they come: what's there now, at least one.
        let mut out = Vec::new();
        let mut q = self.input.lock();
        while out.len() < max {
            let Some(r) = q.pop_front() else { break };
            let Some((down, vk, ch, state)) = key_of(&r) else { continue };
            if !down {
                continue;
            }
            out.extend(key_text(vk, ch, state, mode));
        }
        if out.is_empty() { None } else { Some(out) }
    }

    /// Line mode: take the keys waiting into the line being typed; Enter
    /// finishes it. Echoed into the active buffer, if ENABLE_ECHO_INPUT.
    fn edit_line(&self, mode: u32) {
        let echo = mode & ENABLE_ECHO_INPUT != 0;
        loop {
            let Some(r) = self.input.lock().pop_front() else { return };
            let Some((down, vk, ch, state)) = key_of(&r) else { continue };
            if !down {
                continue;
            }
            match ch {
                0x0D => {
                    let mut line = core::mem::take(&mut *self.editing.lock());
                    line.extend([0x0D, 0x0A]);
                    if echo {
                        self.active().write_units(&[0x0D, 0x0A]);
                    }
                    self.ready.lock().extend(line);
                    return;
                }
                0x08 => {
                    if self.editing.lock().pop().is_some() && echo {
                        self.active().write_units(&[0x08, 0x20, 0x08]);
                    }
                }
                0 => {
                    let _ = (vk, state);
                }
                c => {
                    self.editing.lock().push(c);
                    if echo {
                        self.active().write_units(&[c]);
                    }
                }
            }
        }
    }

    /// The program has exited: the terminal keeps what it showed, as lines,
    /// and goes back to its prompt.
    pub fn finish(&self, code: Option<i32>) {
        self.finished.store(true, Ordering::Release);
        if !self.serial_line.lock().is_empty() {
            self.to_serial("\n");
        }
        let line = match code {
            Some(c) => alloc::format!("[exited with code {}]", c),
            None => String::from("[exited]"),
        };
        let shown = self.shown_lines();
        if let Some(term) = crate::userland::apps::TERMINAL_POOL.get(self.terminal.load(Ordering::Acquire)) {
            let mut term = term.lock();
            // (Closed meanwhile, the slot may be another terminal's by now.)
            if !term.console.as_ref().is_some_and(|c| c.pid == self.pid) {
                return;
            }
            term.history.extend(shown);
            match self.line.lock().take() {
                // The Terminal's own line: it goes on from where that left off.
                Some(Line { left: Some((folder, environment)), .. }) => term.line_over(code.unwrap_or(0), folder, environment),
                _ => {
                    term.history.push(line);
                    term.history.push(String::new());
                }
            }
            term.console = None;
            crate::userland::apps::TERMINAL_OUTPUT.store(true, Ordering::Release);
        }
    }

    /// The active buffer's rows as text, from the first written to the
    /// cursor's (or the last written, if later).
    fn shown_lines(&self) -> Vec<String> {
        let a = self.active();
        let shows = |c: &crate::nt::conbuf::Cell| !c.is_trail() && !char::from_u32(c.ch).is_some_and(char::is_whitespace);
        let (first, last) = {
            let b = a.buf.lock();
            let row = |cell: Option<usize>| cell.map(|i| i / b.width);
            let last = row(b.cells.iter().rposition(shows)).map_or(b.cursor.1, |y| y.max(b.cursor.1));
            (row(b.cells.iter().position(shows)).unwrap_or(last), last)
        };
        // A long history takes a while: others have their turns between rows,
        // and may write or change the buffer's size.
        let mut lines: Vec<String> = Vec::new();
        for y in first..=last {
            if y % 32 == 0 {
                crate::sched::kthread::turn();
            }
            let b = a.buf.lock();
            if y >= b.height {
                break;
            }
            let s: String = (0..b.width).map(|x| b.cell(x, y)).filter(|c| !c.is_trail())
                .map(|c| char::from_u32(c.ch).unwrap_or('\u{FFFD}')).collect();
            lines.push(s.trim_end().into());
        }
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        lines
    }

    pub fn to_serial(&self, text: &str) {
        let mut pending = self.serial_line.lock();
        for c in text.chars() {
            if c == '\n' {
                crate::serial_println!("[CONSOLE {}] {}", self.pid, pending);
                pending.clear();
            } else if c != '\r' {
                pending.push(c);
            }
        }
    }
}

const SHIFT_PRESSED: u32 = 0x10;
const LEFT_CTRL_PRESSED: u32 = 0x08;
const RIGHT_CTRL_PRESSED: u32 = 0x04;

/// A key, as characters: its own, or with ENABLE_VIRTUAL_TERMINAL_INPUT the
/// escape sequence a terminal sends for it.
fn key_text(vk: u16, ch: u16, state: u32, mode: u32) -> Vec<u16> {
    if mode & ENABLE_VIRTUAL_TERMINAL_INPUT != 0 && ch == 0 {
        let ctrl = state & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0;
        let shift = state & SHIFT_PRESSED != 0;
        // xterm's modifier parameter: 1 + shift + 2*alt + 4*ctrl.
        let modifier = 1 + shift as u32 + 4 * ctrl as u32;
        let csi = |end: &str| -> Vec<u16> {
            let s = if modifier > 1 { alloc::format!("\x1b[1;{}{}", modifier, end) } else { alloc::format!("\x1b[{}", end) };
            s.encode_utf16().collect()
        };
        let tilde = |n: u32| -> Vec<u16> {
            let s = if modifier > 1 { alloc::format!("\x1b[{};{}~", n, modifier) } else { alloc::format!("\x1b[{}~", n) };
            s.encode_utf16().collect()
        };
        return match vk {
            0x26 => csi("A"),
            0x28 => csi("B"),
            0x27 => csi("C"),
            0x25 => csi("D"),
            0x24 => csi("H"),
            0x23 => csi("F"),
            0x2D => tilde(2),
            0x2E => tilde(3),
            0x21 => tilde(5),
            0x22 => tilde(6),
            0x70..=0x73 => alloc::format!("\x1bO{}", ['P', 'Q', 'R', 'S'][(vk - 0x70) as usize]).encode_utf16().collect(),
            0x74 => tilde(15),
            0x75..=0x77 => tilde(17 + (vk - 0x75) as u32),
            0x78..=0x79 => tilde(20 + (vk - 0x78) as u32),
            0x7A..=0x7B => tilde(23 + (vk - 0x7A) as u32),
            _ => Vec::new(),
        };
    }
    if ch == 0 { Vec::new() } else { alloc::vec![ch] }
}
