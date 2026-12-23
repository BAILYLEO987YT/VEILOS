//! PDF fonts: from the bytes of a string to glyphs, their widths and their
//! text. Embedded TrueType, Type 1, CFF and CID fonts are drawn as they
//! are; for the rest the host lends a font that looks like it.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::cff::Cff;
use super::cmap::{CMap, Text};
use super::document::Document;
use super::limits::{Error, Grow, Result};
use super::math::Matrix;
use super::object::{Dict, Obj, Stream};
use super::path::Path;
use super::tables;
use super::truetype::{self, TrueType};
use super::type1::Type1;

/// The faces the host is asked for: `Face(0..12)` are sans, serif and mono,
/// each regular, bold, italic and bold italic, as wide as Helvetica, Times
/// and Courier; then fonts for what those lack.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Face(pub u8);

impl Face {
    pub const SERIF: u8 = 4;
    pub const MONO: u8 = 8;
    /// Greek, mathematics, arrows and dingbats.
    pub const SYMBOLS: Face = Face(12);
    /// Chinese and Japanese; Korean.
    pub const CJK: Face = Face(13);
    pub const KOREAN: Face = Face(14);
}

pub type FaceSource = fn(Face) -> Option<Arc<TrueType>>;

static SOURCE: AtomicUsize = AtomicUsize::new(0);

/// `f(face)`: that font, for text whose own isn't in the file. It should
/// keep them: it's asked for each one often.
pub fn set_face_source(f: FaceSource) {
    SOURCE.store(f as usize, Ordering::Release);
}

fn face(f: Face) -> Option<Arc<TrueType>> {
    let p = SOURCE.load(Ordering::Acquire);
    if p == 0 {
        return None;
    }
    // SAFETY: only `set_face_source` stores here, a FaceSource.
    let get = unsafe { core::mem::transmute::<usize, FaceSource>(p) };
    get(f)
}

enum Program {
    TrueType(Arc<TrueType>),
    Cff(Cff),
    Type1(Type1),
    /// Not in the file (or unreadable): this face instead.
    Lent(Face),
}

/// Codes one byte long, looked up when the font is loaded.
struct Simple {
    /// The glyph for each code; for a Type 1 font see `names`.
    gids: Vec<u32>,
    names: Vec<Option<Arc<[u8]>>>,
    chars: Vec<Option<([char; 4], u8)>>,
    /// 1/1000 em; NaN where the file doesn't say.
    widths: Vec<f32>,
}

struct Cid {
    encoding: CMap,
    /// CID to glyph, two bytes each; None: they're the same.
    gids: Option<Vec<u8>>,
    /// (first, last, width), sorted.
    widths: Vec<(u32, u32, f32)>,
    default: f32,
    /// Vertical writing's default: how far up the origin is, and the
    /// (negative) advance.
    vertical: (f32, f32),
}

/// A Type 3 font's glyphs are little pages.
pub struct Type3 {
    pub matrix: Matrix,
    pub resources: Option<Arc<Dict>>,
    glyphs: Vec<Option<Arc<Stream>>>,
}

enum Codes {
    Simple(Simple),
    Cid(Cid),
}

pub struct Font {
    program: Program,
    codes: Codes,
    to_unicode: Option<CMap>,
    pub type3: Option<Type3>,
    /// Which it is, for the document's glyph cache.
    pub id: u32,
    /// For a text's box, in ems.
    pub ascent: f64,
    pub descent: f64,
}

/// One character of a string.
#[derive(Clone, Copy, Debug)]
pub struct Char {
    pub code: u32,
    /// Bytes it took.
    pub len: usize,
    /// The advance, in ems (down, if the font writes vertically).
    pub advance: f64,
    /// Where the glyph goes from the pen, in ems (vertical writing).
    pub shift: (f64, f64),
}

const FIXED: i64 = 1;
const SERIF: i64 = 2;
const SYMBOLIC: i64 = 4;
const ITALIC: i64 = 64;
const FORCE_BOLD: i64 = 1 << 18;

