//! CMaps: how a string's bytes become character codes, CIDs, and Unicode.

use alloc::string::String;
use alloc::vec::Vec;

use super::limits::{Error, Fuel, Grow, Result};
use super::object::{Item, Obj, Parser};

/// Ranges a CMap may have.
const MAX_RANGES: usize = 200_000;

#[derive(Clone, Copy, Debug)]
struct Range {
    lo: u32,
    hi: u32,
    to: u32,
}

#[derive(Default, Debug)]
pub struct CMap {
    /// Code lengths: (bytes, lowest, highest).
    spaces: Vec<(u8, u32, u32)>,
    /// Codes to CIDs, sorted.
    cids: Vec<Range>,
    /// Codes to a character, sorted.
    chars: Vec<Range>,
    /// Codes to more than one (ligatures).
    strings: Vec<(u32, String)>,
    /// Every two bytes are a CID.
    identity: bool,
    /// The codes are UTF-16: no CIDs are known, but the text is.
    pub unicode: bool,
    pub vertical: bool,
}

/// A code string as a number, and its length.
fn code(s: &[u8]) -> u32 {
    s.iter().take(4).fold(0, |v, &b| v << 8 | b as u32)
}

fn utf16(s: &[u8]) -> String {
    char::decode_utf16(s.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]))).filter_map(|r| r.ok()).collect()
}

impl CMap {
    pub fn identity(vertical: bool) -> CMap {
        CMap { identity: true, vertical, ..Default::default() }
    }

    /// One of the CMaps every reader has, by name. The Chinese, Japanese
    /// and Korean ones need tables that aren't here, except those whose
    /// codes are Unicode.
    pub fn named(name: &[u8]) -> Option<CMap> {
        let vertical = name.ends_with(b"V");
        if name.starts_with(b"Identity") {
            return Some(CMap::identity(vertical));
        }
        let has = |s: &[u8]| name.windows(s.len()).any(|w| w == s);
        if name.starts_with(b"Uni") && (has(b"UCS2") || has(b"UTF16")) {
            return Some(CMap { identity: true, unicode: true, vertical, ..Default::default() });
        }
        None
    }

