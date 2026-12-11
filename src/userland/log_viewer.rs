//! Logs: the system's logs, to read, as Windows' Event Viewer shows them.
//!
//! - Security: /etc/log/security.log, sign-ins, account and key changes,
//!   ownership, admin access to others' files (security::access). Only
//!   administrators may read it; reading it is itself logged, as any admin
//!   access to it is.
//! - Audit: /var/log/audit.log, what programs did in Security Mode
//!   (security::mode): started, connected, denied, changed system folders.
//!   What has collected in memory is written out first.
//! - Crash reports: /var/log/crash-N.log, one for each time VEILOS stopped
//!   (sys::crash), with when, and what stopped it; the whole report below.
//! - Hardware errors: /var/log/mce.log, the errors the CPU recorded
//!   (sys::mce).
//!
//! Newest first. Typing filters the list (any text in the time, who or
//! what); Esc clears the filter. The arrows, Page Up/Down, Home and End
//! move through it; the one picked is shown in full below, and Ctrl+C
//! copies it. One Logs window: opening it again brings it to the front.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::gui::desktop::DESKTOP_WM;
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};
use crate::userland::apps::{ScrollArea, Scrollable, BAR_W};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Security,
    Audit,
    Crashes,
    Hardware,
}

const SOURCES: [(Source, &str); 4] = [
    (Source::Security, "Security"),
    (Source::Audit, "Audit"),
    (Source::Crashes, "Crash reports"),
    (Source::Hardware, "Hardware errors"),
];

struct Entry {
    time: String,
    who: String,
    what: String,
    /// More than `what`: a crash report or a hardware error in full.
    detail: Option<String>,
    /// Something refused or failed: drawn in the warning colour.
    bad: bool,
}

pub struct LogViewer {
    pub window_id: u32,
    source: Source,
    entries: Vec<Entry>,
    /// Why there are none to show, if that needs saying.
    note: Option<String>,
    filter: String,
    /// The entries the filter lets through (indices into `entries`).
    shown: Vec<usize>,
    /// Picked: an index into `shown`.
    picked: Option<usize>,
    top: usize,
    grab: Option<i32>,
    /// The details pane's first line on show.
    detail_top: usize,
}

const SIDEBAR_W: i32 = 140;
const TOOLBAR_H: i32 = 34;
const HEADER_H: i32 = 20;
const ROW_H: i32 = 18;
const DETAIL_H: i32 = 140;
/// The latest this many lines of a log are read.
const MAX_ENTRIES: usize = 5000;

pub static LOG_VIEWER_POOL: [Mutex<LogViewer>; 1] = [Mutex::new(LogViewer::new())];
/// Its window, readable without the lock.
static WINDOW: AtomicU32 = AtomicU32::new(0);

pub fn owns(id: u32) -> bool {
    id != 0 && WINDOW.load(Ordering::Acquire) == id
}

/// Open Logs (or bring it to the front), showing `source` if given.
pub fn open(source: Option<Source>) {
    let existing = WINDOW.load(Ordering::Acquire);
    let live = existing != 0 && DESKTOP_WM.lock().windows.iter().any(|w| w.id == existing);
    if live {
        {
            let mut wm = DESKTOP_WM.lock();
            if let Some(w) = wm.windows.iter_mut().find(|w| w.id == existing) {
                if w.state == crate::gui::desktop::WindowState::Minimized {
                    w.state = crate::gui::desktop::WindowState::Normal;
                }
                w.dirty = true;
            }
            wm.focus(existing);
        }
        if let Some(s) = source {
            LOG_VIEWER_POOL[0].lock().show(s);
        }
        return;
    }
    let id = DESKTOP_WM.lock().open_cascaded("logs", "Logs", 90, 60, 760, 520, 0);
    WINDOW.store(id, Ordering::Release);
    let mut lv = LOG_VIEWER_POOL[0].lock();
    *lv = LogViewer::new();
    lv.window_id = id;
    lv.show(source.unwrap_or(Source::Security));
}

// -----| reading the logs |-----