/// The face that looks most like a font called `name`.
fn lookalike(name: &[u8], flags: i64, weight: f64) -> Face {
    let n: String = name.iter().map(|b| b.to_ascii_lowercase() as char).filter(|c| *c != ' ').collect();
    // "ABCDEF+Name": the tag of a subset.
    let n = n.split_once('+').map_or(&n[..], |s| s.1);
    let has = |list: &[&str]| list.iter().any(|w| n.contains(w));
    let family = if has(&["courier", "mono", "consol", "typewriter", "fixed", "menlo", "cmtt"]) {
        Face::MONO
    } else if has(&["helvetica", "arial", "sans", "verdana", "tahoma", "calibri", "segoe", "gothic", "univers", "frutiger", "futura", "myriad"]) {
        0
    } else if has(&[
        "times", "serif", "roman", "georgia", "garamond", "bookman", "palatino", "cambria", "minion", "century", "schoolbook", "caslon", "baskerville",
        "cmr", "cmbx", "cmti", "song", "ming", "mincho", "batang",
    ]) {
        Face::SERIF
    } else if flags & FIXED != 0 {
        Face::MONO
    } else if flags & SERIF != 0 {
        Face::SERIF
    } else {
        0
    };
    let bold = has(&["bold", "black", "heavy", "demi", "cmbx"]) || flags & FORCE_BOLD != 0 || weight >= 600.0;
    let italic = has(&["italic", "oblique", "cmti"]) || flags & ITALIC != 0;
    Face(family + bold as u8 + 2 * italic as u8)
}

/// A lent font's glyph for `c`, in `f` or a font that has more.
fn lend(f: Face, c: char) -> Option<(Arc<TrueType>, u32)> {
    let hangul = matches!(c as u32, 0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF);
    let east = matches!(c as u32, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF);
    let order = if hangul {
        [f, Face::KOREAN, Face::CJK, Face::SYMBOLS]
    } else if east {
        [f, Face::CJK, Face::KOREAN, Face::SYMBOLS]
    } else {
        [f, Face::SYMBOLS, Face::CJK, Face::KOREAN]
    };
    for f in order {
        if let Some(t) = face(f) {
            let g = t.unicode(c);
            if g != 0 {
                return Some((t, g));
            }
        }
    }
    None
}

fn utf8(n: &[u8]) -> &str {
    core::str::from_utf8(n).unwrap_or("")
}

impl Font {
    pub fn load(doc: &Document, d: &Dict, id: u32) -> Result<Font> {
        doc.fuel.burn(2000)?;
        let to_unicode = match doc.get(d, b"ToUnicode")? {
            Obj::Stream(s) => match doc.decode(&s).and_then(|v| CMap::parse(&v, &doc.fuel)) {
                Ok(m) => Some(m).filter(|m| m.has_text()),
                Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                Err(_) => None,
            },
            _ => None,
        };
        let kind = doc.get(d, b"Subtype")?;
        let base = doc.get(d, b"BaseFont")?;
        let base = base.name().unwrap_or(b"");
        let mut f = if kind.is_name(b"Type0") { Self::load_cid(doc, d, base, id)? } else { Self::load_simple(doc, d, base, id, kind.is_name(b"Type3"))? };
        f.to_unicode = to_unicode;
        Ok(f)
    }

