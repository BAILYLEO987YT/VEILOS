//! The Terminal: tabs, terminals side by side, any text size, long lines
//! wrapped or scrolled to, in a window its scripts define
//! (native/builtin.rs; /system/apps/terminal/ui.vsh, restyled by the user in
//! /home/<user>/apps/org.veilos.terminal.vsh).
//!
//! Each terminal is a TerminalEmulator of TERMINAL_POOL, as the plain
//! window's is: commands, history, passwords and console programs are the
//! same code. This draws them, scrolls and selects in them, and says which
//! has the keyboard (`background`), which is how the typing, the clipboard
//! and console programs find it by the window's id.
//!
//! What the scripts read: `tabs` (a list of { title, active }, followed by
//! the event `tabs_changed`), `split` (terminals side by side in this tab),
//! `wrap`, `zoom`. What they emit: new_tab, close_tab(n), select_tab(n),
//! split, close_pane, wrap, zoom_in, zoom_out, zoom_reset.
//!
//! Its options (APP_OPTIONS):
//!   wrap         long lines go on in the next row (default true); false:
//!                they run off to the right, with a scroll bar to get there
//!   zoom         the text size in percent (default 100)
//!   font         a monospaced family in /FONTS
//!   cursor       "bar", "block" or "underline"
//!   open_in      "tab": opening a terminal adds a tab to the window that's
//!                open (default); "window": each has its own
//!   scroll_rows  rows a wheel step moves (default 3)
//!   colors       { background, text, prompt, input, cursor, selection }

use super::*;
use crate::native::builtin::{self, Def, Event, Program, Win};
use crate::vsh::vsh_lang::{Rgba, VValue};
use pc_keyboard::KeyCode;

pub static DEF: Def = Def {
    id: "org.veilos.terminal",
    name: "Terminal",
    folder: "/system/apps/terminal",
    scripts: &["ui.vsh"],
    views: &[VIEW],
    place: "terminal",
    at: (80, 80),
    size: (720, 440),
    min: (0, 0),
    takes_tab: true,
};

const VIEW: &str = "screen";
/// A cell's width at 100% (the plain terminal's), and the smallest and
/// largest: the steps of zooming are pixels of it, as text lands on them.
const CELL_W: i32 = crate::gui::text::MONO_CELL_W;
const CELL_MIN: i32 = 5;
const CELL_MAX: i32 = 36;
const PAD: i32 = 8;
const BAR: i32 = 10;
/// The most terminals side by side in a tab.
const MAX_PANES: usize = 4;

const LOOK_MS: u64 = 200;

/// Terminals opened for a window (open), for it to take in as tabs: its
/// program can't be asked at once, as a command typed in it may be what
/// opens one.
static OPENED: Mutex<Vec<(u32, usize)>> = Mutex::new(Vec::new());

/// Open a terminal: a tab in the Terminal in front, or a new window. An Err
/// means its scripts can't be used: open the plain window. Ok(None): there
/// are too many (which the user was told).
pub fn open() -> Result<Option<(u32, usize)>, String> {
    let front = builtin::windows_of(DEF.id).first().copied().and_then(builtin::win);
    let window = front.filter(|w| !matches!(w.option("open_in"), Some(VValue::String(s)) if s == "window"));
    let (id, new) = match &window {
        Some(w) => (w.id(), false),
        None => (new_window()?, true),
    };
    let Some(slot) = claim_terminal(id, Some((80, 25))) else {
        if new {
            if let Some(w) = builtin::win(id) { w.close(); }
        }
        notify(NotifCategory::Warning, "Terminals", "Too many open: close one first");
        return Ok(None);
    };
    // The one typing goes to from now, without waiting for the window to
    // take it in: whoever opened it may type a command into it.
    for (i, other) in TERMINAL_POOL.iter().enumerate() {
        if let Some(mut t) = other.try_lock().filter(|t| t.window_id == id) {
            t.background = i != slot;
        }
    }
    OPENED.lock().push((id, slot));
    if !new {
        let mut wm = DESKTOP_WM.lock();
        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
            w.unminimize();
        }
        wm.focus(id);
    }
    Ok(Some((id, slot)))
}

fn new_window() -> Result<u32, String> {
    builtin::open(&DEF, alloc::boxed::Box::new(TerminalApp::new()))
}

/// End what runs in terminal `slot` and give the slot back.
fn release(slot: usize) {
    let mut t = TERMINAL_POOL[slot].lock();
    if let Some(console) = t.live_console() {
        // As closing a console window does (desktop.rs).
        let pid = console.pid();
        if let Some(proc) = crate::sched::process::PROCESSOR.lock().find(pid) {
            proc.terminate(0xC000_013Au32 as i32);
            crate::exec::loader::request_kill(pid);
        }
    }
    *t = TerminalEmulator::new_const();
}

// =====================================================================
// -----| lines in rows |-----
// =====================================================================

/// How many rows a line takes, `width` cells each (0: not wrapped).
fn rows_of(line: &str, width: usize) -> usize {
    if width == 0 || line.len() <= width {
        // (Never more cells than bytes.)
        return 1;
    }
    if line.is_ascii() {
        return line.len().div_ceil(width);
    }
    let (mut rows, mut col) = (1, 0);
    for c in line.chars() {
        let w = crate::gfx::font::cell_width(c);
        if col + w > width {
            rows += 1;
            col = 0;
        }
        col += w;
    }
    rows
}

