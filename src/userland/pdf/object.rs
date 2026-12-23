//! PDF objects, and the parser for them: files, object streams and content
//! streams all use it.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::limits::{Error, Fuel, Grow, Result};

/// How deep arrays and dictionaries may nest.
const MAX_DEPTH: u32 = 48;

#[derive(Clone, Debug)]
pub enum Obj {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Str(Arc<[u8]>),
    Name(Arc<[u8]>),
    Array(Arc<Vec<Obj>>),
    Dict(Arc<Dict>),
    Stream(Arc<Stream>),
    Ref(u32, u16),
}

/// Where a stream's bytes are.
#[derive(Clone, Debug)]
pub enum Body {
    /// In the file, still encrypted if the file is.
    File { start: usize, len: usize },
    /// An inline image's.
    Inline(Arc<[u8]>),
}

#[derive(Clone, Debug)]
pub struct Stream {
    pub dict: Arc<Dict>,
    pub body: Body,
    /// The object it is: what its encryption key is made from.
    pub num: u32,
    pub gen_: u16,
}

/// Keys are sorted; of repeated ones the last is kept.
#[derive(Clone, Debug, Default)]
pub struct Dict {
    items: Vec<(Arc<[u8]>, Obj)>,
}

static NULL: Obj = Obj::Null;

impl Dict {
    pub fn new(mut items: Vec<(Arc<[u8]>, Obj)>) -> Dict {
        // Stable, so the last of the same keys stays last.
        items.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out = 0;
        for i in 0..items.len() {
            if i + 1 < items.len() && items[i].0 == items[i + 1].0 {
                continue;
            }
            items.swap(out, i);
            out += 1;
        }
        items.truncate(out);
        Dict { items }
    }

    /// The value as written (maybe a reference); Null if there's none.
    pub fn get(&self, key: &[u8]) -> &Obj {
        match self.items.binary_search_by(|(k, _)| (**k).cmp(key)) {
            Ok(i) => &self.items[i].1,
            Err(_) => &NULL,
        }
    }

    /// `get`, by either of two names (an inline image's short and long).
    pub fn get2(&self, key: &[u8], other: &[u8]) -> &Obj {
        match self.get(key) {
            Obj::Null => self.get(other),
            v => v,
        }
    }