    /// The font file in `desc`, if there's one that reads.
    fn embedded(doc: &Document, desc: &Dict) -> Result<Option<Program>> {
        for key in [&b"FontFile3"[..], b"FontFile2", b"FontFile"] {
            let Obj::Stream(s) = doc.get(desc, key)? else { continue };
            let data = match doc.decode(&s) {
                Ok(d) => d,
                Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                Err(_) => continue,
            };
            doc.fuel.burn(data.len() / 64)?;
            // By what it is, not what the key says it is.
            let program = if data.starts_with(b"%!") || data.first() == Some(&0x80) {
                Type1::parse(&data, &doc.fuel).map(Program::Type1)
            } else if data.starts_with(b"OTTO") || data.starts_with(&[0, 1, 0, 0]) || data.starts_with(b"true") || data.starts_with(b"ttcf") {
                let data = Arc::new(data);
                let base = truetype::font_base(&data).unwrap_or(0);
                match truetype::table(&data, base, b"CFF ") {
                    Some((at, _)) => Cff::parse(data, at).map(Program::Cff),
                    None => TrueType::parse(data).map(|t| Program::TrueType(Arc::new(t))),
                }
            } else {
                Cff::parse(Arc::new(data), 0).map(Program::Cff)
            };
            match program {
                Ok(p) => return Ok(Some(p)),
                Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                Err(_) => {}
            }
        }
        Ok(None)
    }

    fn heights(doc: &Document, desc: &Dict) -> Result<(f64, f64)> {
        let get = |k: &[u8]| -> Result<f64> { Ok(doc.get(desc, k)?.num().unwrap_or(0.0) / 1000.0) };
        let (a, d) = (get(b"Ascent")?, get(b"Descent")?);
        // Many say 0, or more than is so.
        Ok((if (0.4..=1.2).contains(&a) { a } else { 0.9 }, if (-0.6..=-0.05).contains(&d) { d } else { -0.22 }))
    }