    /// Read an embedded CMap (a font's Encoding or ToUnicode).
    pub fn parse(data: &[u8], fuel: &Fuel) -> Result<CMap> {
        let mut m = CMap::default();
        let mut p = Parser::content(data, fuel);
        // Operands since the last operator.
        let mut args: Vec<Obj> = Vec::new();
        loop {
            let item = match p.item() {
                Ok(i) => i,
                Err(Error::Damaged) => break,
                Err(e) => return Err(e),
            };
            match item {
                Item::End => break,
                Item::Obj(o) => {
                    // "/WMode 1 def"
                    if let (Some(Obj::Name(n)), Obj::Int(v)) = (args.last(), &o) {
                        if &**n == b"WMode" {
                            m.vertical = *v == 1;
                        }
                    }
                    args.add(o)?;
                }
                Item::Word(w) => {
                    match w {
                        b"endcodespacerange" => {
                            for c in args.chunks_exact(2) {
                                if let (Some(lo), Some(hi)) = (c[0].string(), c[1].string()) {
                                    if (1..=4).contains(&lo.len()) && m.spaces.len() < 256 {
                                        m.spaces.push((lo.len() as u8, code(lo), code(hi)));
                                    }
                                }
                            }
                        }
                        b"endcidrange" => {
                            for c in args.chunks_exact(3) {
                                if let (Some(lo), Some(hi), Some(to)) = (c[0].string(), c[1].string(), c[2].int()) {
                                    m.cids.add(Range { lo: code(lo), hi: code(hi), to: to as u32 })?;
                                }
                            }
                        }
                        b"endcidchar" => {
                            for c in args.chunks_exact(2) {
                                if let (Some(at), Some(to)) = (c[0].string(), c[1].int()) {
                                    m.cids.add(Range { lo: code(at), hi: code(at), to: to as u32 })?;
                                }
                            }
                        }
                        b"endbfchar" => {
                            for c in args.chunks_exact(2) {
                                if let (Some(at), Some(to)) = (c[0].string(), c[1].string()) {
                                    m.to_text(code(at), code(at), to)?;
                                }
                            }
                        }
                        b"endbfrange" => {
                            for c in args.chunks_exact(3) {
                                let (Some(lo), Some(hi)) = (c[0].string(), c[1].string()) else { continue };
                                let (lo, hi) = (code(lo), code(hi));
                                match &c[2] {
                                    Obj::Str(to) => m.to_text(lo, hi, to)?,
                                    Obj::Array(a) => {
                                        for (i, o) in a.iter().enumerate() {
                                            let at = lo.saturating_add(i as u32);
                                            if let (Some(to), true) = (o.string(), at <= hi) {
                                                m.to_text(at, at, to)?;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        b"usecmap" => {
                            if let Some(base) = args.last().and_then(|o| o.name()).and_then(CMap::named) {
                                m.identity |= base.identity;
                                m.unicode |= base.unicode;
                            }
                        }
                        _ => {}
                    }
                    args.clear();
                    if m.cids.len() + m.chars.len() + m.strings.len() > MAX_RANGES {
                        break;
                    }
                }
            }
        }
        fuel.burn((m.cids.len() + m.chars.len() + m.strings.len()) * 4)?;
        m.cids.sort_by_key(|r| r.lo);
        m.chars.sort_by_key(|r| r.lo);
        m.strings.sort_by_key(|s| s.0);
        Ok(m)
    }

    fn to_text(&mut self, lo: u32, hi: u32, to: &[u8]) -> Result<()> {
        // One byte: seen in the wild, as Latin-1.
        let s = if to.len() == 1 { String::from(to[0] as char) } else { utf16(to) };
        let mut cs = s.chars();
        match (cs.next(), cs.next()) {
            (Some(c), None) => self.chars.add(Range { lo, hi, to: c as u32 }),
            (Some(_), Some(_)) => {
                // The last character counts up along a range.
                for i in 0..=(hi.saturating_sub(lo)).min(255) {
                    let mut t: Vec<char> = s.chars().collect();
                    if let Some(l) = t.last_mut() {
                        *l = char::from_u32(*l as u32 + i).unwrap_or(*l);
                    }
                    self.strings.add((lo.saturating_add(i), t.into_iter().collect()))?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The next code of `s`, and how many bytes it has.
    pub fn next_code(&self, s: &[u8]) -> (u32, usize) {
        if self.spaces.is_empty() {
            let n = s.len().min(2);
            return (code(&s[..n]), n.max(1));
        }
        for n in 1..=s.len().min(4) {
            let c = code(&s[..n]);
            let fits = self.spaces.iter().any(|&(len, lo, hi)| {
                // Each byte is in its own range.
                len as usize == n && (0..n).all(|i| {
                    let b = |v: u32| v >> (8 * i) & 255;
                    (b(lo)..=b(hi)).contains(&b(c))
                })
            });
            if fits {
                return (c, n);
            }
        }
        // None: skip as many bytes as the shortest code has.
        let n = self.spaces.iter().map(|s| s.0 as usize).min().unwrap_or(1).min(s.len()).max(1);
        (code(&s[..n.min(s.len())]), n)
    }

    pub fn cid(&self, code: u32) -> u32 {
        match lookup(&self.cids, code) {
            Some(v) => v,
            None if self.identity => code,
            None => 0,
        }
    }

    /// The text for `code`.
    pub fn text(&self, code: u32) -> Option<Text<'_>> {
        if let Ok(i) = self.strings.binary_search_by_key(&code, |s| s.0) {
            return Some(Text::Many(&self.strings[i].1));
        }
        lookup(&self.chars, code).and_then(char::from_u32).map(Text::One)
    }

    pub fn has_text(&self) -> bool {
        !self.chars.is_empty() || !self.strings.is_empty()
    }
}

pub enum Text<'a> {
    One(char),
    Many(&'a str),
}

fn lookup(v: &[Range], code: u32) -> Option<u32> {
    // The last range that starts at or before `code`.
    let i = v.partition_point(|r| r.lo <= code);
    let r = v.get(i.checked_sub(1)?)?;
    (code <= r.hi).then(|| r.to.wrapping_add(code - r.lo))
}