/// The characters of the line's `row`th row: from, to.
fn row_chars(line: &str, width: usize, row: usize) -> (usize, usize) {
    if width == 0 {
        return (0, line.chars().count());
    }
    if line.is_ascii() {
        return ((row * width).min(line.len()), ((row + 1) * width).min(line.len()));
    }
    let (mut at, mut col, mut from) = (0, 0, 0);
    let mut n = 0;
    for c in line.chars() {
        let w = crate::gfx::font::cell_width(c);
        if col + w > width {
            if at == row {
                return (from, n);
            }
            at += 1;
            from = n;
            col = 0;
        }
        col += w;
        n += 1;
    }
    if at == row { (from, n) } else { (n, n) }
}

fn chars(line: &str, from: usize, to: usize) -> String {
    line.chars().skip(from).take(to.saturating_sub(from)).collect()
}

/// Where each line of a terminal's history starts, in rows: kept, as there
/// can be ten thousand lines and only new ones are looked at.
#[derive(Default)]
struct Rows {
    /// starts[i]: the rows before line i; one more than there are lines.
    starts: Vec<usize>,
    /// The widest line, in cells.
    widest: usize,
    width: usize,
    /// The first and the last line counted, to know them again: lines are
    /// only added at the end, or taken off the start.
    ends: ((usize, usize), (usize, usize)),
}

fn mark(line: &str) -> (usize, usize) {
    (line.as_ptr() as usize, line.len())
}

impl Rows {
    fn update(&mut self, history: &[String], width: usize) {
        let known = self.starts.len().saturating_sub(1);
        let same = known > 0 && self.width == width && known <= history.len()
            && self.ends == (mark(&history[0]), mark(&history[known - 1]));
        let from = if same { known } else {
            self.starts.clear();
            self.starts.push(0);
            self.widest = 0;
            self.width = width;
            0
        };
        for line in &history[from..] {
            let before = self.starts.last().copied().unwrap_or(0);
            self.starts.push(before + rows_of(line, width));
            if line.len() > self.widest {
                self.widest = self.widest.max(crate::gui::text::cols(line));
            }
        }
        if let (Some(a), Some(b)) = (history.first(), history.last()) {
            self.ends = (mark(a), mark(b));
        }
    }

    fn total(&self) -> usize {
        self.starts.last().copied().unwrap_or(0)
    }

    /// The line row `row` is in, and which of its rows.
    fn line_at(&self, row: usize) -> (usize, usize) {
        let line = self.starts.partition_point(|&s| s <= row).saturating_sub(1);
        (line, row - self.starts.get(line).copied().unwrap_or(0))
    }
}

// =====================================================================
// -----| the window |-----
// =====================================================================

/// One terminal on show, or in a tab that isn't.
struct Pane {
    slot: usize,
    rows: Rows,
    /// Scrolled back: `scroll_anchor` is the line at the top, this the row
    /// of it.
    sub: usize,
    /// Not wrapped: the first column on show.
    left: usize,
}

impl Pane {
    fn new(slot: usize) -> Pane {
        Pane { slot, rows: Rows::default(), sub: 0, left: 0 }
    }
}

struct Tab {
    panes: Vec<Pane>,
    active: usize,
}

/// What the held left button is doing.
#[derive(Clone, Copy)]
enum Held {
    Nothing,
    Select { pane: usize },
    /// A scroll bar's thumb, held this far from its start.
    Thumb { pane: usize, grab: i32 },
    ThumbAcross { pane: usize, grab: i32 },
}

struct TerminalApp {
    tabs: Vec<Tab>,
    active: usize,
    /// It has had a tab: with none left, it closes.
    started: bool,
    cell: i32,
    wrap: bool,
    held: Held,
    /// The pointer, for a selection dragged past the edge.
    pointer: (i32, i32),
    scrolled_ms: u64,
    shown_tabs: VValue,
    /// When the options and the tabs' names were last looked at.
    looked_ms: u64,
}

/// Where a pane's parts are, on the screen.
#[derive(Clone, Copy)]
struct Place {
    area: Rect,
    /// The text's top left corner, and its size in cells.
    x: i32,
    y: i32,
    cols: usize,
    rows: usize,
}

struct Colours {
    background: Color,
    text: Color,
    prompt: Color,
    input: Color,
    cursor: Color,
    selection: Color,
    dim: Color,
}

fn colour(v: &VValue) -> Option<Color> {
    match v {
        VValue::Color(Rgba { r, g, b, .. }) => Some(Color { r: *r, g: *g, b: *b }),
        _ => None,
    }
}

fn is_dark(c: Color) -> bool {
    c.r as u32 * 77 + c.g as u32 * 150 + (c.b as u32 * 29) < 128 * 256
}

fn mix(a: Color, b: Color, part: u32) -> Color {
    let m = |x: u8, y: u8| ((x as u32 * (255 - part) + y as u32 * part) / 255) as u8;
    Color { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b) }
}

impl Colours {
    /// The theme's, on a dark ground whatever the theme (programs pick
    /// their colours for one), with the `colors` option over them.
    fn of(win: &Win, p: &crate::gui::gui_toolkit::ColorPalette) -> Colours {
        let mut c = if is_dark(p.background) {
            Colours {
                background: mix(p.background, Color { r: 0, g: 0, b: 0 }, 90), text: p.text_primary, prompt: p.accent_hover,
                input: p.text_primary, cursor: p.cursor, selection: p.selection, dim: p.border,
            }
        } else {
            Colours {
                background: Color { r: 22, g: 24, b: 30 }, text: Color { r: 222, g: 224, b: 230 }, prompt: mix(p.accent, Color { r: 255, g: 255, b: 255 }, 90),
                input: Color { r: 245, g: 246, b: 250 }, cursor: Color { r: 245, g: 246, b: 250 }, selection: p.accent, dim: Color { r: 80, g: 84, b: 96 },
            }
        };
        if let Some(VValue::Object(own)) = win.option("colors") {
            for (name, slot) in [
                ("background", &mut c.background), ("text", &mut c.text), ("prompt", &mut c.prompt),
                ("input", &mut c.input), ("cursor", &mut c.cursor), ("selection", &mut c.selection),
            ] {
                if let Some(v) = own.get(name).and_then(colour) {
                    *slot = v;
                }
            }
        }
        c
    }
}

