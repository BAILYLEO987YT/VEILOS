//! The Text Editor, as Notepad works:
//!
//! - The text is a gap buffer with its line starts (text_buffer), and only
//!   what shows is drawn.
//! - Undo and redo (Ctrl+Z; Ctrl+Y or Ctrl+Shift+Z). A word typed, a run of
//!   Backspaces or of Deletes is one step; a paste, a cut, a replace, a line
//!   ending change is one. Undoing back to where the file was saved makes it
//!   unchanged again.
//! - Find and replace (Ctrl+F, Ctrl+H; F3 and Shift+F3 find again): a bar
//!   under the header, with how many there are, Match case, Replace and
//!   Replace all (one step to undo).
//! - Line numbers, and word wrap at the window's width (at a space where
//!   there is one), from the status bar. Up and Down go by the rows shown.
//! - Line ends as the file has them: a file's own (Windows CRLF or Unix
//!   LF) is what Enter and a paste put in, shown in the status bar, where a
//!   click changes the whole file to the other. The cursor never stands
//!   between a CR and its LF. A tab goes to the next stop of 4.
//!
//! The pool, opening and closing are in apps.rs.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::gui::desktop::{notify, NotifCategory, DESKTOP_WM};
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};
use crate::gui::look::{self, Kind as Button};
use crate::userland::apps::{buttons_layout_with, ScrollArea, Scrollable, BAR_W};
use crate::userland::text_buffer::TextBuffer;

const ROW_H: i32 = 16;
/// A tab goes on to the next multiple of this many columns.
const TAB_W: usize = 4;
const HEADER_H: i32 = 28;
const FIND_ROW_H: i32 = 30;
const STATUS_H: i32 = 22;

/// Word wrap and line numbers, as last chosen: a new editor starts so.
static WRAP_DEFAULT: AtomicBool = AtomicBool::new(false);
static NUMBERS_DEFAULT: AtomicBool = AtomicBool::new(true);
/// Undo steps are numbered; the one the file was saved at is remembered.
static NEXT_STEP: AtomicU64 = AtomicU64::new(1);

/// The screen column after `c`, at column `col`: a tab goes on to the next
/// stop, a CR takes no room, a wide character (CJK, an emoji) two columns,
/// a variation selector or joiner none (font::cell_width).
fn col_step(col: usize, c: char) -> usize {
    match c {
        '\t' => (col / TAB_W + 1) * TAB_W,
        '\r' => col,
        _ => col + crate::gfx::font::cell_width(c),
    }
}

/// The screen column the characters from a row's start end at.
fn editor_col(chars: impl Iterator<Item = char>) -> usize {
    chars.fold(0, col_step)
}

/// The place in `s..end` at or just before screen column `col` (counted
/// from `s`); `end` if it's shorter.
fn place_at_col(t: &TextBuffer, s: usize, end: usize, col: usize) -> usize {
    let mut q = s;
    let mut c = 0;
    for ch in t.chars(s, end) {
        let next = col_step(c, ch);
        if next > col {
            break;
        }
        c = next;
        q += 1;
    }
    q
}

/// Where the rows of line `l` start when it wraps at `cols` columns: after
/// the last space that fits, or, with none, where the row is full.
fn wrap_starts(t: &TextBuffer, l: usize, cols: usize) -> Vec<usize> {
    let (s, e) = (t.line_start(l), t.line_end(l));
    let mut starts = vec![s];
    let mut row_start = s;
    let mut col = 0;
    let mut after_space: Option<usize> = None;
    for (i, c) in (s..e).zip(t.chars(s, e)) {
        let next = col_step(col, c);
        if next > cols && i > row_start {
            let brk = match after_space {
                Some(b) if b > row_start && b <= i => b,
                _ => i,
            };
            starts.push(brk);
            row_start = brk;
            after_space = None;
            col = col_step(editor_col(t.chars(brk, i)), c);
            // The word carried over and `c` still don't fit (a tab widens
            // past the edge): `c` starts a row of its own.
            if col > cols && i > brk {
                starts.push(i);
                row_start = i;
                col = col_step(0, c);
            }
        } else {
            col = next;
        }
        if c == ' ' || c == '\t' {
            after_space = Some(i + 1);
        }
    }
    starts
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    CrLf,
    Lf,
}

impl Eol {
    fn text(self) -> &'static str {
        match self {
            Eol::CrLf => "\r\n",
            Eol::Lf => "\n",
        }
    }

    /// What `text` mostly ends its lines with; Windows' for none.
    fn of(text: &str) -> Eol {
        let crlf = text.matches("\r\n").count();
        let lf = text.matches('\n').count() - crlf;
        if lf > crlf { Eol::Lf } else { Eol::CrLf }
    }
}

// -----| undo |-----

enum Op {
    /// `text` went in at the place.
    Ins(usize, String),
    /// `text` came out from the place.
    Del(usize, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Typing,
    Backspace,
    Delete,
    Other,
}

struct Step {
    ops: Vec<Op>,
    kind: Kind,
    /// Its number (the file is unchanged when the step on top is the one it
    /// was saved at).
    id: u64,
    /// The cursor and selection before it and after it.
    before: (usize, Option<(usize, usize)>),
    after: usize,
    /// Characters it holds, for the limit.
    size: usize,
}

/// At most this many steps, holding at most this many characters.
const MAX_STEPS: usize = 500;
const MAX_UNDO_CHARS: usize = 4 << 20;

// -----| word wrap |-----

struct WrapCache {
    cols: usize,
    /// Rows each line takes.
    rows: Vec<u32>,
    /// Rows before each line (one more entry: all of them).
    before: Vec<u32>,
}

impl WrapCache {
    fn sum(&mut self) {
        self.before.clear();
        self.before.reserve(self.rows.len() + 1);
        let mut n = 0u32;
        self.before.push(0);
        for &r in &self.rows {
            n += r;
            self.before.push(n);
        }
    }
}

// -----| find |-----

struct Find {
    query: String,
    replace: String,
    /// The replace row shows (Ctrl+H).
    replacing: bool,
    /// Typing goes to the bar (its find box, or replace box), not the text.
    focus: bool,
    in_replace: bool,
    case: bool,
    /// The find box's text is selected (the bar just opened): typing
    /// replaces it, as Notepad's does.
    fresh: bool,
    /// How many times the query is in the text (None: to count again).
    count: Option<usize>,
}

/// More than this many aren't counted.
const COUNT_MAX: usize = 9999;

pub struct TextEditorState {
    pub window_id: u32,
    pub path: String,
    text: TextBuffer,
    pub cursor_pos: usize,
    pub scroll_y: usize,
    /// Character index where the selection starts (None = no selection).
    pub selection_start: Option<usize>,
    /// Character index where the selection ends (None = no selection).
    pub selection_end: Option<usize>,
    thumb_grab: Option<i32>,
    /// The path being typed into the header (Save as), while it's edited.
    pub path_edit: Option<String>,
    /// The left button went down in the text and is still held: moving the
    /// pointer extends the selection (scroll_pointer).
    pub(crate) selecting: bool,
    /// When a drag past the top or bottom of the text last scrolled a row.
    auto_scroll_ms: u64,
    /// The text has changed since it was opened or last saved: the title
    /// has a `*`, and closing asks first.
    pub modified: bool,
    /// "Save changes to X?" is showing: closing the window, or a sign-out
    /// or shutdown, asked (session_end).
    pub(crate) ask_close: bool,
    /// Close the window once a save succeeds (Save chosen in the question;
    /// a file with no path is saved as first).
    close_after_save: bool,
    /// The window is to close, but the window list was busy: paint closes it.
    close_pending: bool,
    /// How the file is written (read from it when opened; its label in the
    /// status bar switches it), so saving keeps it as it was.
    pub encoding: crate::userland::text_encoding::Encoding,
    /// The line end Enter and pastes put in.
    eol: Eol,
    undo: Vec<Step>,
    redo: Vec<Step>,
    undo_chars: usize,
    /// The next change starts a step of its own (the cursor moved since).
    new_step: bool,
    /// The step the file was saved at (0: before any).
    saved_at: u64,
    /// The encoding changed since then (not a change to the text).
    other_change: bool,
    wrap: bool,
    wrap_cache: Option<WrapCache>,
    numbers: bool,
    find: Option<Find>,
}

impl Scrollable for TextEditorState {
    fn window_id(&self) -> u32 { self.window_id }
    fn area(&self, win: Rect) -> ScrollArea {
        let y = win.y + 36 + HEADER_H + self.find_h();
        let bottom = win.y + win.h as i32 - 2 - STATUS_H;
        let h = (bottom - y).max(ROW_H) as u32;
        ScrollArea { right: win.x + win.w as i32 - 1, y, h, rows: ((h as i32 / ROW_H) as usize).max(1) }
    }
    fn total(&self) -> usize { self.total_rows() }
    fn raw_top(&self) -> usize { self.scroll_y }
    fn set_top(&mut self, top: usize, _max: usize) { self.scroll_y = top; }
    fn grab(&self) -> Option<i32> { self.thumb_grab }
    fn set_grab(&mut self, grab: Option<i32>) { self.thumb_grab = grab; }
}

impl TextEditorState {
    pub const fn new_const() -> Self {
        Self {
            window_id: 0, path: String::new(), text: TextBuffer::new(), cursor_pos: 0, scroll_y: 0,
            selection_start: None, selection_end: None, thumb_grab: None, path_edit: None, selecting: false,
            auto_scroll_ms: 0, modified: false, ask_close: false, close_after_save: false, close_pending: false,
            encoding: crate::userland::text_encoding::Encoding::Utf8,
            eol: Eol::CrLf, undo: Vec::new(), redo: Vec::new(), undo_chars: 0, new_step: true,
            saved_at: 0, other_change: false, wrap: false, wrap_cache: None, numbers: true, find: None,
        }
    }