    fn load_simple(doc: &Document, d: &Dict, base: &[u8], id: u32, is_type3: bool) -> Result<Font> {
        let desc = doc.get_dict(d, b"FontDescriptor")?;
        let has_desc = desc.is_some();
        let desc = desc.unwrap_or_default();
        let flags = doc.get(&desc, b"Flags")?.int().unwrap_or(0);
        let name = base.iter().position(|&b| b == b'+').map_or(base, |i| &base[i + 1..]);
        let is_symbol = name.starts_with(b"Symbol");
        let is_zapf = name.starts_with(b"ZapfDingbats") || name.starts_with(b"Dingbats");
        let program = match Self::embedded(doc, &desc)? {
            Some(p) => p,
            None if is_symbol || is_zapf => Program::Lent(Face::SYMBOLS),
            None => Program::Lent(lookalike(base, flags, doc.get(&desc, b"FontWeight")?.num().unwrap_or(0.0))),
        };
        let lent = matches!(program, Program::Lent(_));

        // The encoding: a base, and what differs from it.
        let enc = doc.get(d, b"Encoding")?;
        let base_name = match &enc {
            Obj::Name(n) => Some(n.clone()),
            o => match o.dict() {
                Some(e) => doc.get(e, b"BaseEncoding")?.name().map(Arc::from),
                None => None,
            },
        };
        let table = match base_name.as_deref() {
            Some(b"WinAnsiEncoding") => Some(&tables::WIN_ANSI),
            Some(b"MacRomanEncoding") => Some(&tables::MAC_ROMAN),
            Some(b"MacExpertEncoding") => Some(&tables::MAC_EXPERT),
            Some(b"StandardEncoding") => Some(&tables::STANDARD),
            _ => None,
        };
        // Standard's codes are the start for text fonts that don't say.
        let own = lent && (is_symbol || is_zapf);
        let start: Option<&[&str; 256]> = match table {
            Some(t) if !own => Some(t),
            _ if is_symbol && lent => Some(&tables::SYMBOL),
            _ if is_zapf && lent => Some(&tables::ZAPF_DINGBATS),
            _ if lent || (matches!(program, Program::TrueType(_)) && flags & SYMBOLIC == 0) => Some(&tables::STANDARD),
            _ => None,
        };
        let mut names: Vec<Option<Arc<[u8]>>> = alloc::vec![None; 256];
        if let Some(t) = start {
            for (n, s) in names.iter_mut().zip(t) {
                if !s.is_empty() {
                    *n = Some(Arc::from(s.as_bytes()));
                }
            }
        }
        let mut differs = [false; 256];
        if let Some(e) = enc.dict() {
            let list = doc.get(e, b"Differences")?;
            let mut code = 0usize;
            for o in list.array().unwrap_or(&[]) {
                match doc.resolve(o)? {
                    Obj::Int(i) => code = i.clamp(0, 65535) as usize,
                    Obj::Name(n) => {
                        if code < 256 {
                            names[code] = Some(n);
                            differs[code] = true;
                        }
                        code += 1;
                    }
                    _ => {}
                }
            }
        }

        // Each code's glyph.
        let mut gids = alloc::vec![0u32; 256];
        match &program {
            Program::Type1(t) => {
                for (code, n) in names.iter_mut().enumerate() {
                    if n.is_none() {
                        *n = match &t.encoding {
                            Some(e) if !e[code].is_empty() => Some(Arc::from(&e[code][..])),
                            Some(_) => None,
                            None => Some(tables::STANDARD[code]).filter(|s| !s.is_empty()).map(|s| Arc::from(s.as_bytes())),
                        };
                    }
                }
            }
            Program::Cff(c) => {
                doc.fuel.burn(c.glyph_count())?;
                for (code, n) in names.iter_mut().enumerate() {
                    let named = n.as_ref().and_then(|n| c.named(utf8(n)));
                    gids[code] = match named {
                        Some(g) => g,
                        // By CID, for a CID font used as a simple one.
                        None if c.is_cid => c.for_cid(code as u32),
                        None => c.encoding[code] as u32,
                    };
                    if n.is_none() {
                        *n = c.name_of(gids[code]).filter(|_| gids[code] != 0).map(Arc::from);
                    }
                }
            }
            Program::TrueType(t) => {
                doc.fuel.burn(20_000)?;
                let symbolic = flags & SYMBOLIC != 0 || (table.is_none() && !has_desc);
                let mac_code = |n: &str| tables::MAC_ROMAN.iter().position(|m| *m == n);
                for code in 0..256u32 {
                    let name = names[code as usize].as_ref().map(|n| utf8(n));
                    let by_code = || {
                        let mut g = 0;
                        for page in [0, 0xF000, 0xF100, 0xF200] {
                            if g == 0 {
                                g = t.lookup(3, 0, page + code);
                            }
                        }
                        if g == 0 { t.lookup(1, 0, code) } else { g }
                    };
                    let by_name = || {
                        let n = name.filter(|n| !n.is_empty())?;
                        let mut g = 0;
                        if let Some((c, 1)) = tables::unicode_of(n) {
                            g = t.unicode(c[0]);
                        }
                        if g == 0 {
                            g = mac_code(n).map_or(0, |m| t.lookup(1, 0, m as u32));
                        }
                        if g == 0 {
                            g = t.named(n).unwrap_or(0);
                        }
                        Some(g).filter(|&g| g != 0)
                    };
                    let use_names = table.is_some() || differs[code as usize] || !symbolic;
                    let mut g = if symbolic && t.has_cmap(3, 0) && !differs[code as usize] {
                        Some(by_code()).filter(|&g| g != 0).or_else(by_name)
                    } else if use_names {
                        by_name().or_else(|| Some(by_code()))
                    } else {
                        Some(by_code()).filter(|&g| g != 0).or_else(by_name)
                    }
                    .unwrap_or(0);
                    if g == 0 && !t.has_cmap(3, 0) && !t.has_cmap(1, 0) && !t.has_cmap(3, 1) {
                        // No table at all: the codes are the glyphs.
                        g = code;
                    }
                    if g == 0 && symbolic {
                        g = t.unicode(char::from(code as u8));
                    }
                    gids[code as usize] = g;
                }
            }
            Program::Lent(_) => {}
        }

        let chars: Vec<Option<([char; 4], u8)>> = names
            .iter()
            .enumerate()
            .map(|(code, n)| {
                if own && is_zapf && !differs[code] {
                    return char::from_u32(tables::ZAPF_UNICODE[code] as u32).filter(|c| *c != '\0').map(|c| ([c, '\0', '\0', '\0'], 1));
                }
                let found = n.as_ref().and_then(|n| tables::unicode_of(utf8(n))).map(|(c, n)| (c, n as u8));
                // A name that says nothing, or none: the code may be ASCII.
                found.or_else(|| {
                    let plain = (32..127).contains(&code) && n.as_deref() != Some(b".notdef");
                    plain.then(|| ([code as u8 as char, '\0', '\0', '\0'], 1))
                })
            })
            .collect();

        // Widths.
        let missing = if has_desc { doc.get(&desc, b"MissingWidth")?.num().unwrap_or(0.0) as f32 } else { f32::NAN };
        let mut widths = alloc::vec![f32::NAN; 256];
        if let Some(list) = doc.numbers(d.get(b"Widths"))? {
            let first = doc.get(d, b"FirstChar")?.int().unwrap_or(0);
            widths.fill(missing);
            for (i, w) in list.iter().enumerate().take(256) {
                if let Some(slot) = usize::try_from(first.saturating_add(i as i64)).ok().and_then(|i| widths.get_mut(i)) {
                    *slot = *w as f32;
                }
            }
        } else if own {
            let t = if is_symbol { &tables::SYMBOL_WIDTHS } else { &tables::ZAPF_WIDTHS };
            for (w, &t) in widths.iter_mut().zip(t) {
                *w = t as f32;
            }
        }

        let type3 = if is_type3 {
            let procs = doc.get_dict(d, b"CharProcs")?.unwrap_or_default();
            let mut glyphs = Vec::new();
            for n in &names {
                glyphs.add(match n {
                    Some(n) if procs.has(n) => match doc.get(&procs, n)? {
                        Obj::Stream(s) => Some(s),
                        _ => None,
                    },
                    _ => None,
                })?;
            }
            Some(Type3 { matrix: doc.matrix(d, b"FontMatrix")?, resources: doc.get_dict(d, b"Resources")?, glyphs })
        } else {
            None
        };
        let (mut ascent, mut descent) = Self::heights(doc, &desc)?;
        if let Some(t) = &type3 {
            if let Some(b) = doc.rect(d.get(b"FontBBox"))? {
                let b = t.matrix.bounds(b);
                if b[3] - b[1] > 0.01 {
                    (ascent, descent) = (b[3], b[1]);
                }
            }
        }
        Ok(Font { program, codes: Codes::Simple(Simple { gids, names, chars, widths }), to_unicode: None, type3, id, ascent, descent })
    }