/// The thumb of a scroll bar `len` long showing `shown` of `total` from
/// `at`: its start and length. None if everything shows.
fn thumb(len: i32, total: usize, shown: usize, at: usize) -> Option<(i32, i32)> {
    if total <= shown || len <= 0 {
        return None;
    }
    let l = ((len as i64 * shown as i64 / total as i64) as i32).clamp(24.min(len), len);
    let max = (total - shown) as i64;
    Some((((len - l) as i64 * (at as i64).min(max) / max) as i32, l))
}

/// What the thumb at `start` shows first (the inverse).
fn thumb_to(len: i32, total: usize, shown: usize, start: i32) -> usize {
    let Some((_, l)) = thumb(len, total, shown, 0) else { return 0 };
    let room = (len - l).max(1) as i64;
    ((total - shown) as i64 * (start as i64).clamp(0, room) / room) as usize
}

impl TerminalApp {
    fn new() -> TerminalApp {
        TerminalApp {
            tabs: Vec::new(), active: 0, started: false, cell: CELL_W, wrap: true, held: Held::Nothing,
            pointer: (0, 0), scrolled_ms: 0, shown_tabs: VValue::None, looked_ms: 0,
        }
    }

    fn row_h(&self) -> i32 {
        (self.cell * 19 + 5) / 10
    }

    fn zoom(&self) -> i64 {
        (self.cell as i64 * 100 + CELL_W as i64 / 2) / CELL_W as i64
    }

    /// The options, as they are now.
    fn read_options(&mut self, win: &Win) {
        self.wrap = win.option_bool("wrap", true);
        let zoom = win.option_int("zoom", 100).clamp(10, 1000);
        self.cell = ((zoom as i32 * CELL_W + 50) / 100).clamp(CELL_MIN, CELL_MAX);
    }

    fn set_cell(&mut self, win: &Win, cell: i32) {
        self.cell = cell.clamp(CELL_MIN, CELL_MAX);
        win.save_option("zoom", VValue::Integer(self.zoom()));
    }

    fn tab(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    /// The terminal with the keyboard.
    fn slot(&self) -> Option<usize> {
        let t = self.tabs.get(self.active)?;
        t.panes.get(t.active).map(|p| p.slot)
    }

    /// Where the panes of a tab with `n` go in the view.
    fn place(&self, view: Rect, n: usize, i: usize) -> Place {
        let n = n.max(1) as i32;
        let x0 = view.x + view.w as i32 * i as i32 / n;
        let x1 = view.x + view.w as i32 * (i as i32 + 1) / n - if i as i32 + 1 < n { 1 } else { 0 };
        let area = Rect::new(x0, view.y, (x1 - x0).max(0) as u32, view.h);
        // Room at the bottom for the bar across, where lines aren't wrapped.
        let below = if self.wrap { PAD / 2 } else { BAR };
        Place {
            area,
            x: x0 + PAD,
            y: view.y + PAD / 2 + 2,
            cols: ((x1 - x0 - PAD - BAR - 2) / self.cell).max(10) as usize,
            rows: ((view.h as i32 - PAD / 2 - 2 - below) / self.row_h()).max(2) as usize,
        }
    }

    fn pane_at(&self, view: Rect, x: i32) -> usize {
        let n = self.tabs.get(self.active).map_or(1, |t| t.panes.len().max(1));
        (0..n).find(|&i| x < self.place(view, n, i).area.x + self.place(view, n, i).area.w as i32).unwrap_or(n - 1)
    }

    /// Say which terminal has the keyboard, and what the scripts show.
    fn sync(&mut self, win: &Win) {
        let front = self.slot();
        for pane in self.tabs.iter().flat_map(|t| &t.panes) {
            TERMINAL_POOL[pane.slot].lock().background = Some(pane.slot) != front;
        }
        let list = VValue::Array(self.tabs.iter().enumerate().map(|(i, t)| {
            let title = t.panes.get(t.active).map(|p| title_of(p.slot)).unwrap_or_default();
            VValue::Object([
                (String::from("title"), VValue::String(title)),
                (String::from("active"), VValue::Boolean(i == self.active)),
            ].into_iter().collect())
        }).collect());
        if list != self.shown_tabs {
            self.shown_tabs = list.clone();
            win.set("tabs", list);
            win.trigger("tabs_changed", &[]);
        }
        win.set("split", VValue::Integer(self.tabs.get(self.active).map_or(1, |t| t.panes.len()) as i64));
        win.set("wrap", VValue::Boolean(self.wrap));
        win.set("zoom", VValue::Integer(self.zoom()));
    }

    /// Another terminal beside the others in this tab.
    fn split(&mut self, win: &Win) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        if t.panes.len() >= MAX_PANES {
            notify(NotifCategory::Info, "Terminal", "Four side by side is the most: open a tab");
            return;
        }
        match claim_terminal(win.id(), Some((40, 25))) {
            Some(slot) => {
                t.active += 1;
                t.panes.insert(t.active, Pane::new(slot));
            }
            None => {
                notify(NotifCategory::Warning, "Terminals", "Too many open: close one first");
            }
        }
    }

    fn new_tab(&mut self, win: &Win) {
        match claim_terminal(win.id(), Some((80, 25))) {
            Some(slot) => self.add_tab(slot),
            None => {
                notify(NotifCategory::Warning, "Terminals", "Too many open: close one first");
            }
        }
    }

