//! The Text Editor's text: a gap buffer of characters, and where each line
//! starts.
//!
//! Typing and deleting happen at one place at a time, so the text is kept
//! with a gap at that place: a character typed goes into the gap, one
//! deleted widens it, and only moving to another place moves characters
//! (those between the two). The line starts are kept as the text changes
//! (the ones after a change move by its length; new lines are added, joined
//! ones taken out), so the line a place is on, where a line starts and how
//! many there are cost a search or a lookup, not a pass over the text.
//!
//! Places are character indices, as the editor counts them (selections,
//! the cursor).

use alloc::string::String;
use alloc::vec::Vec;

pub struct TextBuffer {
    buf: Vec<char>,
    /// The gap: buf[gap..gap_end] holds nothing.
    gap: usize,
    gap_end: usize,
    /// Where each line starts: 0, and the place after each '\n'. Empty
    /// stands for [0] (an empty text, before any change).
    lines: Vec<usize>,
}

/// Room left in the gap when it is made again (characters).
const MIN_GAP: usize = 256;

impl TextBuffer {
    pub const fn new() -> Self {
        TextBuffer { buf: Vec::new(), gap: 0, gap_end: 0, lines: Vec::new() }
    }

    pub fn from_str(text: &str) -> Self {
        let mut t = TextBuffer::new();
        t.insert(0, text);
        t
    }

    /// How many characters.
    pub fn len(&self) -> usize {
        self.buf.len() - (self.gap_end - self.gap)
    }

    fn gap_len(&self) -> usize {
        self.gap_end - self.gap
    }

    /// The character at `i` (< len).
    pub fn char_at(&self, i: usize) -> char {
        if i < self.gap { self.buf[i] } else { self.buf[i + self.gap_len()] }
    }

    pub fn get(&self, i: usize) -> Option<char> {
        (i < self.len()).then(|| self.char_at(i))
    }

    /// The characters from `lo` to `hi` (clamped to the text).
    pub fn chars(&self, lo: usize, hi: usize) -> impl Iterator<Item = char> + '_ {
        let hi = hi.min(self.len());
        let lo = lo.min(hi);
        let (a, b) = (&self.buf[..self.gap], &self.buf[self.gap_end..]);
        let first = &a[lo.min(a.len())..hi.min(a.len())];
        let second = &b[lo.saturating_sub(a.len())..hi.saturating_sub(a.len())];
        first.iter().chain(second.iter()).copied()
    }

    pub fn slice(&self, lo: usize, hi: usize) -> String {
        self.chars(lo, hi).collect()
    }

    pub fn to_string(&self) -> String {
        self.chars(0, self.len()).collect()
    }

    /// Put the gap at `pos`, at least `room` characters wide.
    fn gap_at(&mut self, pos: usize, room: usize) {
        if self.gap_len() < room {
            // A new array: the text with a gap at `pos` (room, and as much
            // again as the text, so typing on doesn't make it again soon).
            let len = self.len();
            let gap = room + (len / 2).max(MIN_GAP);
            let mut buf: Vec<char> = Vec::with_capacity(len + gap);
            buf.extend(self.chars(0, pos));
            buf.extend(core::iter::repeat('\0').take(gap));
            buf.extend(self.chars(pos, len));
            self.buf = buf;
            self.gap = pos;
            self.gap_end = pos + gap;
            return;
        }
        if pos < self.gap {
            // The characters between move to the gap's far side.
            let n = self.gap - pos;
            self.buf.copy_within(pos..self.gap, self.gap_end - n);
            self.gap = pos;
            self.gap_end -= n;
        } else if pos > self.gap {
            let n = pos - self.gap;
            self.buf.copy_within(self.gap_end..self.gap_end + n, self.gap);
            self.gap += n;
            self.gap_end += n;
        }
    }

    /// Put `text` at `pos` (clamped); how many characters went in.
    pub fn insert(&mut self, pos: usize, text: &str) -> usize {
        let pos = pos.min(self.len());
        let n = text.chars().count();
        if n == 0 {
            return 0;
        }
        self.gap_at(pos, n);
        let mut new_lines: Vec<usize> = Vec::new();
        for (k, c) in text.chars().enumerate() {
            self.buf[self.gap + k] = c;
            if c == '\n' {
                new_lines.push(pos + k + 1);
            }
        }
        self.gap += n;
        // The lines after this place move on; the new ones go after the
        // line it's on.
        if self.lines.is_empty() {
            self.lines.push(0);
        }
        let line = self.line_of_starts(pos);
        for s in self.lines[line + 1..].iter_mut() {
            *s += n;
        }
        if !new_lines.is_empty() {
            self.lines.splice(line + 1..line + 1, new_lines);
        }
        n
    }

    /// Take out the characters from `lo` to `hi` (clamped).
    pub fn remove(&mut self, lo: usize, hi: usize) {
        let hi = hi.min(self.len());
        let lo = lo.min(hi);
        if lo == hi {
            return;
        }
        self.gap_at(lo, 0);
        self.gap_end += hi - lo;
        if self.lines.is_empty() {
            self.lines.push(0);
        }
        // Lines that started inside what went are joined to the one before;
        // the ones after move back.
        let n = hi - lo;
        let first = self.lines.partition_point(|&s| s <= lo);
        let last = self.lines.partition_point(|&s| s <= hi);
        self.lines.drain(first..last);
        for s in self.lines[first..].iter_mut() {
            *s -= n;
        }
    }

    fn line_of_starts(&self, pos: usize) -> usize {
        self.lines.partition_point(|&s| s <= pos).saturating_sub(1)
    }

    pub fn line_count(&self) -> usize {
        self.lines.len().max(1)
    }

    /// Where line `l` starts (the last line's start past the end).
    pub fn line_start(&self, l: usize) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        self.lines[l.min(self.lines.len() - 1)]
    }

    /// Where line `l` ends: at its '\n' (or the end of the text), and before
    /// a '\r' just ahead of that (a CRLF line end is one place).
    pub fn line_end(&self, l: usize) -> usize {
        let mut e = if l + 1 < self.lines.len() { self.lines[l + 1] - 1 } else { self.len() };
        let s = self.line_start(l);
        if e > s && self.char_at(e - 1) == '\r' {
            e -= 1;
        }
        e
    }

    /// The line the place `pos` is on.
    pub fn line_of(&self, pos: usize) -> usize {
        if self.lines.is_empty() { 0 } else { self.line_of_starts(pos) }
    }
}