    fn load_cid(doc: &Document, d: &Dict, base: &[u8], id: u32) -> Result<Font> {
        let kids = doc.get(d, b"DescendantFonts")?;
        let kid = match kids.array().and_then(|a| a.first()) {
            Some(o) => doc.resolve(o)?,
            None => kids.clone(),
        };
        let kid = kid.dict().cloned().ok_or(Error::Damaged)?;
        let desc = doc.get_dict(&kid, b"FontDescriptor")?.unwrap_or_default();
        let encoding = match doc.get(d, b"Encoding")? {
            Obj::Name(n) => CMap::named(&n).ok_or(Error::Unsupported("Text in an East Asian encoding"))?,
            Obj::Stream(s) => {
                let mut m = CMap::parse(&doc.decode(&s)?, &doc.fuel)?;
                m.vertical |= doc.get(&s.dict, b"WMode")?.int() == Some(1);
                m
            }
            _ => CMap::identity(false),
        };
        let flags = doc.get(&desc, b"Flags")?.int().unwrap_or(0);
        let program = match Self::embedded(doc, &desc)? {
            Some(p) => p,
            None => Program::Lent(lookalike(base, flags, doc.get(&desc, b"FontWeight")?.num().unwrap_or(0.0))),
        };
        let gids = match doc.get(&kid, b"CIDToGIDMap")? {
            Obj::Stream(s) => Some(doc.decode(&s)?),
            _ => None,
        };
        // "c [w1 w2 ...]" and "first last w".
        let mut widths = Vec::new();
        let list = doc.get(&kid, b"W")?;
        let list = list.array().unwrap_or(&[]);
        let mut i = 0;
        while i + 1 < list.len() {
            doc.fuel.burn(1)?;
            let first = doc.resolve(&list[i])?.int().unwrap_or(0).clamp(0, 1 << 24) as u32;
            match doc.resolve(&list[i + 1])? {
                Obj::Array(a) => {
                    for (k, w) in a.iter().enumerate() {
                        let w = doc.resolve(w)?.num().unwrap_or(0.0) as f32;
                        let c = first.saturating_add(k as u32);
                        widths.add((c, c, w))?;
                    }
                    i += 2;
                }
                o => {
                    let last = o.int().unwrap_or(0).clamp(0, 1 << 24) as u32;
                    let w = match list.get(i + 2) {
                        Some(w) => doc.resolve(w)?.num().unwrap_or(0.0) as f32,
                        None => break,
                    };
                    widths.add((first, last, w))?;
                    i += 3;
                }
            }
        }
        doc.fuel.burn(widths.len())?;
        widths.sort_by_key(|w| w.0);
        let default = doc.get(&kid, b"DW")?.num().unwrap_or(1000.0) as f32;
        let v = doc.numbers(kid.get(b"DW2"))?.filter(|v| v.len() >= 2).unwrap_or(alloc::vec![880.0, -1000.0]);
        let (ascent, descent) = Self::heights(doc, &desc)?;
        let codes = Codes::Cid(Cid { encoding, gids, widths, default, vertical: (v[0] as f32, v[1] as f32) });
        Ok(Font { program, codes, to_unicode: None, type3: None, id, ascent, descent })
    }