    /// After the tab in front, and in front itself.
    fn add_tab(&mut self, slot: usize) {
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
        self.tabs.insert(at, Tab { panes: alloc::vec![Pane::new(slot)], active: 0 });
        self.active = at;
        self.started = true;
    }

    fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        for p in self.tabs.remove(i).panes {
            release(p.slot);
        }
        if self.active > i || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.held = Held::Nothing;
    }

    /// Close the terminal with the keyboard: its tab too, if it's alone.
    fn close_pane(&mut self) {
        let active = self.active;
        let Some(t) = self.tab() else { return };
        if t.panes.len() < 2 {
            self.close_tab(active);
            return;
        }
        release(t.panes.remove(t.active).slot);
        t.active = t.active.min(t.panes.len() - 1);
        self.held = Held::Nothing;
    }

    fn step_tab(&mut self, by: isize) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            self.active = (self.active as isize + by).rem_euclid(n) as usize;
        }
    }

    fn command(&mut self, win: &Win, name: &str, value: &VValue) {
        let n = match value {
            VValue::Integer(n) if *n >= 0 => *n as usize,
            _ => self.active,
        };
        match name {
            "new_tab" => self.new_tab(win),
            "close_tab" => self.close_tab(n),
            "select_tab" if n < self.tabs.len() => self.active = n,
            "split" => self.split(win),
            "close_pane" => self.close_pane(),
            "wrap" => {
                self.wrap = !self.wrap;
                win.save_option("wrap", VValue::Boolean(self.wrap));
            }
            "zoom_in" => self.set_cell(win, self.cell + 1),
            "zoom_out" => self.set_cell(win, self.cell - 1),
            "zoom_reset" => self.set_cell(win, CELL_W),
            _ => {}
        }
        self.sync(win);
    }

    // -----| scrolling |-----

    /// Scroll pane `i` so its first row is `to(first now, the last it can
    /// be)`; at the end, it follows the output.
    fn scroll(&mut self, view: Rect, i: usize, to: impl FnOnce(usize, usize) -> usize) {
        let (cell_place, wrap) = (self.place(view, self.tabs.get(self.active).map_or(1, |t| t.panes.len()), i), self.wrap);
        let Some(pane) = self.tab().and_then(|t| t.panes.get_mut(i)) else { return };
        let mut term = TERMINAL_POOL[pane.slot].lock();
        if let Some(c) = term.live_console() {
            let end = c.active().buf.lock().window.1;
            let new = to(term.console_view.map_or(end, |v| v.min(end)), end).min(end);
            term.console_view = (new < end).then_some(new);
            return;
        }
        let s = Shown::new(&term, pane, cell_place, wrap);
        let new = to(s.top, s.last_top).min(s.last_top);
        if new >= s.last_top {
            term.scroll_anchor = None;
        } else {
            let (line, sub) = pane.rows.line_at(new);
            term.scroll_anchor = Some(line);
            pane.sub = sub;
        }
    }

    /// Scroll pane `i` sideways (lines not wrapped) to column `to(first now)`.
    fn scroll_across(&mut self, view: Rect, i: usize, to: impl FnOnce(usize) -> i64) {
        if self.wrap {
            return;
        }
        let place = self.place(view, self.tabs.get(self.active).map_or(1, |t| t.panes.len()), i);
        let Some(pane) = self.tab().and_then(|t| t.panes.get_mut(i)) else { return };
        let max = pane.rows.widest.saturating_sub(place.cols) as i64;
        pane.left = to(pane.left).clamp(0, max.max(0)) as usize;
    }

    // -----| the pointer |-----

    fn press(&mut self, view: Rect, x: i32, y: i32) {
        let i = self.pane_at(view, x);
        let n = self.tabs.get(self.active).map_or(1, |t| t.panes.len());
        let place = self.place(view, n, i);
        let (wrap, row_h) = (self.wrap, self.row_h());
        let Some(t) = self.tab() else { return };
        t.active = i;
        let Some(pane) = t.panes.get_mut(i) else { return };
        let bar = bars(pane, place, wrap, row_h);
        if x >= place.area.x + place.area.w as i32 - BAR {
            if let Some((start, len)) = bar.down {
                let at = y - bar.y;
                let grab = if at >= start && at < start + len { at - start } else { len / 2 };
                self.held = Held::Thumb { pane: i, grab };
                self.drag(view, x, y);
            }
            return;
        }
        if y >= place.area.y + place.area.h as i32 - BAR {
            if let Some((start, len)) = bar.across {
                let at = x - place.x;
                let grab = if at >= start && at < start + len { at - start } else { len / 2 };
                self.held = Held::ThumbAcross { pane: i, grab };
                self.drag(view, x, y);
                return;
            }
        }
        let keep = crate::native::builtin::held().1;
        let at = self.point(view, i, x, y);
        let Some(pane) = self.tabs.get(self.active).and_then(|t| t.panes.get(i)) else { return };
        let mut term = TERMINAL_POOL[pane.slot].lock();
        let console = term.live_console().is_some();
        if !(keep && term.selection_start.is_some() && term.sel_console == console) {
            term.selection_start = Some(at);
        }
        term.selection_end = Some(at);
        term.sel_console = console;
        self.held = Held::Select { pane: i };
    }

    fn drag(&mut self, view: Rect, x: i32, y: i32) {
        self.pointer = (x, y);
        let n = self.tabs.get(self.active).map_or(1, |t| t.panes.len());
        let (wrap, row_h) = (self.wrap, self.row_h());
        match self.held {
            Held::Nothing => {}
            Held::Select { pane } => {
                let at = self.point(view, pane, x, y);
                if let Some(p) = self.tabs.get(self.active).and_then(|t| t.panes.get(pane)) {
                    TERMINAL_POOL[p.slot].lock().selection_end = Some(at);
                }
            }
            Held::Thumb { pane, grab } => {
                let place = self.place(view, n, pane);
                let Some(p) = self.tab().and_then(|t| t.panes.get_mut(pane)) else { return };
                let b = bars(p, place, wrap, row_h);
                let to = thumb_to(b.h, b.total, b.shown, y - b.y - grab);
                self.scroll(view, pane, |_, _| to);
            }
            Held::ThumbAcross { pane, grab } => {
                let place = self.place(view, n, pane);
                let Some(p) = self.tabs.get(self.active).and_then(|t| t.panes.get(pane)) else { return };
                let to = thumb_to(place.cols as i32 * self.cell, p.rows.widest, place.cols, x - place.x - grab);
                self.scroll_across(view, pane, |_| to as i64);
            }
        }
    }

    /// The place between characters nearest (x, y) in pane `i`: a line of
    /// its history and a character, or a row and column of its console.
    fn point(&mut self, view: Rect, i: usize, x: i32, y: i32) -> (usize, usize) {
        let n = self.tabs.get(self.active).map_or(1, |t| t.panes.len());
        let (place, wrap, cell, row_h) = (self.place(view, n, i), self.wrap, self.cell, self.row_h());
        let Some(pane) = self.tab().and_then(|t| t.panes.get_mut(i)) else { return (0, 0) };
        let row = ((y - place.y).div_euclid(row_h)).clamp(0, place.rows as i32 - 1) as usize;
        let col = ((x - place.x).max(0) + cell / 2) / cell;
        let term = TERMINAL_POOL[pane.slot].lock();
        if let Some(c) = term.live_console() {
            let a = c.active();
            let b = a.buf.lock();
            let (l, window_top, w, _) = b.window;
            let top = term.console_view.map_or(window_top, |v| v.min(window_top));
            return ((top + row).min(b.height.saturating_sub(1)), (l + col as usize).min(l + w).min(b.width));
        }
        let s = Shown::new(&term, pane, place, wrap);
        if term.history.is_empty() {
            return (0, 0);
        }
        let row = s.top + row;
        if row >= pane.rows.total() {
            // On the prompt, or below it: the end.
            let last = term.history.len() - 1;
            return (last, term.history[last].chars().count());
        }
        let (line, sub) = pane.rows.line_at(row);
        let (from, to) = row_chars(&term.history[line], s.width, sub);
        let text = chars(&term.history[line], from, to);
        (line, from + crate::gui::text::char_at_col(&text, col as usize + pane.left))
    }

    fn menu(&mut self, win: &Win, x: i32, y: i32) {
        use crate::gui::desktop::{ContextAction as A, ContextMenuItem, CONTEXT_MENU};
        let copy = self.slot().is_some_and(|s| TERMINAL_POOL[s].lock().sel_range().is_some());
        let item = |label: &str, action, enabled| ContextMenuItem { label: String::from(label), action, enabled };
        let items = alloc::vec![item("Copy", A::Copy, copy), item("Paste", A::Paste, true)];
        CONTEXT_MENU.lock().open(items, x, y, Some(win.id()));
    }

    // -----| painting |-----

    fn paint_pane(&mut self, r: &Renderer, i: usize, place: Place, c: &Colours, look: &Look) {
        let (cell, row_h, wrap) = (self.cell, self.row_h(), self.wrap);
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let in_front = t.active == i;
        let Some(pane) = t.panes.get_mut(i) else { return };
        let term = TERMINAL_POOL[pane.slot].lock();
        let text = |s: &str, col: usize, row: usize, colour: Color| {
            crate::gui::text::draw_cells(s, place.x + col as i32 * cell, place.y + row as i32 * row_h + row_h / 2, cell, &look.font, colour);
        };
        let fill = |col: usize, row: usize, n: usize, colour: Color| {
            r.fill_rect(Rect::new(place.x + col as i32 * cell, place.y + row as i32 * row_h, n as u32 * cell as u32, row_h as u32), colour);
        };
        let cursor = |col: usize, row: usize, under: Option<char>| {
            let (x, y) = (place.x + col as i32 * cell, place.y + row as i32 * row_h);
            if !in_front || !look.focused {
                r.stroke_rect(Rect::new(x, y, cell as u32, row_h as u32), c.dim);
            } else if term.cursor_blink {
                match look.cursor {
                    Cursor::Bar => r.fill_rect(Rect::new(x, y + 1, (cell as u32 / 5).max(2), row_h as u32 - 2), c.cursor),
                    Cursor::Underline => r.fill_rect(Rect::new(x, y + row_h - 3, cell as u32, 2), c.cursor),
                    Cursor::Block => {
                        r.fill_rect(Rect::new(x, y, cell as u32, row_h as u32), c.cursor);
                        if let Some(ch) = under {
                            let mut b = [0u8; 4];
                            text(ch.encode_utf8(&mut b), col, row, c.background);
                        }
                    }
                }
            }
        };

        if let Some(console) = term.live_console() {
            let a = console.active();
            let b = a.buf.lock();
            let (l, window_top, w, h) = b.window;
            let top = term.console_view.map_or(window_top, |v| v.min(window_top));
            let sel = term.sel_range();
            for row in 0..h.min(place.rows) {
                let y = top + row;
                if y >= b.height {
                    break;
                }
                let picked = sel.and_then(|(lo, hi)| TerminalEmulator::sel_cols(lo, hi, y, b.width)).unwrap_or((0, 0));
                let mut x = l;
                let end = (l + w).min(b.width).min(l + place.cols);
                while x < end {
                    // A run of cells that look the same.
                    let attr = b.cell(x, y).colours();
                    let on = x >= picked.0 && x < picked.1;
                    let mut run = String::new();
                    let from = x;
                    while x < end && b.cell(x, y).colours() == attr && (x >= picked.0 && x < picked.1) == on {
                        if let Some(ch) = shown_cell(&b, x, y, from, '?') {
                            run.push(ch);
                        }
                        x += 1;
                    }
                    let (mut fg, bg) = console_colours(attr);
                    let own_ground = attr & 0xF0 != 0 || attr & 0x4000 != 0;
                    if on {
                        fill(from - l, row, x - from, c.selection);
                    } else if own_ground {
                        fill(from - l, row, x - from, bg);
                    }
                    // Grey on black is "no colour": the terminal's own.
                    if attr & 0xFF == 0x07 && !own_ground {
                        fg = c.text;
                    }
                    if !run.trim_end_matches(' ').is_empty() {
                        text(&run, from - l, row, fg);
                    }
                    if attr & 0x8000 != 0 {
                        r.fill_rect(Rect::new(place.x + (from - l) as i32 * cell, place.y + (row as i32 + 1) * row_h - 2, (x - from) as u32 * cell as u32, 1), fg);
                    }
                }
            }
            let (cx, cy) = b.cursor;
            if b.cursor_visible && cx >= l && cx < l + w && cy >= top && cy < top + h {
                cursor(cx - l, cy - top, shown_cell(&b, cx, cy, l, ' ').filter(|c| *c != ' '));
            }
        } else {
            let s = Shown::new(&term, pane, place, wrap);
            let sel = term.sel_range();
            let total = pane.rows.total();
            for row in 0..place.rows {
                let at = s.top + row;
                if at >= total {
                    break;
                }
                let (line, sub) = pane.rows.line_at(at);
                let whole = &term.history[line];
                let (mut from, mut to) = row_chars(whole, s.width, sub);
                if !wrap {
                    from = crate::gui::text::char_at_col(whole, pane.left);
                    to = to.min(from + place.cols);
                }
                if let Some((a, b)) = sel.and_then(|(lo, hi)| TerminalEmulator::sel_cols(lo, hi, line, whole.chars().count())) {
                    let (a, b) = (a.max(from), b.min(to));
                    if a < b {
                        let first = crate::gui::text::cols(&chars(whole, from, a));
                        fill(first, row, crate::gui::text::cols(&chars(whole, a, b)), c.selection);
                    }
                }
                let shown = chars(whole, from, to);
                // A command as it was typed.
                // (Its prompt is "> ", or a folder before that.)
                let typed = shown.find("> ").filter(|&i| from == 0 && (i == 0 || shown.starts_with('/')));
                match typed {
                    Some(i) => {
                        text(&shown[..=i], 0, row, c.prompt);
                        text(&shown[i + 2..], crate::gui::text::cols(&shown[..i + 2]), row, c.input);
                    }
                    None => text(&shown, 0, row, c.text),
                }
            }
            // The prompt, after the last line.
            let n = s.prompt.label;
            for row in 0..s.prompt_rows {
                let Some(on) = (total + row).checked_sub(s.top).filter(|r| *r < place.rows) else { continue };
                let (from, to) = row_chars(&s.prompt.text, place.cols, row);
                if from < n {
                    text(&chars(&s.prompt.text, from, to.min(n)), 0, on, c.prompt);
                }
                let start = from.max(n);
                if start < to {
                    text(&chars(&s.prompt.text, start, to), crate::gui::text::cols(&chars(&s.prompt.text, from, start)), on, c.input);
                }
                let at = s.prompt.cursor;
                if at >= from && (at < to || (at == to && row + 1 == s.prompt_rows)) {
                    cursor(crate::gui::text::cols(&chars(&s.prompt.text, from, at)), on, s.prompt.text.chars().nth(at).filter(|c| *c != ' '));
                }
            }
        }
        drop(term);

        let b = bars(pane, place, wrap, row_h);
        let bar = |rect: Rect| r.fill_rounded(rect, c.dim, 3);
        if let Some((start, len)) = b.down {
            bar(Rect::new(place.area.x + place.area.w as i32 - BAR + 2, b.y + start, BAR as u32 - 4, len as u32));
        }
        if let Some((start, len)) = b.across {
            bar(Rect::new(place.x + start, place.area.y + place.area.h as i32 - BAR + 2, len as u32, BAR as u32 - 4));
        }
    }
}