    /// A new editor's view: word wrap and line numbers as last chosen.
    pub fn take_defaults(&mut self) {
        self.wrap = WRAP_DEFAULT.load(Ordering::Relaxed);
        self.numbers = NUMBERS_DEFAULT.load(Ordering::Relaxed);
    }

    /// A window title for `path`: the file's name (Untitled with no path),
    /// with a `*` first for unsaved changes, as in Notepad. The name comes
    /// first so the taskbar, which shortens titles, still shows it.
    pub(crate) fn title_of(path: &str, modified: bool) -> String {
        let name = match path.rsplit('/').next() {
            Some(n) if !n.is_empty() => n,
            _ => "Untitled",
        };
        alloc::format!("{}{} - Text Editor", if modified { "*" } else { "" }, name)
    }

    // -----| the text, and changing it |-----

    /// Put `text` in the editor (a file opened), the cursor at its start,
    /// nothing to undo, its line ends as they are.
    pub fn set_text(&mut self, text: &str) {
        self.eol = Eol::of(text);
        self.text = TextBuffer::from_str(text);
        self.cursor_pos = 0;
        self.scroll_y = 0;
        self.selection_start = None;
        self.selection_end = None;
        self.undo.clear();
        self.redo.clear();
        self.undo_chars = 0;
        self.saved_at = 0;
        self.other_change = false;
        self.modified = false;
        self.wrap_cache = None;
        self.find_changed();
    }

    /// The text, all of it.
    pub fn text_string(&self) -> String {
        self.text.to_string()
    }

    /// The step on top of the undo list (0: none).
    fn at_step(&self) -> u64 {
        self.undo.last().map_or(0, |s| s.id)
    }

    fn update_modified(&mut self) {
        self.modified = self.other_change || self.at_step() != self.saved_at;
    }

    /// `s` in at `pos`, the wrap kept up; not recorded.
    fn raw_insert(&mut self, pos: usize, s: &str) -> usize {
        let l = self.text.line_of(pos);
        let n = self.text.insert(pos, s);
        let added = s.chars().filter(|&c| c == '\n').count();
        self.rewrap(l, 1, 1 + added);
        self.find_changed();
        n
    }

    fn raw_remove(&mut self, lo: usize, hi: usize) {
        let (l0, l1) = (self.text.line_of(lo), self.text.line_of(hi.min(self.text.len())));
        self.text.remove(lo, hi);
        self.rewrap(l0, l1 - l0 + 1, 1);
        self.find_changed();
    }

    /// Start a change of `kind`, from the cursor and selection as they are:
    /// it joins the step before if it goes on from it (more typing where the
    /// last stopped, and so on), or begins one.
    fn begin(&mut self, kind: Kind, at: usize, word_start: bool) {
        self.redo.clear();
        let joins = !self.new_step && kind != Kind::Other && !word_start
            && self.undo.last().is_some_and(|s| s.kind == kind && s.after == at && s.id != self.saved_at);
        if !joins {
            let id = NEXT_STEP.fetch_add(1, Ordering::Relaxed);
            let before = (self.cursor_pos, self.selection());
            self.undo.push(Step { ops: Vec::new(), kind, id, before, after: self.cursor_pos, size: 0 });
            // The oldest go past the limit.
            while self.undo.len() > MAX_STEPS || (self.undo_chars > MAX_UNDO_CHARS && self.undo.len() > 1) {
                let old = self.undo.remove(0);
                self.undo_chars -= old.size;
            }
        }
        self.new_step = false;
    }

    fn record(&mut self, op: Op) {
        let n = match &op { Op::Ins(_, s) | Op::Del(_, s) => s.chars().count() };
        if let Some(step) = self.undo.last_mut() {
            step.ops.push(op);
            step.size += n;
            self.undo_chars += n;
        }
    }

    /// Put `s` in at `pos`, recorded.
    fn insert_at(&mut self, pos: usize, s: &str) -> usize {
        let n = self.raw_insert(pos, s);
        self.record(Op::Ins(pos, String::from(s)));
        n
    }

    /// Take out `lo..hi`, recorded.
    fn remove_range(&mut self, lo: usize, hi: usize) {
        let hi = hi.min(self.text.len());
        if lo >= hi {
            return;
        }
        let gone = self.text.slice(lo, hi);
        self.raw_remove(lo, hi);
        self.record(Op::Del(lo, gone));
    }

    /// The change is done: where the cursor ended, and the view follows.
    fn end(&mut self) {
        let at = self.cursor_pos;
        if let Some(step) = self.undo.last_mut() {
            step.after = at;
        }
        self.update_modified();
        self.follow_cursor();
    }

    /// Ctrl+Z.
    pub fn undo(&mut self) {
        let Some(step) = self.undo.pop() else { return };
        self.undo_chars -= step.size;
        for op in step.ops.iter().rev() {
            match op {
                Op::Ins(p, s) => {
                    let n = s.chars().count();
                    self.raw_remove(*p, p + n);
                }
                Op::Del(p, s) => {
                    self.raw_insert(*p, s);
                }
            }
        }
        let (cursor, sel) = step.before;
        self.cursor_pos = cursor.min(self.text.len());
        (self.selection_start, self.selection_end) = match sel {
            Some((a, b)) => (Some(a), Some(b)),
            None => (None, None),
        };
        self.redo.push(step);
        self.new_step = true;
        self.update_modified();
        self.follow_cursor();
    }

    /// Ctrl+Y, Ctrl+Shift+Z.
    pub fn redo(&mut self) {
        let Some(step) = self.redo.pop() else { return };
        for op in step.ops.iter() {
            match op {
                Op::Ins(p, s) => {
                    self.raw_insert(*p, s);
                }
                Op::Del(p, s) => {
                    let n = s.chars().count();
                    self.raw_remove(*p, p + n);
                }
            }
        }
        self.cursor_pos = step.after.min(self.text.len());
        self.selection_start = None;
        self.selection_end = None;
        self.undo_chars += step.size;
        self.undo.push(step);
        self.new_step = true;
        self.update_modified();
        self.follow_cursor();
    }

    /// The selection as (low, high) character indices, if there is one.
    fn selection(&self) -> Option<(usize, usize)> {
        match (self.selection_start, self.selection_end) {
            (Some(a), Some(b)) if a != b => Some((a.min(b), a.max(b))),
            _ => None,
        }
    }

