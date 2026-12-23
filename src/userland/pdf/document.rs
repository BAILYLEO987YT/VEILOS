//! A PDF file: finding its objects (classic and stream cross-references,
//! object streams, or a search through the file when those are damaged),
//! decoding streams, and its list of pages.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::sync::atomic::AtomicBool;

use super::crypt::Crypt;
use super::fax;
use super::filters;
use super::font::Font;
use super::image::Picture;
use super::limits::{room_for, Error, Fuel, Grow, Result};
use super::math::Matrix;
use super::path::Path;
use super::object::{is_space, Body, Dict, Obj, Parser, Stream};

/// How much one document may use. The kernel sets these from its heap.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The most bytes a stream may decode to.
    pub stream: usize,
    /// The most samples a picture may decode to.
    pub image: usize,
    /// Work to open the file, and for each page.
    pub open_work: u64,
    pub page_work: u64,
}

impl Limits {
    /// For a machine with a heap of `heap` bytes.
    pub fn for_heap(heap: usize) -> Limits {
        Limits { stream: heap / 6, image: heap / 3, open_work: 300_000_000, page_work: 1_500_000_000 }
    }
}

/// Objects a file may have.
const MAX_OBJECTS: usize = 1_000_000;
/// Pages a file may have.
const MAX_PAGES: usize = 100_000;
/// How long a chain of references may be.
const MAX_CHAIN: u32 = 16;
/// Parsed objects kept.
const CACHE_OBJECTS: usize = 2000;
/// Decoded object streams kept.
const CACHE_STREAMS: usize = 4;
/// Fonts kept, and the path segments of their glyphs (28 bytes each).
const CACHE_FONTS: usize = 48;
const CACHE_SEGS: usize = 300_000;

#[derive(Clone, Copy, Debug)]
enum Place {
    Free,
    /// At this offset in the file, with this generation.
    At(u32, u16),
    /// The `.1`th object in object stream `.0`.
    In(u32, u32),
}

/// An object stream, decoded: its bytes, and (number, offset) of each
/// object in it.
struct ObjStream {
    data: Vec<u8>,
    index: Vec<(u32, usize)>,
}

pub struct Page {
    pub dict: Arc<Dict>,
    pub resources: Arc<Dict>,
    /// The visible box, in the page's own units: x0, y0, x1, y1.
    pub crop: [f64; 4],
    /// Clockwise, a multiple of 90, 0 to 270.
    pub rotate: i32,
    /// Units of 1/72 inch each.
    pub unit: f64,
}

impl Page {
    /// Width and height as shown, in points.
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = ((self.crop[2] - self.crop[0]) * self.unit, (self.crop[3] - self.crop[1]) * self.unit);
        if self.rotate % 180 == 0 { (w, h) } else { (h, w) }
    }

    /// From the page's units to pixels, y down, at `scale` pixels a point.
    pub fn to_pixels(&self, scale: f64) -> Matrix {
        let [x0, y0, x1, y1] = self.crop;
        let s = scale * self.unit;
        match self.rotate {
            90 => Matrix::new(0.0, s, s, 0.0, -y0 * s, -x0 * s),
            180 => Matrix::new(-s, 0.0, 0.0, s, x1 * s, -y0 * s),
            270 => Matrix::new(0.0, -s, -s, 0.0, y1 * s, x1 * s),
            _ => Matrix::new(s, 0.0, 0.0, -s, -x0 * s, y1 * s),
        }
    }
}

struct PageRef {
    dict: Obj,
    /// The nearest inherited attributes, where the page has none itself.
    resources: Obj,
    media: Obj,
    crop: Obj,
    rotate: Obj,
}

pub struct Document {
    data: Vec<u8>,
    /// By object number, sorted.
    xref: Vec<(u32, Place)>,
    trailer: Arc<Dict>,
    crypt: Option<Crypt>,
    /// The Encrypt dictionary's own number: its strings aren't encrypted.
    encrypt_num: Option<u32>,
    cache: RefCell<BTreeMap<u32, Obj>>,
    streams: RefCell<Vec<(u32, Arc<ObjStream>)>>,
    pages: Vec<PageRef>,
    /// What drawing keeps from page to page: fonts by object number,
    /// glyphs by font and code, pictures by object number and size.
    fonts: RefCell<Vec<(u32, Arc<Font>)>>,
    glyphs: RefCell<BTreeMap<(u32, u32), Arc<Path>>>,
    glyph_segs: Cell<usize>,
    pictures: RefCell<Vec<((u32, usize, usize), Arc<Picture>)>>,
    next_font: Cell<u32>,
    pub fuel: Fuel,
    pub limits: Limits,
    /// The file had to be searched for its objects.
    pub repaired: bool,
    /// Object streams being read, against one that needs itself.
    nesting: Cell<u32>,
}

