//! The text of an RTF document: what a reader sees, without its formatting,
//! pictures, tables of fonts and the like. (Tested and fuzzed on Linux by
//! tools/hosttests.)

use alloc::vec::Vec;

/// Groups whose content isn't text of the document. Those that start with
/// `\*` aren't either.
const NOT_TEXT: &[&[u8]] = &[
    b"fonttbl", b"colortbl", b"stylesheet", b"info", b"pict", b"object", b"header", b"headerl", b"headerr", b"headerf", b"footer", b"footerl", b"footerr",
    b"footerf", b"footnote", b"annotation", b"fldinst", b"filetbl", b"revtbl", b"listtable", b"listoverridetable", b"rsidtbl", b"themedata", b"nonshppict",
    b"xe", b"tc", b"rxe", b"template", b"private",
];

#[derive(Clone, Copy)]
struct Group {
    /// Its text isn't shown.
    skip: bool,
    /// Hidden by `\v`.
    hidden: bool,
    /// How many characters after a `\u` stand for it in older programs.
    fallback: usize,
}

struct Reader<'a> {
    out: Vec<u16>,
    /// Bytes in the document's codepage, not decoded yet.
    bytes: Vec<u8>,
    codepage: u32,
    decode: &'a dyn Fn(u32, &[u8]) -> Vec<u16>,
    group: Group,
    /// Characters still to leave out after a `\u`.
    left_out: usize,
}

impl Reader<'_> {
    fn flush(&mut self) {
        if !self.bytes.is_empty() {
            let text = (self.decode)(self.codepage, &self.bytes);
            self.out.extend_from_slice(&text);
            self.bytes.clear();
        }
    }

    fn shown(&self) -> bool {
        !self.group.skip && !self.group.hidden
    }

    fn byte(&mut self, b: u8) {
        if self.left_out > 0 {
            self.left_out -= 1;
        } else if self.shown() && b != 0 {
            self.bytes.push(b);
        }
    }

    fn char(&mut self, c: u16) {
        if self.left_out > 0 {
            self.left_out -= 1;
        } else {
            self.unicode(c);
        }
    }

    fn unicode(&mut self, c: u16) {
        if self.shown() && c != 0 {
            self.flush();
            self.out.push(c);
        }
    }

    fn new_line(&mut self) {
        self.unicode(13);
        self.unicode(10);
    }
}

pub fn is_rtf(b: &[u8]) -> bool {
    b.starts_with(b"{\\rtf")
}

/// The document's text, lines ending in CR LF. `decode` turns bytes in a
/// codepage into UTF-16.
pub fn text(b: &[u8], decode: &dyn Fn(u32, &[u8]) -> Vec<u16>) -> Vec<u16> {
    let start = Group { skip: false, hidden: false, fallback: 1 };
    let mut r = Reader { out: Vec::new(), bytes: Vec::new(), codepage: 1252, decode, group: start, left_out: 0 };
    let mut outer: Vec<Group> = Vec::new();
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        i += 1;
        match c {
            b'{' => {
                outer.push(r.group);
                r.left_out = 0;
            }
            b'}' => {
                r.left_out = 0;
                let Some(g) = outer.pop() else { break };
                r.group = g;
                if outer.is_empty() {
                    break;
                }
            }
            b'\r' | b'\n' => {}
            b'\t' => r.char(9),
            b'\\' => {
                let Some(&k) = b.get(i) else { break };
                i += 1;
                if !k.is_ascii_alphabetic() {
                    match k {
                        b'\'' => {
                            let hex = |at: usize| b.get(at).and_then(|c| (*c as char).to_digit(16));
                            if let (Some(h), Some(l)) = (hex(i), hex(i + 1)) {
                                r.byte((h * 16 + l) as u8);
                                i += 2;
                            }
                        }
                        b'*' => r.group.skip = true,
                        b'~' => r.char(0xA0),
                        b'_' => r.char(0x2011),
                        b'\r' | b'\n' => r.new_line(),
                        b'\\' | b'{' | b'}' => r.byte(k),
                        _ => {}
                    }
                    continue;
                }
                let from = i - 1;
                while b.get(i).is_some_and(|c| c.is_ascii_alphabetic()) {
                    i += 1;
                }
                let word = &b[from..i];
                let minus = b.get(i) == Some(&b'-') && b.get(i + 1).is_some_and(|c| c.is_ascii_digit());
                i += minus as usize;
                let mut number = None;
                while let Some(d) = b.get(i).filter(|c| c.is_ascii_digit()) {
                    number = Some(number.unwrap_or(0i64).saturating_mul(10).saturating_add((d - b'0') as i64));
                    i += 1;
                }
                let number = number.map(|n| if minus { -n } else { n });
                if b.get(i) == Some(&b' ') {
                    i += 1;
                }
                match word {
                    b"par" | b"line" | b"sect" | b"page" | b"row" => r.new_line(),
                    b"tab" | b"cell" => r.char(9),
                    b"emdash" => r.char(0x2014),
                    b"endash" => r.char(0x2013),
                    b"lquote" => r.char(0x2018),
                    b"rquote" => r.char(0x2019),
                    b"ldblquote" => r.char(0x201C),
                    b"rdblquote" => r.char(0x201D),
                    b"bullet" => r.char(0x2022),
                    b"emspace" | b"enspace" | b"qmspace" => r.char(b' ' as u16),
                    b"u" => {
                        r.unicode(number.unwrap_or(0) as u16);
                        r.left_out = r.group.fallback;
                    }
                    b"uc" => r.group.fallback = number.unwrap_or(1).clamp(0, 16) as usize,
                    b"ansicpg" => r.codepage = number.filter(|n| (1..=65001).contains(n)).unwrap_or(1252) as u32,
                    b"v" => r.group.hidden = number != Some(0),
                    b"plain" => r.group.hidden = false,
                    b"bin" => i = i.saturating_add(number.unwrap_or(0).max(0) as usize),
                    _ if NOT_TEXT.contains(&word) => r.group.skip = true,
                    _ => {}
                }
            }
            _ => r.byte(c),
        }
    }
    r.flush();
    r.out
}