    /// The selected text, if any (Ctrl+C).
    pub fn selected_text(&self) -> Option<String> {
        let (lo, hi) = self.selection()?;
        Some(self.text.slice(lo, hi))
    }

    /// Take the selected text out and return it (Ctrl+X).
    pub fn cut_selection(&mut self) -> Option<String> {
        if self.path_edit.is_some() || self.ask_close || self.find_has_keys() { return None; }
        let text = self.selected_text()?;
        self.begin(Kind::Other, self.cursor_pos, false);
        self.delete_selection();
        self.end();
        Some(text)
    }

    /// `text` with its line breaks made this file's.
    fn with_eol(&self, text: &str) -> String {
        if !text.contains('\r') && !text.contains('\n') {
            return String::from(text);
        }
        let unix = text.replace("\r\n", "\n").replace('\r', "\n");
        match self.eol {
            Eol::Lf => unix,
            Eol::CrLf => unix.replace('\n', "\r\n"),
        }
    }

    /// Put `text` in place of the selection, or at the cursor (Ctrl+V). The
    /// find bar takes it if it has the keys (its first line).
    pub fn insert_text(&mut self, text: &str) {
        if self.path_edit.is_some() || self.ask_close { return; }
        if let Some(f) = self.find.as_mut().filter(|f| f.focus) {
            let line = text.lines().next().unwrap_or("");
            if f.in_replace {
                f.replace.push_str(line);
            } else {
                if core::mem::take(&mut f.fresh) { f.query.clear(); }
                f.query.push_str(line);
                f.count = None;
            }
            return;
        }
        if text.is_empty() && self.selection().is_none() {
            return;
        }
        let text = self.with_eol(text);
        self.begin(Kind::Other, self.cursor_pos, false);
        self.delete_selection();
        let pos = self.cursor_pos.min(self.text.len());
        let n = self.insert_at(pos, &text);
        self.cursor_pos = pos + n;
        self.end();
    }

    /// Select the whole text, the cursor at its end (Ctrl+A).
    pub fn select_all(&mut self) {
        let len = self.text.len();
        self.selection_start = Some(0);
        self.selection_end = Some(len);
        self.cursor_pos = len;
        self.new_step = true;
        self.follow_cursor();
    }

    /// Where a Shift selection runs from: the end of the selection away from
    /// the cursor, or the cursor when nothing is selected.
    pub(crate) fn anchor(&self) -> usize {
        match (self.selection(), self.selection_start, self.selection_end) {
            (Some(_), Some(a), Some(b)) => if a == self.cursor_pos { b } else { a },
            _ => self.cursor_pos,
        }
    }

    /// Remove the selected text, if any (recorded in the step begun); the
    /// cursor goes where it was.
    fn delete_selection(&mut self) -> bool {
        let sel = self.selection();
        self.selection_start = None;
        self.selection_end = None;
        let Some((lo, hi)) = sel else { return false };
        let hi = hi.min(self.text.len());
        let lo = lo.min(hi);
        self.remove_range(lo, hi);
        self.cursor_pos = lo;
        true
    }

    /// Change every line end to `eol` (the status bar): one step.
    fn set_eol(&mut self, eol: Eol) {
        let all = self.text.to_string();
        let unix = all.replace("\r\n", "\n").replace('\r', "\n");
        let new = match eol { Eol::Lf => unix, Eol::CrLf => unix.replace('\n', "\r\n") };
        self.eol = eol;
        if new == all {
            return;
        }
        // The cursor stays on its line, at the same place in it.
        let line = self.text.line_of(self.cursor_pos.min(self.text.len()));
        let into = self.cursor_pos - self.text.line_start(line);
        self.begin(Kind::Other, self.cursor_pos, false);
        self.selection_start = None;
        self.selection_end = None;
        let len = self.text.len();
        self.remove_range(0, len);
        self.insert_at(0, &new);
        let l = line.min(self.text.line_count() - 1);
        self.cursor_pos = (self.text.line_start(l) + into).min(self.text.line_end(l));
        self.end();
    }

    // -----| keys |-----

    pub fn on_key(&mut self, ch: char) {
        // The question has the keyboard: Enter or S saves, N doesn't, Esc
        // cancels.
        if self.ask_close {
            match ch {
                '\n' | '\r' | 's' | 'S' => self.answer_close(0),
                'n' | 'N' => self.answer_close(1),
                '\x1b' => self.answer_close(2),
                _ => {}
            }
            return;
        }
        if let Some(edit) = self.path_edit.as_mut() {
            match ch {
                '\x08' => { edit.pop(); }
                '\x1b' => {
                    self.path_edit = None;
                    // Not closing after all: Save as was for the question.
                    if self.close_after_save {
                        self.close_after_save = false;
                        crate::gui::session_end::declined(self.window_id);
                    }
                }
                '\n' | '\r' => self.finish_save_as(),
                c if !c.is_control() => edit.push(c),
                _ => {}
            }
            return;
        }
        if self.find_has_keys() {
            self.find_key(ch);
            return;
        }
        // pc-keyboard decodes Delete as the character DEL (0x7F).
        if ch == '\x7f' {
            self.on_raw(pc_keyboard::KeyCode::Delete);
            return;
        }
        match ch {
            '\x08' => {
                // Backspace takes the selection, or the character before the
                // cursor (a CRLF line end whole).
                if self.selection().is_some() {
                    self.begin(Kind::Other, self.cursor_pos, false);
                    self.delete_selection();
                } else if self.cursor_pos > 0 && self.cursor_pos <= self.text.len() {
                    self.begin(Kind::Backspace, self.cursor_pos, false);
                    let mut from = self.cursor_pos - 1;
                    if self.text.char_at(from) == '\n' && from > 0 && self.text.char_at(from - 1) == '\r' { from -= 1; }
                    self.remove_range(from, self.cursor_pos);
                    self.cursor_pos = from;
                } else {
                    return;
                }
                self.end();
            }
            '\x1b' => {}
            c if (!c.is_control() || c == '\n' || c == '\r' || c == '\t') => {
                // Typing replaces the selection. Enter puts in the file's
                // line end. A word is a step: one starting after a space or
                // a line end begins a new one.
                let pos = self.cursor_pos.min(self.text.len());
                let word_start = !c.is_whitespace() && pos > 0 && self.text.char_at(pos - 1).is_whitespace();
                let kind = if self.selection().is_some() { Kind::Other } else { Kind::Typing };
                self.begin(kind, pos, word_start);
                self.delete_selection();
                let mut b = [0u8; 4];
                let s: &str = if c == '\r' || c == '\n' { self.eol.text() } else { c.encode_utf8(&mut b) };
                let at = self.cursor_pos.min(self.text.len());
                let n = self.insert_at(at, s);
                self.cursor_pos = at + n;
                self.end();
            }
            _ => {}
        }
    }

    /// Ctrl with a letter (main.rs passes on Z, Y, F, H and O): true if it's
    /// the editor's.
    pub fn ctrl_key(&mut self, c: char) -> bool {
        if self.ask_close || self.path_edit.is_some() {
            return false;
        }
        let shift = crate::SHIFT_HELD.load(Ordering::Relaxed);
        match c {
            'z' if shift => self.redo(),
            'z' => self.undo(),
            'y' => self.redo(),
            'f' => self.open_find(false),
            'h' => self.open_find(true),
            'o' => self.choose_open(),
            _ => return false,
        }
        true
    }