impl Document {
    /// Open the PDF in `data`. Error::Password: it needs one, or another.
    pub fn open(data: Vec<u8>, password: &[u8], limits: Limits, cancel: Arc<AtomicBool>) -> Result<Document> {
        if data.len() > u32::MAX as usize {
            return Err(Error::Memory);
        }
        let mut doc = Document {
            data,
            xref: Vec::new(),
            trailer: Arc::new(Dict::default()),
            crypt: None,
            encrypt_num: None,
            cache: RefCell::new(BTreeMap::new()),
            streams: RefCell::new(Vec::new()),
            pages: Vec::new(),
            fonts: RefCell::new(Vec::new()),
            glyphs: RefCell::new(BTreeMap::new()),
            glyph_segs: Cell::new(0),
            pictures: RefCell::new(Vec::new()),
            next_font: Cell::new(0),
            fuel: Fuel::new(cancel),
            limits,
            repaired: false,
            nesting: Cell::new(0),
        };
        doc.fuel.fill(limits.open_work);
        let normal = doc.read_xref().and_then(|()| doc.set_up(password));
        match normal {
            Ok(()) if !doc.pages.is_empty() => return Ok(doc),
            Err(e @ (Error::Password | Error::Encryption | Error::Cancelled | Error::Memory)) => return Err(e),
            _ => {}
        }
        doc.fuel.fill(limits.open_work);
        doc.repair(password)?;
        doc.set_up(password)?;
        if doc.pages.is_empty() {
            return Err(Error::NotPdf);
        }
        Ok(doc)
    }

    /// With the cross-references read: encryption, then the pages.
    fn set_up(&mut self, password: &[u8]) -> Result<()> {
        self.forget();
        self.crypt = None;
        if self.trailer.has(b"Encrypt") {
            self.start_crypt(password)?;
        }
        self.read_pages()
    }

    fn forget(&mut self) {
        self.cache.borrow_mut().clear();
        self.streams.borrow_mut().clear();
    }

    /// The key, from the trailer's Encrypt and `password`.
    fn start_crypt(&mut self, password: &[u8]) -> Result<()> {
        let trailer = self.trailer.clone();
        if let Obj::Ref(n, _) = trailer.get(b"Encrypt") {
            self.encrypt_num = Some(*n);
        }
        let enc = self.get(&trailer, b"Encrypt")?;
        let enc = enc.dict().ok_or(Error::Encryption)?;
        // Its values, with references followed (CF is two levels deep).
        let enc = self.flatten(enc, 0)?;
        let id = self.get(&trailer, b"ID")?;
        let id = match id.array().and_then(|a| a.first()) {
            Some(o) => self.resolve(o)?,
            None => Obj::Null,
        };
        self.crypt = Some(Crypt::open(&enc, id.string().unwrap_or(&[]), password, &self.fuel)?);
        // What was read before had its strings as they were.
        self.forget();
        Ok(())
    }

    fn flatten(&self, d: &Dict, depth: u32) -> Result<Dict> {
        let mut v = Vec::new();
        for (k, o) in d.iter() {
            let o = match self.resolve(o)? {
                Obj::Dict(d) if depth < 3 => Obj::Dict(Arc::new(self.flatten(&d, depth + 1)?)),
                o => o,
            };
            v.add((Arc::from(k), o))?;
        }
        Ok(Dict::new(v))
    }

    // -----| cross-references |-----

    fn read_xref(&mut self) -> Result<()> {
        // "startxref" is near the end.
        let tail = self.data.len().saturating_sub(2048);
        let at = rfind(&self.data[tail..], b"startxref").ok_or(Error::Damaged)? + tail;
        // Offsets count from the "%PDF-", which some files have junk before.
        let shift = find(&self.data[..self.data.len().min(1024)], b"%PDF-").unwrap_or(0);
        let mut next = Parser::new(&self.data, at + 9, &self.fuel).uint().map(|v| v as usize);
        let mut entries: Vec<(u32, u32, Place)> = Vec::new();
        let mut trailer: Option<Arc<Dict>> = None;
        let mut seen: Vec<usize> = Vec::new();
        // Newest first; `order` keeps it so through the sort.
        let mut order = 0u32;
        while let Some(at) = next {
            if seen.contains(&at) || seen.len() > 4096 {
                break;
            }
            seen.add(at)?;
            let (dict, hybrid) = self.xref_section(at.saturating_add(shift), shift, order, &mut entries)?;
            order += 1;
            if let Some(h) = hybrid {
                if !seen.contains(&h) {
                    seen.add(h)?;
                    self.xref_section(h.saturating_add(shift), shift, order, &mut entries)?;
                    order += 1;
                }
            }
            next = dict.get(b"Prev").int().and_then(|v| usize::try_from(v).ok()).filter(|&v| v > 0);
            if trailer.is_none() {
                trailer = Some(dict);
            }
        }
        self.trailer = trailer.ok_or(Error::Damaged)?;
        self.set_entries(entries)?;
        // Each offset must have its object there: if one doesn't, the table
        // is wrong (a file edited or cut), and the file is searched.
        for &(num, place) in &self.xref {
            self.fuel.burn(2)?;
            if let Place::At(at, _) = place {
                let mut p = Parser::new(&self.data, at as usize, &self.fuel);
                if at != 0 && p.uint() != Some(num as u64) {
                    return Err(Error::Damaged);
                }
            }
        }
        Ok(())
    }

    fn set_entries(&mut self, mut entries: Vec<(u32, u32, Place)>) -> Result<()> {
        self.fuel.burn(entries.len())?;
        entries.sort_unstable_by_key(|&(n, order, _)| (n, order));
        entries.dedup_by_key(|e| e.0);
        let mut xref = room_for(entries.len())?;
        xref.extend(entries.into_iter().map(|(n, _, p)| (n, p)));
        self.xref = xref;
        Ok(())
    }