enum Cursor {
    Bar,
    Block,
    Underline,
}

struct Look {
    font: String,
    cursor: Cursor,
    focused: bool,
}

/// The line being typed, with its label ("> ", or a password's question).
struct Prompt {
    text: String,
    /// Characters of the label, and where the cursor is in the whole.
    label: usize,
    cursor: usize,
}

impl Prompt {
    fn of(term: &TerminalEmulator) -> Prompt {
        let (label, typed) = match &term.secret {
            Some(sp) => (alloc::format!("{}: ", sp.question()), "*".repeat(term.input_buf.chars().count())),
            None => (term.prompt(), term.input_buf.clone()),
        };
        let n = label.chars().count();
        let cursor = n + term.cursor.min(typed.chars().count());
        Prompt { text: label + &typed, label: n, cursor }
    }
}

/// What of a terminal's lines (no program running) is on show.
struct Shown {
    /// The width lines wrap at (0: they don't).
    width: usize,
    /// The first row on show, and the furthest down it can be.
    top: usize,
    last_top: usize,
    prompt: Prompt,
    prompt_rows: usize,
}

impl Shown {
    fn new(term: &TerminalEmulator, pane: &mut Pane, place: Place, wrap: bool) -> Shown {
        let width = if wrap { place.cols } else { 0 };
        pane.rows.update(&term.history, width);
        pane.left = if wrap { 0 } else { pane.left.min(pane.rows.widest.saturating_sub(place.cols)) };
        let prompt = Prompt::of(term);
        // It always wraps; and one more for a cursor at a full row's end.
        let mut prompt_rows = rows_of(&prompt.text, place.cols);
        if prompt.cursor == prompt.text.chars().count() && crate::gui::text::cols(&prompt.text) == prompt_rows * place.cols {
            prompt_rows += 1;
        }
        let last_top = (pane.rows.total() + prompt_rows).saturating_sub(place.rows);
        let top = match term.scroll_anchor {
            Some(line) => {
                let line = line.min(term.history.len());
                let start = pane.rows.starts.get(line).copied().unwrap_or(0);
                let next = pane.rows.starts.get(line + 1).copied().unwrap_or(start + 1);
                (start + pane.sub).min(next - 1).min(last_top)
            }
            None => last_top,
        };
        Shown { width, top, last_top, prompt, prompt_rows }
    }
}