    pub fn has(&self, key: &[u8]) -> bool {
        !matches!(self.get(key), Obj::Null)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &Obj)> {
        self.items.iter().map(|(k, v)| (&**k, v))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

impl Obj {
    pub fn is_null(&self) -> bool {
        matches!(self, Obj::Null)
    }

    pub fn num(&self) -> Option<f64> {
        match self {
            Obj::Int(i) => Some(*i as f64),
            Obj::Real(r) => Some(*r),
            _ => None,
        }
    }

    pub fn int(&self) -> Option<i64> {
        match self {
            Obj::Int(i) => Some(*i),
            Obj::Real(r) => Some(*r as i64),
            _ => None,
        }
    }

    pub fn name(&self) -> Option<&[u8]> {
        match self {
            Obj::Name(n) => Some(n),
            _ => None,
        }
    }

    pub fn is_name(&self, n: &[u8]) -> bool {
        self.name() == Some(n)
    }

    pub fn string(&self) -> Option<&[u8]> {
        match self {
            Obj::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn array(&self) -> Option<&[Obj]> {
        match self {
            Obj::Array(a) => Some(a),
            _ => None,
        }
    }

    /// A dictionary, or a stream's.
    pub fn dict(&self) -> Option<&Arc<Dict>> {
        match self {
            Obj::Dict(d) => Some(d),
            Obj::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }
}

pub fn is_space(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

pub fn is_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

pub fn is_regular(b: u8) -> bool {
    !is_space(b) && !is_delim(b)
}

pub fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// What the parser met: an object, or a word that isn't one (an operator,
/// `obj`, `R`, a stray bracket).
pub enum Item<'a> {
    Obj(Obj),
    Word(&'a [u8]),
    End,
}

pub struct Parser<'a> {
    pub data: &'a [u8],
    pub pos: usize,
    fuel: &'a Fuel,
    /// `12 0 R` is a reference (not in a content stream).
    refs: bool,
    /// Objects read: their many small allocations are asked for in bulk.
    count: u32,
}

/// How many objects between asking for memory, and the most they can take.
const COUNT_EVERY: u32 = 4096;
const OBJ_BYTES: usize = 200;

impl<'a> Parser<'a> {
    pub fn new(data: &'a [u8], pos: usize, fuel: &'a Fuel) -> Parser<'a> {
        Parser { data, pos: pos.min(data.len()), fuel, refs: true, count: 0 }
    }

    pub fn content(data: &'a [u8], fuel: &'a Fuel) -> Parser<'a> {
        Parser { data, pos: 0, fuel, refs: false, count: 0 }
    }

    pub fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// Past white space and comments.
    pub fn skip_space(&mut self) {
        while let Some(b) = self.peek() {
            if is_space(b) {
                self.pos += 1;
            } else if b == b'%' {
                while self.peek().is_some_and(|b| b != b'\r' && b != b'\n') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    /// A run of regular characters.
    pub fn word(&mut self) -> &'a [u8] {
        let start = self.pos;
        while self.peek().is_some_and(is_regular) {
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    /// An unsigned whole number, if one is next.
    pub fn uint(&mut self) -> Option<u64> {
        self.skip_space();
        let start = self.pos;
        let mut v = 0u64;
        while let Some(b @ b'0'..=b'9') = self.peek() {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u64);
            self.pos += 1;
        }
        (self.pos > start).then_some(v)
    }

    /// The word `w`, if it's next.
    pub fn accept(&mut self, w: &[u8]) -> bool {
        self.skip_space();
        let at = self.pos;
        if self.word() == w {
            return true;
        }
        self.pos = at;
        false
    }

    /// The next object; Null for something that isn't one.
    pub fn object(&mut self) -> Result<Obj> {
        match self.item()? {
            Item::Obj(o) => Ok(o),
            _ => Ok(Obj::Null),
        }
    }

    pub fn item(&mut self) -> Result<Item<'a>> {
        self.item_at(0)
    }

    fn item_at(&mut self, depth: u32) -> Result<Item<'a>> {
        self.fuel.burn(1)?;
        self.count += 1;
        if self.count == COUNT_EVERY {
            self.count = 0;
            if !super::limits::may_take(COUNT_EVERY as usize * OBJ_BYTES) {
                return Err(Error::Memory);
            }
        }
        let before = self.pos;
        self.skip_space();
        self.fuel.burn((self.pos - before) / 16)?;
        let Some(b) = self.peek() else { return Ok(Item::End) };
        match b {
            b'0'..=b'9' | b'+' | b'-' | b'.' => self.number(),
            b'/' => {
                self.pos += 1;
                Ok(Item::Obj(Obj::Name(self.name_body()?)))
            }
            b'(' => {
                self.pos += 1;
                Ok(Item::Obj(Obj::Str(self.string_body()?)))
            }
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                Ok(Item::Obj(Obj::Dict(Arc::new(self.dict_body(depth)?))))
            }
            b'<' => {
                self.pos += 1;
                Ok(Item::Obj(Obj::Str(self.hex_body()?)))
            }
            b'[' => {
                self.pos += 1;
                if depth >= MAX_DEPTH {
                    return Err(Error::Damaged);
                }
                let mut v = Vec::new();
                loop {
                    match self.item_at(depth + 1)? {
                        Item::Obj(o) => v.add(o)?,
                        Item::Word(b"]") | Item::End => break,
                        // Something else ended first.
                        Item::Word(b">>" | b"endobj" | b"stream") => break,
                        Item::Word(_) => {}
                    }
                }
                Ok(Item::Obj(Obj::Array(Arc::new(v))))
            }
            b'>' if self.data.get(self.pos + 1) == Some(&b'>') => {
                self.pos += 2;
                Ok(Item::Word(b">>"))
            }
            b']' | b'>' | b')' | b'{' | b'}' => {
                self.pos += 1;
                Ok(Item::Word(&self.data[self.pos - 1..self.pos]))
            }
            _ => {
                let w = self.word();
                self.fuel.burn(w.len() / 16)?;
                Ok(match w {
                    b"true" => Item::Obj(Obj::Bool(true)),
                    b"false" => Item::Obj(Obj::Bool(false)),
                    b"null" => Item::Obj(Obj::Null),
                    w => Item::Word(w),
                })
            }
        }
    }

    fn number(&mut self) -> Result<Item<'a>> {
        let start = self.pos;
        let mut neg = false;
        // Some writers put more than one sign: the first counts.
        while let Some(b @ (b'+' | b'-')) = self.peek() {
            neg |= b == b'-' && self.pos == start;
            self.pos += 1;
        }
        let mut whole = 0i64;
        let mut real = 0.0f64;
        let mut digits = 0;
        while let Some(b @ b'0'..=b'9') = self.peek() {
            let d = (b - b'0') as i64;
            if digits < 18 {
                whole = whole * 10 + d;
            } else {
                if digits == 18 {
                    real = whole as f64;
                }
                real = real * 10.0 + d as f64;
            }
            digits += 1;
            self.pos += 1;
        }
        let big = digits > 18;
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let (mut frac, mut scale, mut n) = (0i64, 1.0f64, 0);
            loop {
                match self.peek() {
                    Some(b @ b'0'..=b'9') => {
                        if n < 15 {
                            frac = frac * 10 + (b - b'0') as i64;
                            scale *= 10.0;
                            n += 1;
                        }
                        self.pos += 1;
                    }
                    // "0.-5": seen in the wild, read as 0.
                    Some(b'-') => {
                        self.pos += 1;
                        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                            self.pos += 1;
                        }
                        break;
                    }
                    _ => break,
                }
            }
            if self.pos == start + 1 && !self.peek().is_some_and(is_regular) {
                // A lone ".": nothing.
                return Ok(Item::Obj(Obj::Int(0)));
            }
            let v = (if big { real } else { whole as f64 }) + frac as f64 / scale;
            return Ok(Item::Obj(Obj::Real(if neg { -v } else { v })));
        }
        if digits == 0 {
            // Signs with no number: a word such as "-".
            let w = self.word();
            if self.pos == start {
                self.pos += 1;
            }
            let _ = w;
            return Ok(Item::Obj(Obj::Int(0)));
        }
        if big {
            return Ok(Item::Obj(Obj::Real(if neg { -real } else { real })));
        }
        if self.refs && !neg && digits <= 10 {
            // A reference: "12 0 R".
            let at = self.pos;
            if self.peek().is_some_and(is_space) {
                if let Some(g) = self.uint() {
                    if g <= 65535 && self.peek().is_some_and(is_space) {
                        self.skip_space();
                        if self.peek() == Some(b'R') && !self.data.get(self.pos + 1).copied().is_some_and(is_regular) {
                            self.pos += 1;
                            return Ok(Item::Obj(match u32::try_from(whole) {
                                Ok(n) => Obj::Ref(n, g as u16),
                                Err(_) => Obj::Null,
                            }));
                        }
                    }
                }
            }
            self.pos = at;
        }
        Ok(Item::Obj(Obj::Int(if neg { -whole } else { whole })))
    }