    /// Written down the page.
    pub fn is_vertical(&self) -> bool {
        matches!(&self.codes, Codes::Cid(c) if c.encoding.vertical)
    }

    /// Its glyphs come from another font.
    pub fn is_lent(&self) -> bool {
        self.type3.is_none() && matches!(self.program, Program::Lent(_))
    }

    /// The next character of `s` (not empty).
    pub fn next(&self, s: &[u8]) -> Char {
        match &self.codes {
            Codes::Simple(f) => {
                let code = s.first().copied().unwrap_or(0);
                let w = f.widths[code as usize];
                let advance = if w.is_nan() { self.own_advance(code as u32).unwrap_or(0.5) } else { w as f64 / 1000.0 };
                // A Type 3 font's widths are in its own units.
                let advance = match &self.type3 {
                    Some(t) => advance * 1000.0 * t.matrix.a,
                    None => advance,
                };
                Char { code: code as u32, len: 1, advance, shift: (0.0, 0.0) }
            }
            Codes::Cid(f) => {
                let (code, len) = f.encoding.next_code(s);
                let w = f.width(f.encoding.cid(code)) as f64 / 1000.0;
                if f.encoding.vertical {
                    let (up, down) = (f.vertical.0 as f64 / 1000.0, f.vertical.1 as f64 / 1000.0);
                    return Char { code, len, advance: down, shift: (-w / 2.0, -up) };
                }
                Char { code, len, advance: w, shift: (0.0, 0.0) }
            }
        }
    }

    /// The width a lent font has for `code`, in ems.
    fn own_advance(&self, code: u32) -> Option<f64> {
        let Program::Lent(f) = self.program else { return None };
        let (t, g) = lend(f, self.first_char(code)?)?;
        Some(t.advance(g)? / t.units)
    }

    fn first_char(&self, code: u32) -> Option<char> {
        let mut first = None;
        self.text(code, &mut |c| {
            first.get_or_insert(c);
        });
        first
    }