    /// The section at `at`, added to `entries`; its trailer, and where a
    /// hybrid file's stream is.
    fn xref_section(&self, at: usize, shift: usize, order: u32, entries: &mut Vec<(u32, u32, Place)>) -> Result<(Arc<Dict>, Option<usize>)> {
        let mut p = Parser::new(&self.data, at, &self.fuel);
        if !p.accept(b"xref") {
            return Ok((self.xref_stream(at, shift, order, entries)?, None));
        }
        loop {
            if p.accept(b"trailer") {
                break;
            }
            let (Some(first), Some(count)) = (p.uint(), p.uint()) else { return Err(Error::Damaged) };
            for i in 0..count {
                self.fuel.burn(1)?;
                let (Some(offset), Some(gen_)) = (p.uint(), p.uint()) else { return Err(Error::Damaged) };
                p.skip_space();
                let kind = p.word();
                let place = match kind {
                    b"n" => u32::try_from((offset as usize).saturating_add(shift)).map(|o| Place::At(o, gen_.min(65535) as u16)).unwrap_or(Place::Free),
                    b"f" => Place::Free,
                    _ => return Err(Error::Damaged),
                };
                if let Ok(n) = u32::try_from(first.saturating_add(i)) {
                    if entries.len() >= MAX_OBJECTS {
                        return Err(Error::Memory);
                    }
                    entries.add((n, order, place))?;
                }
            }
        }
        let dict = p.object()?.dict().cloned().ok_or(Error::Damaged)?;
        let hybrid = dict.get(b"XRefStm").int().and_then(|v| usize::try_from(v).ok());
        Ok((dict, hybrid))
    }

    fn xref_stream(&self, at: usize, shift: usize, order: u32, entries: &mut Vec<(u32, u32, Place)>) -> Result<Arc<Dict>> {
        let (_, _, obj) = self.object_at(at)?;
        let Obj::Stream(s) = obj else { return Err(Error::Damaged) };
        if !s.dict.get(b"Type").is_name(b"XRef") {
            return Err(Error::Damaged);
        }
        let mut w = [0usize; 3];
        let widths = s.dict.get(b"W").array().ok_or(Error::Damaged)?;
        for (w, o) in w.iter_mut().zip(widths) {
            *w = o.int().and_then(|v| usize::try_from(v).ok()).filter(|&v| v <= 8).ok_or(Error::Damaged)?;
        }
        let row = w[0] + w[1] + w[2];
        if row == 0 {
            return Err(Error::Damaged);
        }
        // An xref stream is never encrypted.
        let data = self.decode_with(&s, false)?.0;
        let size = s.dict.get(b"Size").int().unwrap_or(0);
        let whole = [Obj::Int(0), Obj::Int(size)];
        let index = s.dict.get(b"Index").array().unwrap_or(&whole);
        let mut rows = data.chunks_exact(row);
        for pair in index.chunks_exact(2) {
            let (first, count) = (pair[0].int().unwrap_or(0).max(0) as u64, pair[1].int().unwrap_or(0));
            for i in 0..count.max(0) as u64 {
                let Some(r) = rows.next() else { break };
                self.fuel.burn(1)?;
                let field = |at: usize, w: usize| r[at..at + w].iter().fold(0u64, |v, &b| v << 8 | b as u64);
                let kind = if w[0] == 0 { 1 } else { field(0, w[0]) };
                let (a, b) = (field(w[0], w[1]), field(w[0] + w[1], w[2]));
                let place = match kind {
                    0 => Place::Free,
                    1 => u32::try_from(a.saturating_add(shift as u64)).map(|o| Place::At(o, b.min(65535) as u16)).unwrap_or(Place::Free),
                    2 => match (u32::try_from(a), u32::try_from(b)) {
                        (Ok(a), Ok(b)) => Place::In(a, b),
                        _ => Place::Free,
                    },
                    _ => continue,
                };
                if let Ok(n) = u32::try_from(first.saturating_add(i)) {
                    if entries.len() >= MAX_OBJECTS {
                        return Err(Error::Memory);
                    }
                    entries.add((n, order, place))?;
                }
            }
        }
        Ok(s.dict.clone())
    }