    /// Keys with no character: the arrows, Home/End, Page Up/Down, Delete
    /// and F3.
    pub fn on_raw(&mut self, key: pc_keyboard::KeyCode) {
        use pc_keyboard::KeyCode as K;
        if self.path_edit.is_some() || self.ask_close { return; }
        let shift = crate::SHIFT_HELD.load(Ordering::Relaxed);
        if key == K::F3 {
            self.find_next(!shift);
            return;
        }
        if self.find_has_keys() {
            return;
        }
        let len = self.text.len();
        let pos = self.cursor_pos.min(len);
        if key == K::Delete {
            // The selection, or the character after the cursor (a CRLF line
            // end whole).
            if self.selection().is_some() {
                self.begin(Kind::Other, pos, false);
                self.delete_selection();
            } else if pos < len {
                self.begin(Kind::Delete, pos, false);
                let to = if self.text.char_at(pos) == '\r' && self.text.get(pos + 1) == Some('\n') { pos + 2 } else { pos + 1 };
                self.remove_range(pos, to);
            } else {
                return;
            }
            self.end();
            return;
        }
        let page = {
            let id = self.window_id;
            DESKTOP_WM.try_lock()
                .and_then(|wm| wm.windows.iter().find(|w| w.id == id).map(|w| w.rect))
                .map_or(10, |rect| self.area(rect).rows.saturating_sub(1).max(1) as i64)
        };
        let t = &self.text;
        let new_pos = match key {
            K::ArrowLeft => {
                let mut p = pos.saturating_sub(1);
                if p > 0 && t.get(p) == Some('\n') && t.char_at(p - 1) == '\r' { p -= 1; }
                p
            }
            K::ArrowRight => {
                let mut p = (pos + 1).min(len);
                if t.get(pos) == Some('\r') && t.get(pos + 1) == Some('\n') { p = pos + 2; }
                p
            }
            K::ArrowUp => self.by_rows(pos, -1),
            K::ArrowDown => self.by_rows(pos, 1),
            K::Home => t.line_start(t.line_of(pos)),
            K::End => t.line_end(t.line_of(pos)),
            K::PageUp => self.by_rows(pos, -page),
            K::PageDown => self.by_rows(pos, page),
            _ => return,
        };
        let sel = self.selection();
        if shift {
            // Shift: the selection runs from where it was anchored (the end
            // away from the cursor, or the cursor itself) to the new place.
            self.selection_start = Some(self.anchor());
            self.selection_end = Some(new_pos);
        } else {
            self.selection_start = None;
            self.selection_end = None;
        }
        self.cursor_pos = match (key, sel) {
            // Without Shift, Left/Right leave a selection at its start/end.
            (K::ArrowLeft, Some((lo, _))) if !shift => lo,
            (K::ArrowRight, Some((_, hi))) if !shift => hi,
            _ => new_pos,
        };
        self.new_step = true;
        self.follow_cursor();
    }

    // -----| rows: lines as shown, wrapped or not |-----

    fn total_rows(&self) -> usize {
        match &self.wrap_cache {
            Some(c) => *c.before.last().unwrap_or(&0) as usize,
            None => self.text.line_count(),
        }
    }

    fn rows_before(&self, l: usize) -> usize {
        match &self.wrap_cache {
            Some(c) => c.before[l.min(c.before.len() - 1)] as usize,
            None => l,
        }
    }

    /// The line row `v` is in, and which of its rows it is.
    fn line_row(&self, v: usize) -> (usize, usize) {
        match &self.wrap_cache {
            Some(c) => {
                let l = c.before.partition_point(|&b| b as usize <= v).saturating_sub(1).min(self.text.line_count() - 1);
                (l, v - c.before[l] as usize)
            }
            None => (v.min(self.text.line_count() - 1), 0),
        }
    }

    /// Where each row of line `l` starts.
    fn row_starts(&self, l: usize) -> Vec<usize> {
        match &self.wrap_cache {
            Some(c) => wrap_starts(&self.text, l, c.cols),
            None => vec![self.text.line_start(l)],
        }
    }

    /// Row `k` of line `l`: from, to.
    fn row_span(&self, l: usize, starts: &[usize], k: usize) -> (usize, usize) {
        let s = starts[k.min(starts.len() - 1)];
        let e = starts.get(k + 1).copied().unwrap_or_else(|| self.text.line_end(l));
        (s, e)
    }

    /// The row the place `pos` shows on, and where that row starts.
    fn row_of(&self, pos: usize) -> (usize, usize) {
        let l = self.text.line_of(pos);
        let starts = self.row_starts(l);
        let k = starts.partition_point(|&s| s <= pos).saturating_sub(1);
        (self.rows_before(l) + k, starts[k])
    }

    /// The place `n` rows up (negative) or down from `pos`, at the same
    /// screen column if the row is long enough: past the first row, the
    /// start; past the last, the end of the last line.
    fn by_rows(&self, pos: usize, n: i64) -> usize {
        let (v, rs) = self.row_of(pos);
        let col = editor_col(self.text.chars(rs, pos));
        let to = v as i64 + n;
        if to < 0 {
            return 0;
        }
        let total = self.total_rows();
        if to as usize >= total {
            let last = self.text.line_count() - 1;
            return self.text.line_end(last);
        }
        let (l, k) = self.line_row(to as usize);
        let starts = self.row_starts(l);
        let (s, e) = self.row_span(l, &starts, k);
        place_at_col(&self.text, s, e, col)
    }

    /// Lines `first..first + old` became `first..first + new`: their rows
    /// are worked out again (the others stay).
    fn rewrap(&mut self, first: usize, old: usize, new: usize) {
        let t = &self.text;
        if let Some(c) = self.wrap_cache.as_mut() {
            let cols = c.cols;
            let rows: Vec<u32> = (first..first + new).map(|l| wrap_starts(t, l, cols).len() as u32).collect();
            let end = (first + old).min(c.rows.len());
            c.rows.splice(first.min(end)..end, rows);
            c.sum();
        }
    }

    /// Word wrap at `cols` columns (or none): every line's rows worked out
    /// again if the width changed.
    fn ensure_wrap(&mut self, cols: usize) -> bool {
        if !self.wrap {
            let had = self.wrap_cache.take().is_some();
            return had;
        }
        if self.wrap_cache.as_ref().is_some_and(|c| c.cols == cols) {
            return false;
        }
        let t = &self.text;
        let rows: Vec<u32> = (0..t.line_count()).map(|l| wrap_starts(t, l, cols).len() as u32).collect();
        let mut c = WrapCache { cols, rows, before: Vec::new() };
        c.sum();
        self.wrap_cache = Some(c);
        true
    }

    // -----| where things are |-----

    fn find_h(&self) -> i32 {
        match &self.find {
            Some(f) if f.replacing => FIND_ROW_H * 2,
            Some(_) => FIND_ROW_H,
            None => 0,
        }
    }

    /// The line-number column's width (none if they're off).
    fn gutter_w(&self) -> i32 {
        if !self.numbers {
            return 0;
        }
        let mut digits = 1;
        let mut n = self.text.line_count();
        while n >= 10 {
            n /= 10;
            digits += 1;
        }
        digits.max(2) * crate::gui::text::MONO_CELL_W + 12
    }

    /// The text's left edge.
    fn text_x(&self, win: Rect) -> i32 {
        win.x + 1 + 8 + self.gutter_w()
    }

    /// Columns of text that fit (where word wrap breaks).
    fn text_cols(&self, win: Rect) -> usize {
        let w = win.x + win.w as i32 - 1 - BAR_W - 4 - self.text_x(win);
        (w / crate::gui::text::MONO_CELL_W).max(8) as usize
    }

    fn save_rect(win: Rect) -> Rect {
        Rect::new(win.x + 1 + win.w.saturating_sub(2) as i32 - 70, win.y + 36 + 4, 60, 20)
    }

    /// The header's other buttons, Open and Save as: left of Save, if the
    /// path keeps some room.
    fn file_buttons(win: Rect) -> Option<[Rect; 2]> {
        let s = Self::save_rect(win);
        let save_as = Rect::new(s.x - 6 - 72, s.y, 72, s.h);
        let open = Rect::new(save_as.x - 6 - 60, s.y, 60, s.h);
        (open.x >= win.x + 160).then_some([open, save_as])
    }

    /// The header's path (a click starts Save as).
    pub(crate) fn header_path_rect(win: Rect) -> Rect {
        let end = Self::file_buttons(win).map_or(Self::save_rect(win).x, |b| b[0].x);
        Rect::new(win.x + 1, win.y + 36, (end - 8 - win.x - 1).max(0) as u32, HEADER_H as u32)
    }