/// A pane's scroll bars: each thumb's start and length, where shown.
struct Bars {
    y: i32,
    h: i32,
    total: usize,
    shown: usize,
    down: Option<(i32, i32)>,
    across: Option<(i32, i32)>,
}

fn bars(pane: &mut Pane, place: Place, wrap: bool, row_h: i32) -> Bars {
    let term = TERMINAL_POOL[pane.slot].lock();
    let (total, shown, top) = match term.live_console() {
        Some(c) => {
            let a = c.active();
            let b = a.buf.lock();
            let (_, t, _, h) = b.window;
            (t + h, h, term.console_view.map_or(t, |v| v.min(t)))
        }
        None => {
            let s = Shown::new(&term, pane, place, wrap);
            (s.last_top + place.rows, place.rows, s.top)
        }
    };
    let console = term.live_console().is_some();
    let h = (place.rows as i32 * row_h).min(place.area.h as i32);
    let across = if wrap || console { None } else {
        thumb((place.area.w as i32 - PAD - BAR - 2).max(0), pane.rows.widest, place.cols, pane.left)
    };
    Bars { y: place.y, h, total, shown, down: thumb(h, total, shown, top), across }
}

/// A terminal's name on its tab: the program running in it, or the last
/// command.
fn title_of(slot: usize) -> String {
    let term = TERMINAL_POOL[slot].lock();
    let name = match term.live_console() {
        Some(c) => {
            let pid = c.pid();
            crate::sched::process::PROCESSOR.lock().find(pid).map(|p| {
                let path: &str = &p.name;
                String::from(path.rsplit(['/', '\\']).next().unwrap_or(path))
            })
        }
        None => term.commands.last().cloned(),
    };
    let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| String::from("Terminal"));
    if name.chars().count() > 18 {
        let cut: String = name.chars().take(17).collect();
        return cut + "\u{2026}";
    }
    name
}