fn lines_of(path: &str) -> Option<String> {
    let bytes = VFS.read_file(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// "2026-12-07 10:16:02 tester: signed in".
fn security_entries() -> Result<Vec<Entry>, String> {
    use crate::security::access::{user_may, user_may_quiet, Op, SECURITY_LOG_PATH};
    if !user_may_quiet(SECURITY_LOG_PATH, Op::Read) {
        return Err(String::from("Only administrators can read the security log."));
    }
    // Read as any admin access is: through user_may, which logs it.
    if !user_may(SECURITY_LOG_PATH, Op::Read) {
        return Err(String::from("The security log can't be read."));
    }
    let Some(text) = lines_of(SECURITY_LOG_PATH) else {
        return Err(String::from("Nothing has been logged yet."));
    };
    Ok(text.lines().filter(|l| !l.trim().is_empty()).map(|l| {
        let (time, rest) = if l.len() > 20 && l.is_char_boundary(19) { (&l[..19], l[20..].trim_start()) } else { ("", l) };
        let (who, what) = rest.split_once(": ").unwrap_or(("", rest));
        Entry {
            time: String::from(time),
            who: String::from(who),
            what: String::from(what),
            detail: None,
            bad: is_bad(what),
        }
    }).collect())
}

/// Refused, failed, denied: worth seeing first.
fn is_bad(what: &str) -> bool {
    let w = what.to_ascii_lowercase();
    ["denied", "failed", "refused", "wrong password", "locked out", "blocked"].iter().any(|k| w.contains(k))
}

/// "2026-12-07 10:16:02 pid 7: started /notepad.exe", or from before the
/// date was written, "123456 pid 7: ..." (milliseconds since that start).
fn audit_entries() -> Result<Vec<Entry>, String> {
    // What has collected in memory first.
    crate::security::mode::flush_audit(0);
    let Some(text) = lines_of("/var/log/audit.log") else {
        return Err(String::from(if crate::security::policy::performance() {
            "The audit log is kept in Security Mode only, and Performance Mode is on."
        } else {
            "Nothing has been audited yet."
        }));
    };
    Ok(text.lines().filter(|l| !l.trim().is_empty()).map(|l| {
        let (head, what) = l.split_once(": ").unwrap_or((l, ""));
        let (time, who) = match head.find(" pid ") {
            Some(i) => {
                let t = &head[..i];
                let time = match t.parse::<u64>() {
                    Ok(ms) => format!("uptime {}.{} s", ms / 1000, ms % 1000 / 100),
                    Err(_) => String::from(t),
                };
                (time, String::from(&head[i + 1..]))
            }
            None => (String::new(), String::from(head)),
        };
        Entry { time, who, what: String::from(what), detail: None, bad: is_bad(what) }
    }).collect())
}

/// A date and time `secs` seconds after `t` ("2026-12-07 10:16:02").
fn later(t: &str, secs: u64) -> Option<String> {
    let n = |a: usize, b: usize| t.get(a..b)?.parse::<u64>().ok();
    let (mut y, mut mo, mut d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let s = n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)? + secs;
    let mut days = s / 86400;
    let s = s % 86400;
    let leap = |y: u64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let month_days = |y: u64, m: u64| match m {
        2 => if leap(y) { 29 } else { 28 },
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    while days > 0 {
        if d < month_days(y, mo) {
            d += 1;
        } else {
            d = 1;
            if mo == 12 { mo = 1; y += 1; } else { mo += 1; }
        }
        days -= 1;
    }
    Some(format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, mo, d, s / 3600, s % 3600 / 60, s % 60))
}

fn crash_entries() -> Result<Vec<Entry>, String> {
    let names: Vec<(u32, String)> = VFS.list_dir("/var/log").unwrap_or_default().into_iter()
        .filter_map(|e| {
            let lower = e.name.to_ascii_lowercase();
            let n = lower.strip_prefix("crash-")?.strip_suffix(".log")?.parse::<u32>().ok()?;
            Some((n, e.name))
        })
        .collect();
    if names.is_empty() {
        return Err(String::from("VEILOS hasn't stopped unexpectedly: there are no crash reports."));
    }
    let mut names = names;
    names.sort_by_key(|(n, _)| *n);
    Ok(names.into_iter().filter_map(|(_, name)| {
        let path = format!("/var/log/{}", name);
        let text = lines_of(&path)?;
        // "Started 2026-12-07 10:16:02 (local time); stopped 42 s later."
        let time = text.lines().find_map(|l| {
            let rest = l.strip_prefix("Started ")?;
            let started = rest.get(..19)?;
            let secs = rest.split("stopped ").nth(1)?.split(' ').next()?.parse::<u64>().ok()?;
            later(started, secs)
        }).unwrap_or_default();
        // "panicked at src/x.rs:1:2:" and the message on the next line.
        let mut lines = text.lines();
        let what = loop {
            match lines.next() {
                Some(l) if l.starts_with("panicked at") => {
                    break match lines.next().map(str::trim).filter(|m| !m.is_empty()) {
                        Some(m) => format!("{} ({})", m, l.trim_start_matches("panicked at ").trim_end_matches(':')),
                        None => String::from(l),
                    };
                }
                Some(_) => {}
                None => break String::from("(no message)"),
            }
        };
        Some(Entry { time, who: name, what, detail: Some(text), bad: true })
    }).collect())
}

/// "start at 2026-12-07 10:16:02:" and the banks' errors after it.
fn hardware_entries() -> Result<Vec<Entry>, String> {
    let Some(text) = lines_of("/var/log/mce.log") else {
        return Err(String::from("The CPU hasn't recorded a hardware error."));
    };
    let mut out: Vec<Entry> = Vec::new();
    for line in text.lines() {
        if let Some(t) = line.strip_prefix("start at ") {
            out.push(Entry {
                time: String::from(t.trim_end_matches(':')),
                who: String::from("CPU"),
                what: String::new(),
                detail: Some(String::new()),
                bad: true,
            });
        } else if let Some(e) = out.last_mut() {
            if e.what.is_empty() && !line.trim().is_empty() {
                e.what = String::from(line.trim());
            }
            if let Some(d) = e.detail.as_mut() {
                d.push_str(line);
                d.push('\n');
            }
        }
    }
    Ok(out)
}

impl LogViewer {
    pub const fn new() -> Self {
        LogViewer {
            window_id: 0, source: Source::Security, entries: Vec::new(), note: None,
            filter: String::new(), shown: Vec::new(), picked: None, top: 0, grab: None, detail_top: 0,
        }
    }

    /// Read `source` (again) and show it.
    pub fn show(&mut self, source: Source) {
        self.source = source;
        let read = match source {
            Source::Security => security_entries(),
            Source::Audit => audit_entries(),
            Source::Crashes => crash_entries(),
            Source::Hardware => hardware_entries(),
        };
        match read {
            Ok(mut e) => {
                if e.len() > MAX_ENTRIES {
                    e.drain(..e.len() - MAX_ENTRIES);
                }
                // Newest first.
                e.reverse();
                self.note = if e.is_empty() { Some(String::from("Nothing has been logged yet.")) } else { None };
                self.entries = e;
            }
            Err(why) => {
                self.entries.clear();
                self.note = Some(why);
            }
        }
        self.top = 0;
        self.picked = None;
        self.detail_top = 0;
        self.refilter();
    }

    fn refilter(&mut self) {
        let f = self.filter.to_ascii_lowercase();
        let picked = self.picked.and_then(|p| self.shown.get(p).copied());
        self.shown = (0..self.entries.len()).filter(|&i| {
            if f.is_empty() {
                return true;
            }
            let e = &self.entries[i];
            [&e.time, &e.who, &e.what].iter().any(|s| s.to_ascii_lowercase().contains(&f))
        }).collect();
        // The one picked stays picked if it's still shown.
        self.picked = picked.and_then(|i| self.shown.iter().position(|&s| s == i));
        self.top = self.top.min(self.shown.len().saturating_sub(1));
    }

    // -----| where things are |-----

    fn content(win: Rect) -> Rect {
        Rect::new(win.x + 1, win.y + 36, win.w.saturating_sub(2), win.h.saturating_sub(38))
    }

    fn sidebar_row(win: Rect, i: usize) -> Rect {
        let c = Self::content(win);
        Rect::new(c.x + 6, c.y + 8 + i as i32 * 28, (SIDEBAR_W - 12) as u32, 24)
    }

    fn main_x(win: Rect) -> i32 {
        Self::content(win).x + SIDEBAR_W
    }

    fn refresh_button(win: Rect) -> Rect {
        let c = Self::content(win);
        Rect::new(c.x + c.w as i32 - 88, c.y + 6, 80, 22)
    }

    fn filter_box(win: Rect) -> Rect {
        let c = Self::content(win);
        let x = Self::main_x(win) + 8 + 44;
        Rect::new(x, c.y + 6, (Self::refresh_button(win).x - 8 - x).max(40) as u32, 22)
    }

    /// The details pane, when one is picked.
    fn detail_rect(&self, win: Rect) -> Option<Rect> {
        self.picked?;
        let c = Self::content(win);
        let x = Self::main_x(win);
        Some(Rect::new(x, c.y + c.h as i32 - DETAIL_H, (c.x + c.w as i32 - x) as u32, DETAIL_H as u32))
    }

    /// The details pane's text, a line each, `cols` wide.
    fn detail_lines(&self, cols: usize) -> Vec<String> {
        let Some(e) = self.picked.and_then(|p| self.shown.get(p)).map(|&i| &self.entries[i]) else { return Vec::new() };
        let mut text = format!("{}  {}\n{}\n", e.time, e.who, e.what);
        if let Some(d) = &e.detail {
            text.push('\n');
            text.push_str(d);
        }
        let mut out = Vec::new();
        for line in text.lines() {
            let chars: Vec<char> = line.chars().collect();
            if chars.is_empty() {
                out.push(String::new());
            }
            for chunk in chars.chunks(cols.max(10)) {
                out.push(chunk.iter().collect());
            }
        }
        out
    }

    fn detail_cols(r: Rect) -> usize {
        ((r.w as i32 - 16 - BAR_W) / crate::gui::text::MONO_CELL_W).max(10) as usize
    }

    fn detail_rows(r: Rect) -> usize {
        ((r.h as i32 - 12) / 16).max(1) as usize
    }

    /// The text that Ctrl+C copies: the one picked, in full.
    pub fn selected_text(&self) -> Option<String> {
        let e = self.picked.and_then(|p| self.shown.get(p)).map(|&i| &self.entries[i])?;
        let mut t = format!("{} {}: {}", e.time, e.who, e.what);
        if let Some(d) = &e.detail {
            t.push_str("\r\n\r\n");
            t.push_str(&d.replace('\n', "\r\n"));
        }
        Some(t)
    }

    fn win_rect(&self) -> Option<Rect> {
        DESKTOP_WM.lock().windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect)
    }

    fn pick(&mut self, p: usize) {
        if self.shown.is_empty() {
            self.picked = None;
            return;
        }
        let p = p.min(self.shown.len() - 1);
        self.picked = Some(p);
        self.detail_top = 0;
        // Into view.
        if let Some(win) = self.win_rect() {
            let rows = self.area(win).rows;
            if p < self.top {
                self.top = p;
            } else if p >= self.top + rows {
                self.top = p + 1 - rows;
            }
        }
    }

    // -----| input |-----

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let Some(win) = self.win_rect() else { return };
        for (i, (s, _)) in SOURCES.iter().enumerate() {
            if Self::sidebar_row(win, i).contains(x, y) {
                self.show(*s);
                return;
            }
        }
        if Self::refresh_button(win).contains(x, y) {
            let s = self.source;
            self.show(s);
            return;
        }
        if self.detail_rect(win).is_some_and(|d| d.contains(x, y)) {
            return;
        }
        let a = self.area(win);
        if x >= Self::main_x(win) && y >= a.y && y < a.y + a.h as i32 {
            let row = self.top + ((y - a.y) / ROW_H) as usize;
            if row < self.shown.len() {
                self.pick(row);
            }
        }
    }

    pub fn on_key(&mut self, ch: char) {
        match ch {
            '\x08' => { self.filter.pop(); }
            '\x1b' => self.filter.clear(),
            '\n' | '\r' | '\t' => return,
            c if !c.is_control() => {
                if self.filter.chars().count() < 100 {
                    self.filter.push(c);
                }
            }
            _ => return,
        }
        self.refilter();
    }

    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        let Some(win) = self.win_rect() else { return };
        let page = self.area(win).rows.max(1);
        let at = self.picked;
        let to = match key {
            K::ArrowDown => at.map_or(0, |p| p + 1),
            K::ArrowUp => at.map_or(0, |p| p.saturating_sub(1)),
            K::PageDown => at.map_or(0, |p| p + page),
            K::PageUp => at.map_or(0, |p| p.saturating_sub(page)),
            K::Home => 0,
            K::End => usize::MAX,
            _ => return,
        };
        self.pick(to);
    }

    /// The wheel over the details pane scrolls it; true if it was there.
    pub fn wheel_details(&mut self, rect: Rect, x: i32, y: i32, by: i32) -> bool {
        let Some(d) = self.detail_rect(rect) else { return false };
        if !d.contains(x, y) {
            return false;
        }
        let total = self.detail_lines(Self::detail_cols(d)).len();
        let max = total.saturating_sub(Self::detail_rows(d));
        self.detail_top = (self.detail_top as i64 + by as i64).clamp(0, max as i64) as usize;
        true
    }

    /// Over the filter box (the pointer's I-beam).
    pub fn over_text(&self, rect: Rect, x: i32, y: i32) -> bool {
        Self::filter_box(rect).contains(x, y)
    }

    // -----| drawing |-----

    pub fn paint(&mut self) {
        let Some(win) = self.win_rect() else { return };
        let r = Renderer::new(0);
        let p = ACTIVE_THEME.lock().palette;
        let c = Self::content(win);
        r.fill_rect(c, p.background);

        // The logs.
        r.fill_rect(Rect::new(c.x, c.y, SIDEBAR_W as u32, c.h), p.surface);
        for (i, (s, name)) in SOURCES.iter().enumerate() {
            let row = Self::sidebar_row(win, i);
            if *s == self.source {
                r.fill_rect(row, p.selection);
            }
            r.draw_text(name, row.x + 8, row.y + 8, p.text_primary);
        }

        // Filter and Refresh.
        let mx = Self::main_x(win);
        r.draw_text("Filter", mx + 8, c.y + 13, p.text_secondary);
        let fb = Self::filter_box(win);
        r.fill_rect(fb, p.surface);
        r.stroke_rect(fb, p.border);
        let shown = r.fit_text(&self.filter, fb.w as i32 - 12);
        r.draw_text(&shown, fb.x + 4, fb.y + 7, p.text_primary);
        r.fill_rect(Rect::new(fb.x + 4 + r.text_width(&shown), fb.y + 4, 1, fb.h - 8), p.cursor);
        let rb = Self::refresh_button(win);
        r.fill_rect(rb, p.surface);
        r.stroke_rect(rb, p.border);
        r.draw_text("Refresh", rb.x + (rb.w as i32 - r.text_width("Refresh")) / 2, rb.y + 7, p.text_primary);

        // Column headings. The time takes what a date and time need; who,
        // a fifth of what's left (60 to 110); the event, the rest.
        let hy = c.y + TOOLBAR_H;
        let right = c.x + c.w as i32;
        let text_right = right - BAR_W - 4;
        let time_w = r.text_width("0000-00-00 00:00:00") + 16;
        let who_w = ((text_right - mx - 8 - time_w) / 5).clamp(60, 110);
        r.fill_rect(Rect::new(mx, hy, (right - mx) as u32, HEADER_H as u32), p.surface);
        r.draw_text("Time", mx + 8, hy + 6, p.text_secondary);
        r.draw_text(if self.source == Source::Crashes { "Report" } else { "Who" }, mx + 8 + time_w, hy + 6, p.text_secondary);
        r.draw_text("Event", mx + 8 + time_w + who_w, hy + 6, p.text_secondary);
        // How many, at the foot of the list of logs.
        let count = match (self.entries.len(), self.filter.is_empty()) {
            (1, true) => String::from("1 entry"),
            (n, true) => format!("{} entries", n),
            (n, false) => format!("{} of {} shown", self.shown.len(), n),
        };
        r.draw_text(&r.fit_text(&count, SIDEBAR_W - 16), c.x + 14, c.y + c.h as i32 - 22, p.text_secondary);

        // The entries.
        let a = self.area(win);
        if let Some(note) = &self.note {
            r.draw_text(&r.fit_text(note, right - mx - 24), mx + 12, a.y + 12, p.text_secondary);
        } else if self.shown.is_empty() {
            r.draw_text("None match the filter.", mx + 12, a.y + 12, p.text_secondary);
        }
        for (k, &i) in self.shown.iter().enumerate().skip(self.top).take(a.rows) {
            let e = &self.entries[i];
            let y = a.y + (k - self.top) as i32 * ROW_H;
            if self.picked == Some(k) {
                r.fill_rect(Rect::new(mx, y, (text_right - mx) as u32, ROW_H as u32), p.selection);
            }
            let colour = if e.bad { p.warning } else { p.text_primary };
            r.draw_text(&r.fit_text(&e.time, time_w - 8), mx + 8, y + 5, p.text_secondary);
            r.draw_text(&r.fit_text(&e.who, who_w - 8), mx + 8 + time_w, y + 5, p.text_secondary);
            let ex = mx + 8 + time_w + who_w;
            r.draw_text(&r.fit_text(&e.what, text_right - ex - 4), ex, y + 5, colour);
        }
        self.draw_bar(&r, a, p.surface, p.border, p.accent);

        // The one picked, in full.
        if let Some(d) = self.detail_rect(win) {
            r.fill_rect(d, p.surface);
            r.fill_rect(Rect::new(d.x, d.y, d.w, 1), p.border);
            let lines = self.detail_lines(Self::detail_cols(d));
            let rows = Self::detail_rows(d);
            self.detail_top = self.detail_top.min(lines.len().saturating_sub(rows));
            for (k, line) in lines.iter().skip(self.detail_top).take(rows).enumerate() {
                r.draw_mono(line, d.x + 8, d.y + 8 + k as i32 * 16, if k == 0 && self.detail_top == 0 { p.text_secondary } else { p.text_primary });
            }
            if lines.len() > rows {
                let track = d.h as i32 - 8;
                let h = (track * rows as i32 / lines.len() as i32).max(16);
                let max = (lines.len() - rows) as i32;
                let ty = d.y + 4 + (track - h) * self.detail_top as i32 / max.max(1);
                r.fill_rect(Rect::new(d.x + d.w as i32 - BAR_W + 2, ty, BAR_W as u32 - 4, h as u32), p.border);
            }
        }
    }
}

impl Scrollable for LogViewer {
    fn window_id(&self) -> u32 { self.window_id }
    fn area(&self, win: Rect) -> ScrollArea {
        let c = Self::content(win);
        let y = c.y + TOOLBAR_H + HEADER_H;
        let bottom = match self.detail_rect(win) {
            Some(d) => d.y,
            None => c.y + c.h as i32,
        };
        let h = (bottom - y).max(ROW_H) as u32;
        ScrollArea { right: win.x + win.w as i32 - 1, y, h, rows: ((h as i32 / ROW_H) as usize).max(1) }
    }
    fn total(&self) -> usize { self.shown.len() }
    fn raw_top(&self) -> usize { self.top }
    fn set_top(&mut self, top: usize, _max: usize) { self.top = top; }
    fn grab(&self) -> Option<i32> { self.grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.grab = grab; }
}