    /// The status bar's buttons, from the right: encoding, line ends, word
    /// wrap, line numbers.
    fn status_buttons(win: Rect) -> [Rect; 4] {
        let y = win.y + win.h as i32 - 1 - STATUS_H + 2;
        let mut x = win.x + win.w as i32 - 1 - 4;
        let mut out = [Rect::new(0, 0, 0, 0); 4];
        for (i, w) in [104, 52, 52, 84].into_iter().enumerate() {
            x -= w;
            out[i] = Rect::new(x, y, w as u32, (STATUS_H - 4) as u32);
            x -= 4;
        }
        out
    }

    /// The find bar's parts: its find box, Previous, Next, Match case, the
    /// close X; then the replace box, Replace, Replace all.
    fn find_layout(win: Rect) -> [Rect; 8] {
        let y = win.y + 36 + HEADER_H;
        let left = win.x + 1 + 70;
        let right = win.x + win.w as i32 - 1 - 6;
        let close = Rect::new(right - 22, y + 5, 22, 20);
        let case = Rect::new(close.x - 6 - 36, y + 5, 36, 20);
        let next = Rect::new(case.x - 6 - 48, y + 5, 48, 20);
        let prev = Rect::new(next.x - 4 - 48, y + 5, 48, 20);
        let count_w = 90;
        let find_box = Rect::new(left, y + 5, (prev.x - 8 - count_w - left).max(40) as u32, 20);
        let y2 = y + FIND_ROW_H;
        let all = Rect::new(right - 84, y2 + 5, 84, 20);
        let rep = Rect::new(all.x - 6 - 70, y2 + 5, 70, 20);
        let rep_box = Rect::new(left, y2 + 5, find_box.w, 20);
        [find_box, prev, next, case, close, rep_box, rep, all]
    }

    /// Is (x, y) on a text box (the pointer's I-beam)?
    pub(crate) fn over_text_box(&self, win: Rect, x: i32, y: i32) -> bool {
        if self.path_edit.is_some() && Self::header_path_rect(win).contains(x, y) {
            return true;
        }
        match &self.find {
            Some(f) => {
                let l = Self::find_layout(win);
                l[0].contains(x, y) || (f.replacing && l[5].contains(x, y))
            }
            None => false,
        }
    }

    // -----| find and replace |-----

    fn find_has_keys(&self) -> bool {
        self.find.as_ref().is_some_and(|f| f.focus)
    }

    fn find_changed(&mut self) {
        if let Some(f) = self.find.as_mut() {
            f.count = None;
        }
    }

    /// Ctrl+F, Ctrl+H: the bar, with the selection to find if it's on one
    /// line.
    fn open_find(&mut self, replacing: bool) {
        let picked = self.selected_text().filter(|s| !s.is_empty() && !s.contains('\n') && s.chars().count() <= 200);
        let f = self.find.get_or_insert(Find {
            query: String::new(), replace: String::new(), replacing, focus: true,
            in_replace: false, case: false, fresh: false, count: None,
        });
        f.replacing |= replacing;
        f.focus = true;
        f.in_replace = false;
        f.fresh = true;
        if let Some(p) = picked {
            f.query = p;
            f.count = None;
        }
    }

    fn query(&self) -> Option<(Vec<char>, bool)> {
        let f = self.find.as_ref()?;
        if f.query.is_empty() {
            return None;
        }
        Some((f.query.chars().collect(), f.case))
    }

    fn same(a: char, b: char, case: bool) -> bool {
        a == b || (!case && (a.is_ascii() && b.is_ascii() && a.eq_ignore_ascii_case(&b)
            || !a.is_ascii() && a.to_lowercase().eq(b.to_lowercase())))
    }

    fn matches_at(&self, q: &[char], case: bool, p: usize) -> bool {
        p + q.len() <= self.text.len() && self.text.chars(p, p + q.len()).zip(q.iter()).all(|(a, &b)| Self::same(a, b, case))
    }

    /// The next place the query is, from `from` on (or back from it),
    /// round past the end.
    fn search(&self, q: &[char], case: bool, from: usize, forward: bool) -> Option<usize> {
        let len = self.text.len();
        if q.len() > len {
            return None;
        }
        let last = len - q.len();
        let from = from.min(last + 1);
        if forward {
            (from..=last).chain(0..from.min(last + 1)).find(|&p| self.matches_at(q, case, p))
        } else {
            (0..from.min(last + 1)).rev().chain((from.min(last + 1)..=last).rev()).find(|&p| self.matches_at(q, case, p))
        }
    }

    /// F3, Enter in the find box: select the next (or previous) one.
    fn find_next(&mut self, forward: bool) {
        let Some((q, case)) = self.query() else {
            self.open_find(false);
            return;
        };
        let (lo, hi) = self.selection().unwrap_or((self.cursor_pos, self.cursor_pos));
        let from = if forward { hi } else { lo };
        match self.search(&q, case, from, forward) {
            Some(p) => {
                if forward && p < from || !forward && p >= from {
                    notify(NotifCategory::Info, "Find", "Went round to the other end of the text");
                }
                self.selection_start = Some(p);
                self.selection_end = Some(p + q.len());
                self.cursor_pos = p + q.len();
                self.new_step = true;
                self.follow_cursor();
            }
            None => {
                let what = self.find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
                notify(NotifCategory::Info, "Find", &alloc::format!("\"{}\" isn't in the text", what));
            }
        }
    }

    /// Replace: the one selected (if it's a match), then on to the next.
    fn replace_one(&mut self) {
        let Some((q, case)) = self.query() else { return };
        let with = self.find.as_ref().map(|f| f.replace.clone()).unwrap_or_default();
        if let Some((lo, hi)) = self.selection() {
            if hi - lo == q.len() && self.matches_at(&q, case, lo) {
                self.begin(Kind::Other, self.cursor_pos, false);
                self.delete_selection();
                let n = self.insert_at(lo, &with);
                self.cursor_pos = lo + n;
                self.end();
            }
        }
        self.find_next(true);
    }

    /// Replace all: one step, from the end back (so the places found stay
    /// right).
    fn replace_all(&mut self) {
        let Some((q, case)) = self.query() else { return };
        let with = self.find.as_ref().map(|f| f.replace.clone()).unwrap_or_default();
        let mut found = Vec::new();
        let mut p = 0;
        let len = self.text.len();
        while p + q.len() <= len {
            if self.matches_at(&q, case, p) {
                found.push(p);
                p += q.len();
            } else {
                p += 1;
            }
        }
        if found.is_empty() {
            notify(NotifCategory::Info, "Replace", "Nothing to replace");
            return;
        }
        self.begin(Kind::Other, self.cursor_pos, false);
        self.selection_start = None;
        self.selection_end = None;
        for &at in found.iter().rev() {
            self.remove_range(at, at + q.len());
            self.insert_at(at, &with);
        }
        self.cursor_pos = self.cursor_pos.min(self.text.len());
        self.end();
        notify(NotifCategory::Success, "Replace", &alloc::format!("Replaced {}", found.len()));
    }

    /// A key while the find bar has them.
    fn find_key(&mut self, ch: char) {
        let shift = crate::SHIFT_HELD.load(Ordering::Relaxed);
        let Some(f) = self.find.as_mut() else { return };
        // The find box's text was selected: a character or Backspace takes
        // it all.
        let fresh = core::mem::take(&mut f.fresh) && !f.in_replace;
        if fresh && (ch == '\x08' || !ch.is_control()) {
            f.query.clear();
            f.count = None;
            if ch == '\x08' {
                return;
            }
        }
        match ch {
            '\x1b' => {
                self.find = None;
                return;
            }
            '\t' => {
                if f.replacing {
                    f.in_replace = !f.in_replace;
                }
                return;
            }
            // Ctrl+Backspace and other control characters: nothing.
            '\n' | '\r' => {
                if f.in_replace {
                    self.replace_one();
                } else {
                    self.find_next(!shift);
                }
                return;
            }
            '\x08' => {
                if f.in_replace { f.replace.pop(); } else { f.query.pop(); f.count = None; }
            }
            c if !c.is_control() => {
                if f.in_replace { f.replace.push(c); } else { f.query.push(c); f.count = None; }
            }
            _ => {}
        }
    }