    /// Search the whole file for "12 0 obj" and trailers.
    fn repair(&mut self, password: &[u8]) -> Result<()> {
        self.repaired = true;
        self.cache.borrow_mut().clear();
        self.streams.borrow_mut().clear();
        self.crypt = None;
        let mut entries: Vec<(u32, u32, Place)> = Vec::new();
        let mut trailers: Vec<Arc<Dict>> = Vec::new();
        let mut obj_streams: Vec<u32> = Vec::new();
        let mut catalog: Option<(u32, u16)> = None;
        let d = &self.data;
        let mut i = 0;
        // Later objects replace earlier ones: they sort first.
        let mut order = u32::MAX / 2;
        while i < d.len() {
            if i & 4095 == 0 {
                self.fuel.burn(1024)?;
            }
            if d[i] == b'o' && d[i..].starts_with(b"obj") && i > 0 && !d[i - 1].is_ascii_alphabetic() {
                if let Some((num, gen_, at)) = number_before(d, i) {
                    if entries.len() >= MAX_OBJECTS {
                        return Err(Error::Memory);
                    }
                    order -= 1;
                    entries.add((num, order, Place::At(at as u32, gen_)))?;
                    // What a cross-reference stream knows, and which are
                    // object streams.
                    let mut p = Parser::new(d, i + 3, &self.fuel);
                    p.skip_space();
                    if d[p.pos..].starts_with(b"<<") {
                        match p.object() {
                            Ok(o) => {
                                let dict = o.dict().cloned().unwrap_or_default();
                                if dict.get(b"Type").is_name(b"XRef") {
                                    trailers.add(dict)?;
                                } else if dict.get(b"Type").is_name(b"ObjStm") {
                                    obj_streams.add(num)?;
                                } else if dict.get(b"Type").is_name(b"Catalog") {
                                    // In case there's no trailer at all.
                                    catalog = Some((num, gen_));
                                }
                                // Past the dictionary, but not a stream's
                                // data: its Length may be wrong.
                                i = p.pos.max(i + 3);
                                continue;
                            }
                            Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                            Err(_) => {}
                        }
                    }
                }
                i += 3;
            } else if d[i] == b't' && d[i..].starts_with(b"trailer") {
                let mut p = Parser::new(d, i + 7, &self.fuel);
                match p.object() {
                    Ok(o) => {
                        if let Some(t) = o.dict() {
                            trailers.add(t.clone())?;
                        }
                    }
                    Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                    Err(_) => {}
                }
                i += 7;
            } else {
                i += 1;
            }
        }
        if entries.is_empty() {
            return Err(Error::NotPdf);
        }
        self.set_entries(entries.clone())?;
        // The newest trailer with a Root; Encrypt and ID from any.
        let mut items: Vec<(Arc<[u8]>, Obj)> = Vec::new();
        if let Some(t) = trailers.iter().rev().find(|t| t.has(b"Root")) {
            for (k, v) in t.iter() {
                items.add((Arc::from(k), v.clone()))?;
            }
        } else if let Some((n, g)) = catalog {
            items.add((Arc::from(&b"Root"[..]), Obj::Ref(n, g)))?;
        }
        for key in [&b"Encrypt"[..], b"ID"] {
            if !items.iter().any(|(k, _)| **k == *key) {
                if let Some(t) = trailers.iter().rev().find(|t| t.has(key)) {
                    items.add((Arc::from(key), t.get(key).clone()))?;
                }
            }
        }
        self.trailer = Arc::new(Dict::new(items));
        // The objects in object streams.
        if !obj_streams.is_empty() {
            if self.trailer.has(b"Encrypt") {
                // The streams are encrypted: the key first.
                self.start_crypt(password)?;
            }
            // After every object of the file itself; later streams first.
            let mut order = u32::MAX;
            for num in obj_streams {
                match self.obj_stream(num) {
                    Ok(s) => {
                        for (i, &(n, _)) in s.index.iter().enumerate() {
                            if entries.len() >= MAX_OBJECTS {
                                return Err(Error::Memory);
                            }
                            order -= 1;
                            entries.add((n, order, Place::In(num, i as u32)))?;
                        }
                    }
                    Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                    Err(_) => {}
                }
            }
            self.set_entries(entries)?;
        }
        // No trailer, or one that leads nowhere: the last Catalog there is.
        if self.get_dict(&self.trailer, b"Root")?.is_none_or(|r| !r.has(b"Pages")) {
            let mut root = None;
            for i in 0..self.xref.len() {
                let o = Obj::Ref(self.xref[i].0, 0);
                if matches!(self.resolve(&o)?, Obj::Dict(d) if d.get(b"Type").is_name(b"Catalog") && d.has(b"Pages")) {
                    root = Some(o);
                }
            }
            let mut items: Vec<(Arc<[u8]>, Obj)> = Vec::new();
            for (k, v) in self.trailer.iter() {
                items.add((Arc::from(k), v.clone()))?;
            }
            items.add((Arc::from(&b"Root"[..]), root.unwrap_or(Obj::Null)))?;
            self.trailer = Arc::new(Dict::new(items));
        }
        Ok(())
    }

    // -----| objects |-----

    /// The object written at `at`: (number, generation, object).
    fn object_at(&self, at: usize) -> Result<(u32, u16, Obj)> {
        let mut p = Parser::new(&self.data, at, &self.fuel);
        let (Some(num), Some(gen_)) = (p.uint(), p.uint()) else { return Err(Error::Damaged) };
        if !p.accept(b"obj") {
            // "obj<<" has no space; "obj12" would be a word of its own.
            p.skip_space();
            if !self.data[p.pos..].starts_with(b"obj") {
                return Err(Error::Damaged);
            }
            p.pos += 3;
        }
        let num = u32::try_from(num).map_err(|_| Error::Damaged)?;
        let gen_ = gen_.min(65535) as u16;
        let obj = p.object()?;
        let Obj::Dict(dict) = &obj else { return Ok((num, gen_, obj)) };
        p.skip_space();
        if !self.data[p.pos..].starts_with(b"stream") {
            return Ok((num, gen_, obj));
        }
        let mut start = p.pos + 6;
        if self.data.get(start) == Some(&b'\r') {
            start += 1;
        }
        if self.data.get(start) == Some(&b'\n') {
            start += 1;
        }
        let start = start.min(self.data.len());
        let len = match dict.get(b"Length") {
            // Not through the cache: this may be what is being read.
            Obj::Ref(n, _) if *n != num => self.load(*n).ok().and_then(|o| o.int()),
            o => o.int(),
        };
        let len = len.and_then(|v| usize::try_from(v).ok()).filter(|&len| {
            // "endstream" must follow it.
            start.checked_add(len).filter(|&e| e <= self.data.len()).is_some_and(|e| {
                let rest = &self.data[e..self.data.len().min(e + 32)];
                let skip = rest.iter().take_while(|&&b| is_space(b)).count();
                rest[skip..].starts_with(b"endstream") || rest[skip..].starts_with(b"endobj")
            })
        });
        let len = match len {
            Some(l) => l,
            None => {
                // Up to the next "endstream", less the line end before it.
                let rest = &self.data[start..];
                self.fuel.burn(1000)?;
                let mut n = find(rest, b"endstream").or_else(|| find(rest, b"endobj")).unwrap_or(rest.len());
                self.fuel.burn(n / 8)?;
                if n > 0 && rest[n - 1] == b'\n' {
                    n -= 1;
                }
                if n > 0 && rest[n - 1] == b'\r' {
                    n -= 1;
                }
                n
            }
        };
        let s = Stream { dict: dict.clone(), body: Body::File { start, len }, num, gen_ };
        Ok((num, gen_, Obj::Stream(Arc::new(s))))
    }