impl Program for TerminalApp {
    fn opening(&mut self, win: &Win) {
        win.set("tabs", VValue::Array(Vec::new()));
        win.set("split", VValue::Integer(1));
        win.set("wrap", VValue::Boolean(true));
        win.set("zoom", VValue::Integer(100));
    }

    fn event(&mut self, win: &Win, ev: Event) {
        let view = win.view_rect(VIEW).unwrap_or(Rect::new(0, 0, 0, 0));
        match ev {
            Event::Emit(name, value, _) => {
                self.command(win, &name, &value);
                // The button that was clicked doesn't keep the keyboard.
                win.focus("");
            }
            // Typing goes to the terminal by itself (desktop.rs dispatch_key).
            Event::Char(ch) => {
                if let Some(s) = self.slot() {
                    let mut term = TERMINAL_POOL[s].lock();
                    if matches!(ch, '\n' | '\r') && term.says_exit() {
                        drop(term);
                        return self.close_pane();
                    }
                    term.on_key(ch);
                }
                // What a command prints starts at the left.
                if matches!(ch, '\n' | '\r') {
                    if let Some(t) = self.tab() {
                        let i = t.active;
                        t.panes[i].left = 0;
                    }
                }
            }
            Event::Key(key) => {
                let active = self.tabs.get(self.active).map_or(0, |t| t.active);
                let page = self.place(view, self.tabs.get(self.active).map_or(1, |t| t.panes.len()), active).rows.saturating_sub(1).max(1);
                match key {
                    KeyCode::PageUp => self.scroll(view, active, |top, _| top.saturating_sub(page)),
                    KeyCode::PageDown => self.scroll(view, active, |top, _| top + page),
                    key => {
                        if let Some(s) = self.slot() {
                            TERMINAL_POOL[s].lock().on_raw(key);
                        }
                    }
                }
            }
            Event::Press { x, y, .. } => {
                self.press(view, view.x + x, view.y + y);
                self.sync(win);
                win.focus("");
            }
            Event::Drag { x, y, .. } => self.drag(view, view.x + x, view.y + y),
            Event::Release { .. } => {
                if let Held::Select { pane } = self.held {
                    if let Some(p) = self.tabs.get(self.active).and_then(|t| t.panes.get(pane)) {
                        let mut term = TERMINAL_POOL[p.slot].lock();
                        if term.sel_range().is_none() {
                            term.clear_selection();
                        }
                    }
                }
                self.held = Held::Nothing;
            }
            Event::RightPress { x, y, .. } => {
                let i = self.pane_at(view, view.x + x);
                if let Some(t) = self.tab() {
                    t.active = i;
                }
                self.sync(win);
                self.menu(win, view.x + x, view.y + y);
            }
            Event::Wheel { x, by, ctrl, .. } => {
                let i = self.pane_at(view, view.x + x);
                let rows = win.option_int("scroll_rows", 3).clamp(1, 50);
                if ctrl {
                    self.set_cell(win, self.cell - by.signum());
                } else if crate::native::builtin::held().1 {
                    self.scroll_across(view, i, |left| left as i64 + by as i64 * rows * 2);
                } else {
                    self.scroll(view, i, |top, _| (top as i64 + by as i64 * rows).max(0) as usize);
                }
            }
            Event::Reloaded => {
                self.shown_tabs = VValue::None;
                self.read_options(win);
                self.sync(win);
            }
            Event::Hover { .. } | Event::Field { .. } | Event::Resized { .. } => return,
        }
        win.redraw();
    }