    /// How many times the query is in the text (counted again after a
    /// change, up to COUNT_MAX).
    fn find_count(&mut self) -> Option<usize> {
        if let Some(n) = self.find.as_ref()?.count {
            return Some(n);
        }
        let (q, case) = self.query()?;
        let mut n = 0;
        let mut p = 0;
        let len = self.text.len();
        while p + q.len() <= len && n <= COUNT_MAX {
            if self.matches_at(&q, case, p) {
                n += 1;
                p += q.len();
            } else {
                p += 1;
            }
        }
        if let Some(f) = self.find.as_mut() {
            f.count = Some(n);
        }
        Some(n)
    }

    // -----| drawing |-----

    pub fn paint(&mut self) {
        let mut wm = DESKTOP_WM.lock();
        if self.close_pending {
            self.close_pending = false;
            wm.close_silent(self.window_id);
            return;
        }
        // The title follows the file's name and the `*` (the frame is drawn
        // before this, so the new title shows from the next frame).
        let title = Self::title_of(&self.path, self.modified);
        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == self.window_id) {
            if w.title != title {
                w.title = title;
                w.dirty = true;
            }
        }
        let Some(rect) = wm.windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect) else { return };
        drop(wm);
        let r = Renderer::new(0);
        let p = ACTIVE_THEME.lock().palette;
        let cell = crate::gui::text::MONO_CELL_W;

        // Word wrap for the width the window has now: rows worked out again
        // after a change of width, and the cursor brought back into view.
        let cols = self.text_cols(rect);
        if self.ensure_wrap(cols) {
            self.follow_cursor();
        }

        let cx = rect.x + 1;
        let cy = rect.y + 36;
        let cw = rect.w.saturating_sub(2);
        let ch = rect.h.saturating_sub(38);
        r.fill_rect(Rect::new(cx, cy, cw, ch), p.background);

        // Header: the path, Save.
        r.fill_rect(Rect::new(cx, cy, cw, HEADER_H as u32), p.surface);
        r.fill_rect(Rect::new(cx, cy + HEADER_H - 1, cw, 1), p.border);
        let save = Self::save_rect(rect);
        // draw_text centres capitals 4 below its y.
        let text_y = save.y + save.h as i32 / 2 - 4;
        let room = Self::header_path_rect(rect).w as i32 - 4;
        match &self.path_edit {
            // Typing a path: Enter saves there, Esc cancels.
            Some(edit) => r.draw_text(&r.fit_text(&alloc::format!("  Save as: {}_", edit), room), cx + 4, text_y, p.text_primary),
            None if self.path.is_empty() => r.draw_text(&r.fit_text("  Not saved yet", room), cx + 4, text_y, p.text_secondary),
            None => r.draw_text(&r.fit_text(&alloc::format!("  Path: {}", self.path), room), cx + 4, text_y, p.text_secondary),
        }
        look::button(save, "Save", Button::Main, &p);
        if let Some([open, save_as]) = Self::file_buttons(rect) {
            look::button(open, "Open", Button::Plain, &p);
            look::button(save_as, "Save as", Button::Plain, &p);
        }

        // The find bar.
        let count = if self.find.is_some() { self.find_count() } else { None };
        if let Some(f) = &self.find {
            let l = Self::find_layout(rect);
            let bar = Rect::new(cx, cy + HEADER_H, cw, self.find_h() as u32);
            r.fill_rect(bar, p.surface);
            r.fill_rect(Rect::new(cx, bar.y + bar.h as i32 - 1, cw, 1), p.border);
            let field = |b: Rect, label: &str, text: &str, active: bool, selected: bool| {
                r.draw_text(label, cx + 10, b.y + 6, p.text_secondary);
                look::field(b, active, &p);
                let shown = r.fit_text(text, b.w as i32 - 10);
                if selected && !shown.is_empty() {
                    r.fill_rect(Rect::new(b.x + 3, b.y + 3, r.text_width(&shown) as u32 + 2, b.h - 6), p.selection);
                }
                r.draw_text(&shown, b.x + 4, b.y + 6, p.text_primary);
                if active {
                    r.fill_rect(Rect::new(b.x + 4 + r.text_width(&shown), b.y + 3, 1, b.h - 6), p.cursor);
                }
            };
            field(l[0], "Find", &f.query, f.focus && !f.in_replace, f.fresh && f.focus && !f.in_replace);
            let count_text = match count {
                _ if f.query.is_empty() => String::new(),
                Some(0) => String::from("No results"),
                Some(1) => String::from("1 found"),
                Some(n) if n > COUNT_MAX => alloc::format!("{}+ found", COUNT_MAX),
                Some(n) => alloc::format!("{} found", n),
                None => String::new(),
            };
            r.draw_text(&count_text, l[0].x + l[0].w as i32 + 8, l[0].y + 6, p.text_secondary);
            let button = |b: Rect, label: &str, on: bool| look::button(b, label, Button::main(on), &p);
            button(l[1], "Prev", false);
            button(l[2], "Next", false);
            button(l[3], "Aa", f.case);
            let on = look::hovered(l[4]);
            let c = look::button_box(l[4], Button::Bare, on, &p);
            look::close_icon(l[4].x + l[4].w as i32 / 2, l[4].y + l[4].h as i32 / 2, c);
            if f.replacing {
                field(l[5], "Replace", &f.replace, f.focus && f.in_replace, false);
                button(l[6], "Replace", false);
                button(l[7], "Replace all", false);
            }
        }

        // The text: only the rows on show, each drawn as one string as far
        // as the window is wide, the line numbers beside them.
        let sel = self.selection();
        let area = self.area(rect);
        let top = self.top(area.rows);
        let x0 = self.text_x(rect);
        let gutter = self.gutter_w();
        if gutter > 0 {
            r.fill_rect(Rect::new(cx, area.y, (gutter + 4) as u32, area.h), p.surface);
        }
        let max_cols = cols + 1;
        let total = self.total_rows();
        let (mut l, mut k) = self.line_row(top);
        let mut starts = self.row_starts(l);
        for v in top..(top + area.rows).min(total) {
            if k >= starts.len() {
                l += 1;
                k = 0;
                starts = self.row_starts(l);
            }
            let t = &self.text;
            let (s, e) = self.row_span(l, &starts, k);
            let last_row = k + 1 == starts.len();
            let sy = area.y + (v - top) as i32 * ROW_H;
            if gutter > 0 && k == 0 {
                let num = alloc::format!("{}", l + 1);
                r.draw_mono(&num, cx + 4 + gutter - 8 - num.len() as i32 * cell, sy + 4, p.text_secondary);
            }
            let mut shown = String::new();
            let mut col = 0usize;
            let mut sel_cols: Option<(usize, usize)> = None;
            let mut mark = |from: usize, to: usize| {
                sel_cols = Some(match sel_cols { Some((a, _)) => (a, to), None => (from, to) });
            };
            for (i, c) in (s..e).zip(t.chars(s, e)) {
                if col >= max_cols { break; }
                let next = col_step(col, c);
                if sel.is_some_and(|(lo, hi)| i >= lo && i < hi) && next > col {
                    mark(col, next);
                }
                match c {
                    '\t' => shown.extend(core::iter::repeat(' ').take(next - col)),
                    '\r' => {}
                    c => shown.push(c),
                }
                col = next;
            }
            // A selected line break: a cell after the line.
            let le = t.line_end(l);
            if last_row && le < t.len() && col < max_cols && sel.is_some_and(|(lo, hi)| lo <= le && hi > le) {
                mark(col, col + 1);
            }
            if let Some((a, b)) = sel_cols {
                r.fill_rect(Rect::new(x0 + a as i32 * cell, sy, ((b - a) as i32 * cell) as u32, ROW_H as u32), p.selection);
            }
            r.draw_mono(&shown, x0, sy + 4, p.text_primary);
            k += 1;
        }
        // The cursor.
        let cur = self.cursor_pos.min(self.text.len());
        let (cv, crs) = self.row_of(cur);
        if cv >= top && cv < top + area.rows {
            let ccol = editor_col(self.text.chars(crs, cur));
            r.fill_rect(Rect::new(x0 + ccol as i32 * cell, area.y + (cv - top) as i32 * ROW_H, 2, 14), p.cursor);
        }
        self.draw_bar(&r, area, p.surface, p.border, p.accent);