    /// The characters `code` stands for; false if that isn't known.
    pub fn text(&self, code: u32, put: &mut dyn FnMut(char)) -> bool {
        if let Some(t) = self.to_unicode.as_ref().and_then(|m| m.text(code)) {
            match t {
                Text::One(c) => put(c),
                Text::Many(s) => s.chars().for_each(put),
            }
            return true;
        }
        match &self.codes {
            Codes::Simple(f) => {
                let Some((c, n)) = f.chars[code as usize & 255] else { return false };
                c[..n as usize].iter().for_each(|&c| put(c));
                true
            }
            Codes::Cid(f) if f.encoding.unicode => char::from_u32(code).map(put).is_some(),
            Codes::Cid(_) => false,
        }
    }

    /// A Type 3 glyph's contents.
    pub fn procedure(&self, code: u32) -> Option<&Arc<Stream>> {
        self.type3.as_ref()?.glyphs.get(code as usize)?.as_ref()
    }

    /// The glyph's outline, one unit to the em.
    pub fn outline(&self, code: u32, advance: f64, doc: &Document) -> Result<Path> {
        let fuel = &doc.fuel;
        let through = |p: Path, m: Matrix| -> Result<Path> {
            let mut out = Path::new();
            out.append(&p, &m)?;
            Ok(out)
        };
        match &self.program {
            Program::Type1(t) => {
                let Codes::Simple(f) = &self.codes else { return Ok(Path::new()) };
                let name: &[u8] = f.names[code as usize & 255].as_deref().unwrap_or(b".notdef");
                let name = if t.has(name) { name } else { b".notdef" };
                through(t.outline(name, fuel)?.0, t.matrix)
            }
            Program::Cff(c) => {
                let gid = match &self.codes {
                    Codes::Simple(f) => f.gids[code as usize & 255],
                    Codes::Cid(f) => match f.mapped(f.encoding.cid(code)) {
                        Some(g) => g,
                        None => c.for_cid(f.encoding.cid(code)),
                    },
                };
                through(c.outline(gid, fuel)?.0, c.matrix)
            }
            Program::TrueType(t) => {
                let gid = match &self.codes {
                    Codes::Simple(f) => f.gids[code as usize & 255],
                    Codes::Cid(f) => {
                        let cid = f.encoding.cid(code);
                        // Codes that are Unicode have no CIDs to go by.
                        if f.encoding.unicode { char::from_u32(code).map_or(0, |c| t.unicode(c)) } else { f.mapped(cid).unwrap_or(cid) }
                    }
                };
                through(t.outline(gid, fuel)?, Matrix::scale(1.0 / t.units, 1.0 / t.units))
            }
            Program::Lent(face) => {
                let Some((t, gid)) = self.first_char(code).filter(|c| !c.is_whitespace()).and_then(|c| lend(*face, c)) else { return Ok(Path::new()) };
                let own = t.advance(gid).unwrap_or(0.0) / t.units;
                // Squeezed if it's wider than the text was set for.
                let squeeze = if advance > 0.0 && own > advance * 1.02 && !self.is_vertical() { (advance / own).max(0.4) } else { 1.0 };
                through(t.outline(gid, fuel)?, Matrix::scale(squeeze / t.units, 1.0 / t.units))
            }
        }
    }
}

impl Cid {
    fn width(&self, cid: u32) -> f32 {
        let i = self.widths.partition_point(|w| w.0 <= cid);
        match i.checked_sub(1).map(|i| self.widths[i]) {
            Some((_, last, w)) if cid <= last => w,
            _ => self.default,
        }
    }

    /// Through the CIDToGIDMap, if there is one.
    fn mapped(&self, cid: u32) -> Option<u32> {
        let m = self.gids.as_ref()?;
        Some(truetype::be16(m, (cid as usize).saturating_mul(2)).unwrap_or(0) as u32)
    }
}