    fn paint(&mut self, win: &Win, _view: &str, area: Rect, palette: &crate::gui::gui_toolkit::ColorPalette) {
        let r = Renderer::new(0);
        let c = Colours::of(win, palette);
        let look = Look {
            font: match win.option("font") {
                Some(VValue::String(s)) => s,
                _ => String::new(),
            },
            cursor: match win.option("cursor") {
                Some(VValue::String(s)) if s == "block" => Cursor::Block,
                Some(VValue::String(s)) if s == "underline" => Cursor::Underline,
                _ => Cursor::Bar,
            },
            focused: DESKTOP_WM.lock().focused_id == Some(win.id()),
        };
        r.fill_rect(area, c.background);
        let n = self.tabs.get(self.active).map_or(0, |t| t.panes.len());
        for i in 0..n {
            let place = self.place(area, n, i);
            self.paint_pane(&r, i, place, &c, &look);
            if i + 1 < n {
                r.fill_rect(Rect::new(place.area.x + place.area.w as i32, area.y, 1, area.h), c.dim);
            }
            if n > 1 && self.tabs[self.active].active == i {
                r.fill_rect(Rect::new(place.area.x, area.y, place.area.w, 2), c.prompt);
            }
        }
    }

    fn tick(&mut self, win: &Win, ms: u64) -> bool {
        let mut changed = false;
        let mine: Vec<usize> = {
            let mut o = OPENED.lock();
            let mine = o.iter().filter(|(id, _)| *id == win.id()).map(|(_, s)| *s).collect();
            o.retain(|(id, _)| *id != win.id());
            mine
        };
        for slot in mine {
            self.add_tab(slot);
            changed = true;
        }
        if self.started && self.tabs.is_empty() {
            win.close();
            return false;
        }
        // A few times a second: what a program running or a script changed.
        if changed || ms.wrapping_sub(self.looked_ms) >= LOOK_MS {
            self.looked_ms = ms;
            let was = (self.wrap, self.cell);
            self.read_options(win);
            changed |= was != (self.wrap, self.cell);
            self.sync(win);
        }
        // Each terminal's grid: a console program is told when it changes.
        if let Some(view) = win.view_rect(VIEW) {
            for (n, t) in self.tabs.iter().enumerate() {
                for (i, p) in t.panes.iter().enumerate() {
                    let place = self.place(view, t.panes.len(), i);
                    let mut term = TERMINAL_POOL[p.slot].lock();
                    term.hosted = Some((place.cols, place.rows));
                    // All but the scroll bars.
                    let (a, below) = (place.area, if self.wrap { 0 } else { BAR as u32 });
                    term.text_at = (n == self.active)
                        .then(|| Rect::new(a.x, a.y, a.w.saturating_sub(BAR as u32), a.h.saturating_sub(below)));
                    if core::mem::take(&mut term.blinked) {
                        if let Some(at) = term.text_at {
                            crate::gui::damage::window_part(win.id(), crate::gui::damage::irect(at));
                        }
                    }
                }
            }
            // A selection dragged past the top or bottom scrolls on.
            if let Held::Select { pane } = self.held {
                let (x, y) = self.pointer;
                let past = if y < view.y { -1 } else if y >= view.y + view.h as i32 { 1 } else { 0 };
                if past != 0 && ms.wrapping_sub(self.scrolled_ms) >= 60 {
                    self.scrolled_ms = ms;
                    self.scroll(view, pane, |top, _| (top as i64 + past).max(0) as usize);
                    self.drag(view, x, y);
                    changed = true;
                }
            }
        }
        changed
    }

    fn shortcut(&mut self, win: &Win, key: KeyCode, letter: Option<char>, shift: bool) -> bool {
        use KeyCode as K;
        let name = match (key, letter) {
            (_, Some('t')) if shift => "new_tab",
            (_, Some('w')) if shift => "close_pane",
            (_, Some('d')) if shift => "split",
            (_, Some('n')) if shift => {
                match new_window().map(|id| (id, claim_terminal(id, Some((80, 25))))) {
                    Ok((id, Some(slot))) => OPENED.lock().push((id, slot)),
                    Ok((id, None)) => {
                        if let Some(w) = builtin::win(id) { w.close(); }
                    }
                    Err(_) => {}
                }
                return true;
            }
            (K::Tab, _) => {
                self.step_tab(if shift { -1 } else { 1 });
                "tab"
            }
            (K::OemPlus | K::NumpadAdd, _) => "zoom_in",
            (K::OemMinus | K::NumpadSubtract, _) => "zoom_out",
            (K::Key0 | K::Numpad0, _) if !shift => "zoom_reset",
            (K::PageUp, _) => {
                self.step_tab(-1);
                "tab"
            }
            (K::PageDown, _) => {
                self.step_tab(1);
                "tab"
            }
            _ => return false,
        };
        self.command(win, name, &VValue::None);
        win.redraw();
        true
    }

    fn closed(&mut self) {
        // After a sign-out the slots are empty, and may be someone else's.
        for p in self.tabs.drain(..).flat_map(|t| t.panes) {
            if TERMINAL_POOL[p.slot].lock().hosted.is_some() {
                release(p.slot);
            }
        }
    }
}