    fn name_body(&mut self) -> Result<Arc<[u8]>> {
        let raw = self.word();
        self.fuel.burn(raw.len() / 16)?;
        if !raw.contains(&b'#') {
            return Ok(Arc::from(raw));
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'#' && i + 2 < raw.len() {
                if let (Some(h), Some(l)) = (hex_digit(raw[i + 1]), hex_digit(raw[i + 2])) {
                    out.add(h << 4 | l)?;
                    i += 3;
                    continue;
                }
            }
            out.add(raw[i])?;
            i += 1;
        }
        Ok(Arc::from(out))
    }

    fn string_body(&mut self) -> Result<Arc<[u8]>> {
        let mut out = Vec::new();
        let mut open = 1u32;
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'(' => open += 1,
                b')' => {
                    open -= 1;
                    if open == 0 {
                        break;
                    }
                }
                b'\\' => {
                    let Some(e) = self.peek() else { break };
                    self.pos += 1;
                    let c = match e {
                        b'n' => 10,
                        b'r' => 13,
                        b't' => 9,
                        b'b' => 8,
                        b'f' => 12,
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                let Some(d @ b'0'..=b'7') = self.peek() else { break };
                                v = v * 8 + (d - b'0') as u32;
                                self.pos += 1;
                            }
                            v as u8
                        }
                        // A line continued.
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.pos += 1;
                            }
                            continue;
                        }
                        b'\n' => continue,
                        c => c,
                    };
                    out.add(c)?;
                    continue;
                }
                _ => {}
            }
            out.add(b)?;
        }
        self.fuel.burn(out.len() / 16)?;
        Ok(Arc::from(out))
    }

    fn hex_body(&mut self) -> Result<Arc<[u8]>> {
        let mut out = Vec::new();
        let mut high = None;
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'>' {
                break;
            }
            let Some(d) = hex_digit(b) else { continue };
            match high.take() {
                None => high = Some(d),
                Some(h) => out.add(h << 4 | d)?,
            }
        }
        if let Some(h) = high {
            out.add(h << 4)?;
        }
        self.fuel.burn(out.len() / 8)?;
        Ok(Arc::from(out))
    }

    fn dict_body(&mut self, depth: u32) -> Result<Dict> {
        if depth >= MAX_DEPTH {
            return Err(Error::Damaged);
        }
        let mut items = Vec::new();
        loop {
            match self.item_at(depth + 1)? {
                Item::Obj(Obj::Name(key)) => {
                    let at = self.pos;
                    match self.item_at(depth + 1)? {
                        Item::Obj(v) => items.add((key, v))?,
                        Item::Word(b">>") | Item::End => break,
                        // No value: what's there is read again below.
                        Item::Word(b"endobj" | b"stream") => {
                            self.pos = at;
                            break;
                        }
                        Item::Word(_) => {}
                    }
                }
                // A value with no key.
                Item::Obj(_) => {}
                Item::Word(b">>") | Item::End => break,
                Item::Word(b"endobj" | b"stream") => {
                    // The ">>" is missing.
                    self.pos = self.pos.saturating_sub(6);
                    break;
                }
                Item::Word(_) => {}
            }
        }
        // Sorting.
        self.fuel.burn(items.len())?;
        Ok(Dict::new(items))
    }
}