        // The status bar: where the cursor is; encoding, line ends, word
        // wrap and line numbers to click.
        let sb = Rect::new(cx, rect.y + rect.h as i32 - 1 - STATUS_H, cw, STATUS_H as u32);
        r.fill_rect(sb, p.surface);
        r.fill_rect(Rect::new(cx, sb.y, cw, 1), p.border);
        let line = self.text.line_of(cur);
        let col = cur - self.text.line_start(line);
        let place = match self.selection() {
            Some((lo, hi)) => alloc::format!("Ln {}, Col {}   ({} selected)", line + 1, col + 1, hi - lo),
            None => alloc::format!("Ln {}, Col {}", line + 1, col + 1),
        };
        let b = Self::status_buttons(rect);
        r.draw_text(&r.fit_text(&place, b[3].x - cx - 16), cx + 10, sb.y + 7, p.text_secondary);
        let eol = if self.eol == Eol::CrLf { "CRLF" } else { "LF" };
        let labels = [self.encoding.name(), eol, "Wrap", "Numbers"];
        let on = [false, false, self.wrap, self.numbers];
        for i in 0..4 {
            look::button(b[i], labels[i], Button::main(on[i]), &p);
        }

        if self.ask_close {
            let (panel, b) = self.ask_layout(rect);
            look::panel(panel, &p);
            let inner = panel.w as i32 - 32;
            let name = Self::title_of(&self.path, false);
            let name = name.trim_end_matches(" - Text Editor");
            look::title(&alloc::format!("Save changes to {}?", name), panel.x + 16, panel.y + 14, inner, &p);
            r.draw_text(&r.fit_text("Changes you don't save are lost.", inner), panel.x + 16, panel.y + 40, p.text_secondary);
            look::button(b[0], "Save", Button::Main, &p);
            look::button(b[1], "Don't save", Button::Plain, &p);
            look::button(b[2], "Cancel", Button::Plain, &p);
        }
    }

    /// "Save changes?": its panel, over the middle of the text, and its
    /// buttons Save, Don't save, Cancel.
    fn ask_layout(&self, win: Rect) -> (Rect, [Rect; 3]) {
        let area = self.area(win);
        buttons_layout_with::<3>(|h| {
            let cw = win.w.saturating_sub(2);
            let w = cw.saturating_sub(24).clamp(200, 440);
            let x = win.x + 1 + (cw as i32 - w as i32) / 2;
            let y = area.y + ((area.h as i32 - h as i32) / 2).max(4);
            Rect::new(x, y, w, h)
        })
    }

    // -----| closing |-----

    /// Closing the window was asked for (its X, or a sign-out or shutdown):
    /// true if it can close now. With unsaved changes the question shows
    /// instead, and nothing closes until it's answered.
    pub fn may_close(&mut self) -> bool {
        if !self.modified {
            return true;
        }
        if !self.ask_close {
            self.ask_close = true;
            self.path_edit = None;
            self.close_after_save = false;
            self.selecting = false;
        }
        false
    }

    /// Is the user answering already: the question, or a path being typed
    /// to save to before closing?
    pub(crate) fn answering(&self) -> bool {
        self.ask_close || self.close_after_save
    }

    /// The question's answer: 0 Save, 1 Don't save, 2 Cancel.
    fn answer_close(&mut self, choice: usize) {
        self.ask_close = false;
        match choice {
            0 => {
                self.close_after_save = true;
                self.save();
            }
            1 => {
                self.modified = false;
                self.close_window();
            }
            _ => {
                self.close_after_save = false;
                // A sign-out or shutdown waiting on this window stops.
                crate::gui::session_end::declined(self.window_id);
            }
        }
    }

    /// Close this editor's window (it has nothing unsaved, or the user said
    /// so).
    fn close_window(&mut self) {
        self.close_after_save = false;
        let id = self.window_id;
        match DESKTOP_WM.try_lock() {
            Some(mut wm) => wm.close_silent(id),
            None => self.close_pending = true,
        }
    }

    // -----| the pointer |-----

    /// The character place nearest the point (x, y) in the text, for a
    /// window at `rect`. Above or below the text it is on the row just out
    /// of view, so a drag there selects on into it.
    fn pos_at(&self, rect: Rect, x: i32, y: i32) -> usize {
        let a = self.area(rect);
        let top = self.top(a.rows);
        let v = if y < a.y {
            top.saturating_sub(1)
        } else if y >= a.y + a.h as i32 {
            top + a.rows
        } else {
            top + ((y - a.y) / ROW_H) as usize
        };
        // Beyond the last row: the end of the text.
        if v >= self.total_rows() {
            return self.text.len();
        }
        // The column boundary nearest the pointer (half a cell rounds up).
        let cell = crate::gui::text::MONO_CELL_W;
        let dx = x - self.text_x(rect);
        let col = if dx <= 0 { 0 } else { ((dx + cell / 2) / cell) as usize };
        let (l, k) = self.line_row(v);
        let starts = self.row_starts(l);
        let (s, e) = self.row_span(l, &starts, k);
        let q = place_at_col(&self.text, s, e, col);
        // At the end of a wrapped row, the place stays on it (the next row
        // starts with the next one).
        if k + 1 < starts.len() && q == e && e > s { e - 1 } else { q }
    }

    /// The pointer moved with the left button held after a click in the
    /// text: the selection follows it, scrolling a row at a time (every
    /// 60 ms) while it is past the top or bottom. False once the button is
    /// up or nothing changed.
    pub(crate) fn drag_select(&mut self, rect: Rect, x: i32, y: i32, left: bool) -> bool {
        if !self.selecting { return false; }
        if !left {
            self.selecting = false;
            if self.selection().is_none() {
                self.selection_start = None;
                self.selection_end = None;
            }
            return false;
        }
        let a = self.area(rect);
        let now = crate::arch::time::now_ms();
        let mut scrolled = false;
        if (y < a.y || y >= a.y + a.h as i32) && now.wrapping_sub(self.auto_scroll_ms) >= 60 {
            let before = self.scroll_y;
            if y < a.y {
                self.scroll_y = self.scroll_y.saturating_sub(1);
            } else if self.scroll_y + a.rows < self.total() {
                self.scroll_y += 1;
            }
            self.auto_scroll_ms = now;
            scrolled = self.scroll_y != before;
        }
        let p = self.pos_at(rect, x, y);
        let moved = self.selection_end != Some(p);
        self.selection_end = Some(p);
        self.cursor_pos = p;
        moved || scrolled
    }

    /// Scroll so the cursor's row is in view.
    fn follow_cursor(&mut self) {
        // The view follows the cursor. Key handlers may hold the window list,
        // so with no answer from it the view stays as it is.
        let (row, _) = self.row_of(self.cursor_pos.min(self.text.len()));
        let id = self.window_id;
        if let Some(rect) = DESKTOP_WM.try_lock().and_then(|wm| wm.windows.iter().find(|w| w.id == id).map(|w| w.rect)) {
            let rows = self.area(rect).rows;
            if row < self.scroll_y { self.scroll_y = row; }
            if row >= self.scroll_y + rows { self.scroll_y = row + 1 - rows; }
        }
    }

    pub fn handle_click(&mut self, x: i32, y: i32) {
        let Some(rect) = DESKTOP_WM.lock().windows.iter().find(|w| w.id == self.window_id).map(|w| w.rect) else { return };

        // The question takes every click in the window.
        if self.ask_close {
            let (_, b) = self.ask_layout(rect);
            if let Some(i) = b.iter().position(|r| r.contains(x, y)) {
                self.answer_close(i);
            }
            return;
        }

        // The status bar.
        let sb = Self::status_buttons(rect);
        if let Some(i) = sb.iter().position(|b| b.contains(x, y)) {
            match i {
                0 => {
                    // Saved in the next encoding from now on (a change to
                    // save).
                    self.encoding = self.encoding.next();
                    self.other_change = true;
                    self.update_modified();
                }
                1 => {
                    let other = if self.eol == Eol::CrLf { Eol::Lf } else { Eol::CrLf };
                    self.set_eol(other);
                }
                2 => {
                    self.wrap = !self.wrap;
                    WRAP_DEFAULT.store(self.wrap, Ordering::Relaxed);
                    // Rows count differently now: worked out at the next
                    // drawing, which brings the cursor back into view.
                    self.wrap_cache = None;
                    self.scroll_y = 0;
                }
                _ => {
                    self.numbers = !self.numbers;
                    NUMBERS_DEFAULT.store(self.numbers, Ordering::Relaxed);
                }
            }
            return;
        }
        if y >= rect.y + rect.h as i32 - 1 - STATUS_H {
            return;
        }

        // The find bar: which part, then what it does.
        let bar_h = self.find_h();
        if let Some(f) = self.find.as_ref() {
            let l = Self::find_layout(rect);
            let bar = Rect::new(rect.x + 1, rect.y + 36 + HEADER_H, rect.w, bar_h as u32);
            if bar.contains(x, y) {
                let replacing = f.replacing;
                let part = (0..8).find(|&i| (i < 5 || replacing) && l[i].contains(x, y));
                match part {
                    Some(0) | Some(5) => {
                        if let Some(f) = self.find.as_mut() {
                            f.focus = true;
                            f.in_replace = part == Some(5);
                        }
                    }
                    Some(1) => self.find_next(false),
                    Some(2) => self.find_next(true),
                    Some(3) => {
                        if let Some(f) = self.find.as_mut() {
                            f.case = !f.case;
                            f.count = None;
                        }
                    }
                    Some(4) => self.find = None,
                    Some(6) => self.replace_one(),
                    Some(7) => self.replace_all(),
                    _ => {}
                }
                return;
            }
        }

        let save_rect = Self::save_rect(rect);
        if y >= self.area(rect).y {
            // In the text: the keys come back to it from the find bar; the
            // cursor goes where the click is and a selection starts there
            // (Shift: the selection runs on from its anchor, or from the
            // cursor, to the click).
            if let Some(f) = self.find.as_mut() {
                f.focus = false;
            }
            let p = self.pos_at(rect, x, y);
            if crate::SHIFT_HELD.load(Ordering::Relaxed) {
                self.selection_start = Some(self.anchor());
            } else {
                self.selection_start = Some(p);
            }
            self.selection_end = Some(p);
            self.cursor_pos = p;
            self.selecting = true;
            self.new_step = true;
        } else if save_rect.contains(x, y) {
            if self.path_edit.is_some() { self.finish_save_as(); } else { self.save(); }
        } else if let Some(i) = Self::file_buttons(rect).and_then(|b| b.iter().position(|b| b.contains(x, y))) {
            self.path_edit = None;
            if i == 0 { self.choose_open() } else { self.begin_save_as() }
        } else if Self::header_path_rect(rect).contains(x, y) && self.path_edit.is_none() {
            self.type_path();
        }
    }

    // -----| saving |-----

    /// Save to the file's path, or ask for one if it has none (Ctrl+S,
    /// Save). Saved, it closes if the question asked it to.
    pub fn save(&mut self) {
        if self.ask_close { return; }
        if self.path.is_empty() {
            self.begin_save_as();
            return;
        }
        // Only where the signed-in user may write (security::access).
        let saved = crate::security::access::user_may(&self.path, crate::security::access::Op::Write) && {
            crate::security::access::note_created(crate::security::access::session_uid(), &self.path);
            use crate::userland::text_encoding::{encode, Encoding};
            let content = self.text.to_string();
            let bytes = match encode(&content, self.encoding) {
                Ok(b) => b,
                // ANSI has no byte for it: rather than lose it, the file
                // is UTF-8 from now on.
                Err(c) => {
                    notify(NotifCategory::Warning, "Saved as UTF-8",
                        &alloc::format!("ANSI can't hold '{}' ({}), so the file is saved as UTF-8", c, self.path));
                    self.encoding = Encoding::Utf8;
                    Vec::from(content.as_bytes())
                }
            };
            match crate::fs::vfs::VFS.write_file(&self.path, &bytes) {
                Ok(_) => { notify(NotifCategory::Success, "Saved", &self.path); true },
                Err(_) => { notify(NotifCategory::Warning, "Not saved", &alloc::format!("Could not save {}", self.path)); false },
            }
        };
        if saved {
            // Undoing back to here leaves it unchanged; typing on starts a
            // new step.
            self.saved_at = self.at_step();
            self.other_change = false;
            self.new_step = true;
            self.update_modified();
            if self.close_after_save {
                self.close_window();
            }
        } else if self.close_after_save {
            // Not saved: the window stays, with its changes, and a sign-out
            // or shutdown waiting on it asks again.
            self.close_after_save = false;
        }
    }

    /// Open: a window to choose a file in (gui::open_with::text_chosen has
    /// what comes of it).
    fn choose_open(&mut self) {
        use crate::userland::file_picker::{ask, Want};
        let folder = self.its_folder();
        if !ask(Want::OpenText, self.window_id, &folder, "") {
            notify(NotifCategory::Info, "Open", "Open the file from the File Manager: a double click, or Open with there");
        }
    }

    /// Where its file is, or a new one would go.
    fn its_folder(&self) -> String {
        if self.path.is_empty() { crate::userland::file_picker::home_folder("Documents") } else { crate::userland::apps::parent_dir(&self.path) }
    }

    /// Nothing in it that isn't saved, and no file: another can take its
    /// place.
    pub(crate) fn is_blank(&self) -> bool {
        self.path.is_empty() && !self.modified && self.text.len() == 0 && !self.ask_close && self.path_edit.is_none()
    }

    /// Save as: a window to choose the folder and the name in, or without
    /// one, the path typed into the header.
    fn begin_save_as(&mut self) {
        use crate::userland::file_picker::{ask, Want};
        let name = self.path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("Untitled.txt");
        if !ask(Want::SaveText, self.window_id, &self.its_folder(), name) { self.type_path(); }
    }

    /// What came of it.
    pub(crate) fn save_chosen(&mut self, answer: crate::userland::file_picker::Answer) {
        use crate::userland::file_picker::Answer;
        match answer {
            Answer::File(path) => {
                // (Asked again meanwhile whether to save: this is the answer.)
                self.close_after_save |= core::mem::take(&mut self.ask_close);
                self.path_edit = None;
                self.path = path;
                self.save();
            }
            // Not closing after all.
            Answer::Cancelled => if core::mem::take(&mut self.close_after_save) {
                crate::gui::session_end::declined(self.window_id);
            },
            Answer::NoWindow => self.type_path(),
        }
    }

    /// Start typing a path into the header, from the current one (or a new
    /// file's name on the desktop).
    fn type_path(&mut self) {
        let start = if self.path.is_empty() {
            let dir = crate::gui::desktop::DESKTOP_BG.try_lock()
                .map(|bg| bg.get_desktop_dir())
                .unwrap_or_else(|| String::from("/"));
            if dir.ends_with('/') { alloc::format!("{}UNTITLED.TXT", dir) } else { alloc::format!("{}/UNTITLED.TXT", dir) }
        } else {
            self.path.clone()
        };
        self.path_edit = Some(start);
    }

    /// Enter in the header: take the typed path and save there.
    fn finish_save_as(&mut self) {
        let Some(edit) = self.path_edit.as_ref() else { return };
        let typed = String::from(edit.trim());
        if !typed.starts_with('/') || typed.ends_with('/') {
            notify(NotifCategory::Warning, "Save as", "Type a full file path, like /home/me/Documents/notes.txt");
            return;
        }
        self.path_edit = None;
        self.path = typed;
        // The title follows (paint).
        self.save();
    }
}