    /// Object `num`, read (not from the cache).
    fn load(&self, num: u32) -> Result<Obj> {
        let Ok(i) = self.xref.binary_search_by_key(&num, |e| e.0) else { return Ok(Obj::Null) };
        // A Length that is itself a stream's, and so on.
        if self.nesting.get() > 8 {
            return Err(Error::Damaged);
        }
        self.nesting.set(self.nesting.get() + 1);
        let r = (|| match self.xref[i].1 {
            Place::Free => Ok(Obj::Null),
            Place::At(at, _) => {
                let (n, g, o) = self.object_at(at as usize)?;
                if n != num {
                    return Err(Error::Damaged);
                }
                match &self.crypt {
                    Some(c) if self.encrypt_num != Some(num) => c.object(o, n, g, &self.fuel),
                    _ => Ok(o),
                }
            }
            Place::In(stream, index) => {
                let s = self.obj_stream(stream)?;
                // The index is a hint; the number decides.
                let at = match s.index.get(index as usize) {
                    Some(&(n, at)) if n == num => at,
                    _ => s.index.iter().find(|e| e.0 == num).ok_or(Error::Damaged)?.1,
                };
                Parser::new(&s.data, at, &self.fuel).object()
            }
        })();
        self.nesting.set(self.nesting.get() - 1);
        r
    }

    fn obj_stream(&self, num: u32) -> Result<Arc<ObjStream>> {
        if let Some((_, s)) = self.streams.borrow().iter().find(|e| e.0 == num) {
            return Ok(s.clone());
        }
        // It must be in the file itself.
        let place = self.xref.binary_search_by_key(&num, |e| e.0).map(|i| self.xref[i].1);
        let Ok(Place::At(at, _)) = place else { return Err(Error::Damaged) };
        let (_, _, Obj::Stream(s)) = self.object_at(at as usize)? else { return Err(Error::Damaged) };
        let n = self.get(&s.dict, b"N")?.int().unwrap_or(0).clamp(0, MAX_OBJECTS as i64) as usize;
        let first = self.get(&s.dict, b"First")?.int().unwrap_or(0).max(0) as usize;
        let data = self.decode_with(&s, true)?.0;
        let mut index = Vec::new();
        let mut p = Parser::new(&data, 0, &self.fuel);
        for _ in 0..n {
            self.fuel.burn(1)?;
            let (Some(num), Some(at)) = (p.uint(), p.uint()) else { break };
            if let Ok(num) = u32::try_from(num) {
                index.add((num, first.saturating_add(at as usize)))?;
            }
        }
        let s = Arc::new(ObjStream { data, index });
        let mut kept = self.streams.borrow_mut();
        if kept.len() >= CACHE_STREAMS {
            kept.remove(0);
        }
        kept.push((num, s.clone()));
        Ok(s)
    }

    /// `o`, with references followed. A missing or damaged object is Null.
    pub fn resolve(&self, o: &Obj) -> Result<Obj> {
        let mut o = o.clone();
        for _ in 0..MAX_CHAIN {
            let Obj::Ref(num, _) = o else { return Ok(o) };
            self.fuel.burn(1)?;
            if let Some(found) = self.cache.borrow().get(&num) {
                o = found.clone();
                continue;
            }
            let found = match self.load(num) {
                Ok(o) => o,
                Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                Err(_) => Obj::Null,
            };
            let mut cache = self.cache.borrow_mut();
            if cache.len() >= CACHE_OBJECTS {
                cache.clear();
            }
            cache.insert(num, found.clone());
            drop(cache);
            o = found;
        }
        Ok(Obj::Null)
    }

    /// `d`'s value for `key`, with references followed.
    pub fn get(&self, d: &Dict, key: &[u8]) -> Result<Obj> {
        match d.get(key) {
            o @ Obj::Ref(..) => self.resolve(o),
            o => Ok(o.clone()),
        }
    }

    pub fn get_dict(&self, d: &Dict, key: &[u8]) -> Result<Option<Arc<Dict>>> {
        Ok(self.get(d, key)?.dict().cloned())
    }

    /// The numbers in an array (references followed); None if it isn't one.
    pub fn numbers(&self, o: &Obj) -> Result<Option<Vec<f64>>> {
        let o = self.resolve(o)?;
        let Some(a) = o.array() else { return Ok(None) };
        let mut v = room_for(a.len())?;
        for x in a {
            v.push(self.resolve(x)?.num().filter(|v| v.is_finite()).unwrap_or(0.0));
        }
        Ok(Some(v))
    }

    pub fn matrix(&self, d: &Dict, key: &[u8]) -> Result<Matrix> {
        Ok(match self.numbers(d.get(key))? {
            Some(v) if v.len() >= 6 => Matrix::new(v[0], v[1], v[2], v[3], v[4], v[5]),
            _ => Matrix::IDENTITY,
        })
    }

    /// Four numbers as a box, its corners in order.
    pub fn rect(&self, o: &Obj) -> Result<Option<[f64; 4]>> {
        Ok(match self.numbers(o)? {
            Some(v) if v.len() >= 4 => Some([v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])]),
            _ => None,
        })
    }

    // -----| streams |-----

    /// A stream's bytes with every filter undone.
    pub fn decode(&self, s: &Stream) -> Result<Vec<u8>> {
        match self.decode_with(s, true)? {
            (v, None) => Ok(v),
            // A JPEG where bytes were wanted: its samples.
            (v, Some(tail)) => match tail {
                Tail::Jpeg(t) => Ok(filters::jpeg(&v, t, self.limits.image, &self.fuel)?.px),
                Tail::Other(name) => Err(Error::Unsupported(name)),
            },
        }
    }

    /// A stream's bytes with its filters undone, up to one that makes a
    /// picture.
    pub fn decode_image(&self, s: &Stream) -> Result<(Vec<u8>, Option<Tail>)> {
        self.decode_with(s, true)
    }

    fn decode_with(&self, s: &Stream, encrypted: bool) -> Result<(Vec<u8>, Option<Tail>)> {
        let raw: &[u8] = match &s.body {
            Body::File { start, len } => self.data.get(*start..start.saturating_add(*len)).ok_or(Error::Damaged)?,
            Body::Inline(b) => b,
        };
        let one = |o: Obj| -> Result<Vec<Obj>> {
            let mut v = Vec::new();
            match &o {
                Obj::Array(a) => {
                    for x in a.iter().take(16) {
                        v.add(self.resolve(x)?)?;
                    }
                }
                Obj::Null => {}
                _ => v.add(o)?,
            }
            Ok(v)
        };
        let names = one(self.resolve(s.dict.get2(b"Filter", b"F"))?)?;
        let parms = one(self.resolve(s.dict.get2(b"DecodeParms", b"DP"))?)?;
        let own_crypt = names.first().is_some_and(|n| n.is_name(b"Crypt"));
        let mut cur: Option<Vec<u8>> = None;
        if let (Some(c), Body::File { .. }, true) = (&self.crypt, &s.body, encrypted) {
            let open = s.dict.get(b"Type").is_name(b"XRef")
                || own_crypt
                || s.dict.get(b"Type").is_name(b"Metadata") && !c.encrypt_metadata;
            if c.has_streams() && !open {
                cur = Some(c.stream(s.num, s.gen_, raw, &self.fuel)?);
            }
        }
        let empty = Arc::new(Dict::default());
        let max = self.limits.stream;
        for (i, name) in names.iter().enumerate() {
            let input: &[u8] = cur.as_deref().unwrap_or(raw);
            let parm = parms.get(i).and_then(|p| p.dict()).unwrap_or(&empty);
            let int = |key: &[u8], or: i64| -> Result<i64> { Ok(self.get(parm, key)?.int().unwrap_or(or)) };
            let out = match name.name().unwrap_or(b"") {
                b"FlateDecode" | b"Fl" => filters::flate(input, max, &self.fuel)?,
                b"LZWDecode" | b"LZW" => filters::lzw(input, int(b"EarlyChange", 1)? != 0, max, &self.fuel)?,
                b"ASCII85Decode" | b"A85" => filters::ascii85(input, max, &self.fuel)?,
                b"ASCIIHexDecode" | b"AHx" => filters::ascii_hex(input, max, &self.fuel)?,
                b"RunLengthDecode" | b"RL" => filters::run_length(input, max, &self.fuel)?,
                b"CCITTFaxDecode" | b"CCF" => {
                    let flag = |key: &[u8]| -> Result<bool> { Ok(matches!(self.get(parm, key)?, Obj::Bool(true))) };
                    // The picture's height, where the filter isn't told.
                    let rows = match int(b"Rows", 0)? {
                        0 => self.resolve(s.dict.get2(b"Height", b"H"))?.int().unwrap_or(0),
                        n => n,
                    };
                    let p = fax::Params {
                        k: int(b"K", 0)?,
                        columns: usize::try_from(int(b"Columns", 1728)?).unwrap_or(0),
                        rows: rows.clamp(0, 65535) as usize,
                        byte_align: flag(b"EncodedByteAlign")?,
                        black_is_1: flag(b"BlackIs1")?,
                    };
                    fax::decode(input, &p, max, &self.fuel)?
                }
                b"Crypt" => continue,
                other => {
                    let tail = match other {
                        b"DCTDecode" | b"DCT" => Tail::Jpeg(self.get(parm, b"ColorTransform")?.int()),
                        b"JPXDecode" => Tail::Other("JPEG 2000 pictures"),
                        b"JBIG2Decode" => Tail::Other("JBIG2 pictures"),
                        _ => return Err(Error::Damaged),
                    };
                    let v = match cur {
                        Some(v) => v,
                        None => copied(raw)?,
                    };
                    return Ok((v, Some(tail)));
                }
            };
            let predictor = int(b"Predictor", 1)?;
            let out = if predictor > 1 {
                filters::unpredict(out, predictor, int(b"Colors", 1)?, int(b"BitsPerComponent", 8)?, int(b"Columns", 1)?, &self.fuel)?
            } else {
                out
            };
            cur = Some(out);
        }
        match cur {
            Some(v) => Ok((v, None)),
            None => {
                self.fuel.burn(raw.len() / 32)?;
                Ok((copied(raw)?, None))
            }
        }
    }

    // -----| what drawing keeps |-----

    /// The font `o` (a reference is remembered).
    pub fn font(&self, o: &Obj) -> Result<Arc<Font>> {
        let key = if let Obj::Ref(n, _) = o { Some(*n) } else { None };
        if let Some(n) = key {
            if let Some((_, f)) = self.fonts.borrow().iter().find(|f| f.0 == n) {
                return Ok(f.clone());
            }
        }
        let found = self.resolve(o)?;
        let id = self.next_font.get();
        self.next_font.set(id + 1);
        let f = Arc::new(Font::load(self, found.dict().ok_or(Error::Damaged)?, id)?);
        if let Some(n) = key {
            let mut fonts = self.fonts.borrow_mut();
            if fonts.len() >= CACHE_FONTS {
                fonts.remove(0);
            }
            fonts.push((n, f.clone()));
        }
        Ok(f)
    }

    /// The outline of `code` in `f`, one unit to the em.
    pub fn glyph(&self, f: &Font, code: u32, advance: f64) -> Result<Arc<Path>> {
        if let Some(p) = self.glyphs.borrow().get(&(f.id, code)) {
            return Ok(p.clone());
        }
        let p = Arc::new(f.outline(code, advance, self)?);
        let mut kept = self.glyphs.borrow_mut();
        // An entry has some weight of its own.
        let segs = self.glyph_segs.get() + p.segs.len() + 4;
        if segs > CACHE_SEGS {
            kept.clear();
            self.glyph_segs.set(p.segs.len() + 4);
        } else {
            self.glyph_segs.set(segs);
        }
        kept.insert((f.id, code), p.clone());
        Ok(p)
    }

    /// Picture `s` at (at most) `w` x `h`.
    pub fn picture(&self, s: &Stream, res: &Dict, w: usize, h: usize) -> Result<Arc<Picture>> {
        let key = (s.num, w, h);
        let keep = matches!(s.body, Body::File { .. });
        if keep {
            if let Some((_, p)) = self.pictures.borrow().iter().find(|p| p.0 == key) {
                return Ok(p.clone());
            }
            // Room for what reading it takes.
            let used: usize = self.pictures.borrow().iter().map(|p| p.1.px.len() * 4).sum();
            if used > self.limits.image / 8 {
                self.pictures.borrow_mut().clear();
            }
        }
        let p = Arc::new(Picture::load(self, s, res, w, h)?);
        if keep {
            self.pictures.borrow_mut().push((key, p.clone()));
        }
        Ok(p)
    }

    /// Let go of what's only kept to be quicker.
    pub fn trim(&self) {
        self.pictures.borrow_mut().clear();
        self.streams.borrow_mut().clear();
    }

    /// Optional content that starts hidden: the groups' object numbers.
    pub fn hidden_groups(&self) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        let Some(root) = self.get_dict(&self.trailer, b"Root")? else { return Ok(out) };
        let Some(props) = self.get_dict(&root, b"OCProperties")? else { return Ok(out) };
        let Some(d) = self.get_dict(&props, b"D")? else { return Ok(out) };
        let refs = |o: Obj, out: &mut Vec<u32>| -> Result<()> {
            for o in o.array().unwrap_or(&[]) {
                if let Obj::Ref(n, _) = o {
                    out.add(*n)?;
                }
            }
            Ok(())
        };
        if self.get(&d, b"BaseState")?.is_name(b"OFF") {
            refs(self.get(&props, b"OCGs")?, &mut out)?;
            let mut on = Vec::new();
            refs(self.get(&d, b"ON")?, &mut on)?;
            self.fuel.burn(out.len().saturating_mul(on.len()) / 8)?;
            out.retain(|n| !on.contains(n));
        }
        refs(self.get(&d, b"OFF")?, &mut out)?;
        Ok(out)
    }

    // -----| pages |-----

    fn read_pages(&mut self) -> Result<()> {
        self.pages.clear();
        let root = self.get_dict(&self.trailer, b"Root")?.ok_or(Error::Damaged)?;
        let mut pages: Vec<PageRef> = Vec::new();
        // Depth first with a list of its own: a tree may be any shape.
        struct Node {
            obj: Obj,
            depth: u32,
            resources: Obj,
            media: Obj,
            crop: Obj,
            rotate: Obj,
        }
        let mut todo: Vec<Node> = Vec::new();
        let n = Obj::Null;
        todo.add(Node { obj: root.get(b"Pages").clone(), depth: 0, resources: n.clone(), media: n.clone(), crop: n.clone(), rotate: n })?;
        // Inner nodes already visited: a loop is cut.
        let mut seen: alloc::collections::BTreeSet<u32> = Default::default();
        while let Some(node) = todo.pop() {
            self.fuel.burn(4)?;
            if pages.len() >= MAX_PAGES {
                break;
            }
            let o = self.resolve(&node.obj)?;
            let Obj::Dict(d) = &o else { continue };
            let inherit = |key: &[u8], from: &Obj| match d.get(key) {
                Obj::Null => from.clone(),
                o => o.clone(),
            };
            let (resources, media, crop, rotate) =
                (inherit(b"Resources", &node.resources), inherit(b"MediaBox", &node.media), inherit(b"CropBox", &node.crop), inherit(b"Rotate", &node.rotate));
            let kids = self.get(d, b"Kids")?;
            match kids.array() {
                Some(kids) if !d.get(b"Type").is_name(b"Page") => {
                    if let Obj::Ref(n, _) = node.obj {
                        if !seen.insert(n) {
                            continue;
                        }
                    }
                    if node.depth >= 64 || todo.len() + kids.len() > 2 * MAX_PAGES {
                        continue;
                    }
                    self.fuel.burn(kids.len())?;
                    for k in kids.iter().rev() {
                        todo.add(Node {
                            obj: k.clone(),
                            depth: node.depth + 1,
                            resources: resources.clone(),
                            media: media.clone(),
                            crop: crop.clone(),
                            rotate: rotate.clone(),
                        })?;
                    }
                }
                _ => pages.add(PageRef { dict: node.obj, resources, media, crop, rotate })?,
            }
        }
        if pages.is_empty() && self.repaired {
            // No tree: every page object there is.
            for i in 0..self.xref.len() {
                let num = self.xref[i].0;
                let o = self.resolve(&Obj::Ref(num, 0))?;
                if let Obj::Dict(d) = &o {
                    if d.get(b"Type").is_name(b"Page") && pages.len() < MAX_PAGES {
                        let get = |k: &[u8]| d.get(k).clone();
                        pages.add(PageRef {
                            dict: Obj::Ref(num, 0),
                            resources: get(b"Resources"),
                            media: get(b"MediaBox"),
                            crop: get(b"CropBox"),
                            rotate: get(b"Rotate"),
                        })?;
                    }
                }
            }
        }
        self.pages = pages;
        Ok(())
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Page `index` (from 0).
    pub fn page(&self, index: usize) -> Result<Page> {
        let p = self.pages.get(index).ok_or(Error::Damaged)?;
        let dict = self.resolve(&p.dict)?.dict().cloned().unwrap_or_default();
        let resources = self.resolve(&p.resources)?.dict().cloned().unwrap_or_default();
        let good = |r: &[f64; 4]| r.iter().all(|v| v.abs() < 1.0e6) && r[2] - r[0] >= 1.0 && r[3] - r[1] >= 1.0;
        // US Letter, when there's no usable box.
        let media = self.rect(&p.media)?.filter(good).unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let crop = match self.rect(&p.crop)? {
            Some(c) => {
                let c = [c[0].max(media[0]), c[1].max(media[1]), c[2].min(media[2]), c[3].min(media[3])];
                if good(&c) { c } else { media }
            }
            None => media,
        };
        let rotate = self.resolve(&p.rotate)?.int().unwrap_or(0).rem_euclid(360) as i32 / 90 * 90;
        let unit = self.get(&dict, b"UserUnit")?.num().filter(|u| (0.1..=100.0).contains(u)).unwrap_or(1.0);
        Ok(Page { dict, resources, crop, rotate, unit })
    }

    /// The document's title, if it has one.
    pub fn title(&self) -> Result<Option<alloc::string::String>> {
        let Some(info) = self.get_dict(&self.trailer, b"Info")? else { return Ok(None) };
        let t = self.get(&info, b"Title")?;
        Ok(t.string().map(|s| text_string(&s[..s.len().min(512)])).filter(|s| !s.trim().is_empty()))
    }

    /// The page's contents: its streams, one after another.
    pub fn contents(&self, page: &Page) -> Result<Vec<u8>> {
        let o = self.get(&page.dict, b"Contents")?;
        match &o {
            Obj::Stream(s) => self.decode(s),
            Obj::Array(a) => {
                let mut v = Vec::new();
                for x in a.iter() {
                    let Obj::Stream(s) = self.resolve(x)? else { continue };
                    match self.decode(&s) {
                        Ok(part) => {
                            if v.len() + part.len() > self.limits.stream {
                                return Err(Error::Memory);
                            }
                            v.add_all(&part)?;
                            v.add(b'\n')?;
                        }
                        Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                        Err(_) => {}
                    }
                }
                Ok(v)
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// A filter that makes a picture, left for the caller.
#[derive(Debug, Clone, Copy)]
pub enum Tail {
    /// With the filter's ColorTransform.
    Jpeg(Option<i64>),
    /// One that isn't implemented.
    Other(&'static str),
}

fn copied(b: &[u8]) -> Result<Vec<u8>> {
    let mut v = room_for(b.len())?;
    v.extend_from_slice(b);
    Ok(v)
}

/// A text string: UTF-16 with a mark, UTF-8 with one, or Latin-1.
pub fn text_string(s: &[u8]) -> alloc::string::String {
    if let Some(u) = s.strip_prefix(&[0xFE, 0xFF]) {
        return char::decode_utf16(u.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]))).map(|r| r.unwrap_or('\u{FFFD}')).collect();
    }
    if let Some(u) = s.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return alloc::string::String::from_utf8_lossy(u).into_owned();
    }
    s.iter().map(|&b| b as char).collect()
}

pub fn find(d: &[u8], what: &[u8]) -> Option<usize> {
    let first = *what.first()?;
    let mut i = 0;
    while let Some(n) = d.get(i..)?.iter().position(|&b| b == first) {
        i += n;
        if d[i..].starts_with(what) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn rfind(d: &[u8], what: &[u8]) -> Option<usize> {
    (0..d.len()).rev().find(|&i| d[i..].starts_with(what))
}

/// The "12 0 " just before `at`: (number, generation, where it starts).
fn number_before(d: &[u8], at: usize) -> Option<(u32, u16, usize)> {
    let mut i = at;
    let mut num = |must_space: bool| -> Option<(u64, usize)> {
        let e = i;
        while i > 0 && is_space(d[i - 1]) {
            i -= 1;
        }
        if must_space && i == e {
            return None;
        }
        let end = i;
        while i > 0 && d[i - 1].is_ascii_digit() && end - i < 10 {
            i -= 1;
        }
        let s = core::str::from_utf8(&d[i..end]).ok()?;
        Some((s.parse().ok()?, i))
    };
    let (gen_, _) = num(false)?;
    let (n, start) = num(true)?;
    Some((u32::try_from(n).ok()?, u16::try_from(gen_).ok()?, start))
}
