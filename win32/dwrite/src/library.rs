//! Font files, the faces in them, and collections of families.
//!
//! The system collection is C:\FONTS and, after it, C:\FONTS\FALLBACK (CJK,
//! symbols, emoji). Those files are mapped, not read, and stay mapped.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::com::*;
use crate::dllrt::Lock;
use crate::font::Font;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn FindFirstFileW(name: *const u16, data: *mut u8) -> u64;
    fn FindNextFileW(find: u64, data: *mut u8) -> i32;
    fn FindClose(find: u64) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disposition: u32, flags: u32, template: u64) -> u64;
    fn GetFileSizeEx(file: u64, size: *mut i64) -> i32;
    fn GetFileTime(file: u64, created: *mut u64, accessed: *mut u64, written: *mut u64) -> i32;
    fn CreateFileMappingW(file: u64, sa: usize, protect: u32, hi: u32, lo: u32, name: *const u16) -> u64;
    fn MapViewOfFile(mapping: u64, access: u32, hi: u32, lo: u32, bytes: usize) -> *const u8;
    fn CloseHandle(h: u64) -> i32;
}

// -----| a file's bytes |-----

/// A mapped file: its bytes and last write time.
#[derive(Clone, Copy)]
pub struct Mapped {
    pub data: &'static [u8],
    pub written: u64,
}

struct MappedFile {
    path: Vec<u16>,
    file: Mapped,
}

/// Every file mapped so far, by path. They're never unmapped, so what's read
/// from them can be kept.
static FILES: Lock<Vec<MappedFile>> = Lock::new(Vec::new());

fn lower_units(s: &[u16]) -> Vec<u16> {
    s.iter().map(|&c| if (65..=90).contains(&c) { c + 32 } else { c }).collect()
}

/// `path` without its 0.
pub fn map_file(path: &[u16]) -> Option<Mapped> {
    let key = lower_units(path);
    if let Some(f) = FILES.lock().iter().find(|f| f.path == key) {
        return Some(f.file);
    }
    let name: Vec<u16> = path.iter().copied().chain([0]).collect();
    let file = unsafe {
        let h = CreateFileW(name.as_ptr(), 0x8000_0000, 1 | 4, 0, 3, 0, 0);
        if h == u64::MAX {
            return None;
        }
        let (mut size, mut written) = (0i64, 0u64);
        let known = GetFileSizeEx(h, &mut size) != 0 && GetFileTime(h, core::ptr::null_mut(), core::ptr::null_mut(), &mut written) != 0;
        let mapping = if known && size > 0 { CreateFileMappingW(h, 0, 2, 0, 0, core::ptr::null()) } else { 0 };
        CloseHandle(h);
        if mapping == 0 {
            return None;
        }
        let at = MapViewOfFile(mapping, 4, 0, 0, 0);
        CloseHandle(mapping);
        if at.is_null() {
            return None;
        }
        Mapped { data: core::slice::from_raw_parts(at, size as usize), written }
    };
    FILES.lock().push(MappedFile { path: key, file });
    Some(file)
}

/// What a font file is made from: a loader and the key it knows it by.
/// The bytes, once asked for, live as long as this does.
pub struct FileSource {
    pub loader: Held,
    pub key: Vec<u8>,
    bytes: Lock<Option<Result<Bytes, HResult>>>,
}

/// A whole font file: the loader's stream and the fragment it gave.
#[derive(Clone)]
struct Bytes(&'static [u8], #[allow(dead_code)] Option<Arc<Fragment>>);

struct Fragment {
    stream: Held,
    context: *mut (),
}
unsafe impl Send for Fragment {}
unsafe impl Sync for Fragment {}

impl Drop for Fragment {
    fn drop(&mut self) {
        unsafe { method::<unsafe extern "system" fn(*mut (), *mut ())>(self.stream.0, 4)(self.stream.0, self.context) };
    }
}

impl FileSource {
    pub fn new(loader: Held, key: Vec<u8>) -> Arc<FileSource> {
        Arc::new(FileSource { loader, key, bytes: Lock::new(None) })
    }

    pub fn local(path: &[u16], written: u64) -> Arc<FileSource> {
        let mut key = written.to_le_bytes().to_vec();
        key.extend(path.iter().chain([&0]).flat_map(|u| u.to_le_bytes()));
        Self::new(crate::file::local_loader(), key)
    }

    /// The path (without its 0) in a local file's key.
    pub fn path_of(key: &[u8]) -> Option<Vec<u16>> {
        let units: Vec<u16> = key.get(8..)?.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        (units.last() == Some(&0) && units.len() > 1).then(|| units[..units.len() - 1].to_vec())
    }

    /// The file's bytes. They're borrowed from this source, whatever the
    /// type says: whoever keeps them keeps the source too.
    pub fn data(&self) -> Result<&'static [u8], HResult> {
        if let Some(b) = &*self.bytes.lock() {
            return b.as_ref().map(|b| b.0).map_err(|&e| e);
        }
        // Not under the lock: the loader is the program's code.
        let made = unsafe { self.load() };
        let mut have = self.bytes.lock();
        have.get_or_insert(made).as_ref().map(|b| b.0).map_err(|&e| e)
    }

    unsafe fn load(&self) -> Result<Bytes, HResult> {
        if unsafe { crate::file::is_local(self.loader.0) } {
            let path = Self::path_of(&self.key).ok_or(E_INVALIDARG)?;
            return map_file(&path).map(|f| Bytes(f.data, None)).ok_or(DWRITE_E_FILENOTFOUND);
        }
        unsafe {
            let mut stream: *mut () = core::ptr::null_mut();
            let l = self.loader.0;
            let hr = method::<unsafe extern "system" fn(*mut (), *const u8, u32, *mut *mut ()) -> HResult>(l, 3)(l, self.key.as_ptr(), self.key.len() as u32, &mut stream);
            if hr < 0 || stream.is_null() {
                return Err(if hr < 0 { hr } else { E_FAIL });
            }
            let stream = Held(stream); // The reference is ours already.
            let mut size = 0u64;
            let hr = method::<unsafe extern "system" fn(*mut (), *mut u64) -> HResult>(stream.0, 5)(stream.0, &mut size);
            if hr < 0 {
                return Err(hr);
            }
            let (mut at, mut context): (*const u8, *mut ()) = (core::ptr::null(), core::ptr::null_mut());
            let hr = method::<unsafe extern "system" fn(*mut (), *mut *const u8, u64, u64, *mut *mut ()) -> HResult>(stream.0, 3)(stream.0, &mut at, 0, size, &mut context);
            if hr < 0 {
                return Err(hr);
            }
            if at.is_null() || size == 0 {
                return Err(DWRITE_E_FILEFORMAT);
            }
            Ok(Bytes(core::slice::from_raw_parts(at, size as usize), Some(Arc::new(Fragment { stream, context }))))
        }
    }
}

// -----| faces |-----

pub struct Face {
    pub font: Font,
    pub source: Arc<FileSource>,
    pub index: u32,
    pub stretch: u32,
    /// DWRITE_FONT_STYLE: 0 normal, 1 oblique, 2 italic.
    pub style: u32,
    pub fixed: bool,
    pub symbol: bool,
    /// The characters it has glyphs for, as ranges, once asked for.
    ranges: Lock<Option<Arc<Vec<(u32, u32)>>>>,
    /// Its `name` table, with the families it stands in for among its names.
    names: Option<Vec<u8>>,
}

/// `name` with `more` families added to the ones it gives, for the face of a
/// stand-in. Chromium looks for the family it asked for in the face's own
/// table, and won't have a face that doesn't name it. The names a face has
/// stay first: the others are under other kinds of English.
fn with_families(name: &[u8], more: impl Iterator<Item = &'static str>) -> Option<Vec<u8>> {
    // Records of platform, encoding, language, name id, length, offset.
    let strings = be16(name, 4) as usize;
    if name.len() < 6 || be16(name, 0) != 0 {
        return None;
    }
    let mut records: Vec<([u16; 4], Vec<u8>)> = Vec::new();
    for i in 0..be16(name, 2) as usize {
        let at = 6 + 12 * i;
        let from = strings + be16(name, at + 10) as usize;
        let text = name.get(from..from + be16(name, at + 8) as usize)?;
        records.push(([0, 2, 4, 6].map(|k| be16(name, at + k)), text.to_vec()));
    }
    // Windows, Unicode, the family (1); English as in the UK, Australia,
    // Canada, New Zealand, Ireland, South Africa, Jamaica, the Caribbean...
    const ENGLISH: [u16; 13] = [0x0809, 0x0C09, 0x1009, 0x1409, 0x1809, 0x1C09, 0x2009, 0x2409, 0x2809, 0x2C09, 0x3009, 0x3409, 0x4009];
    let mut any = false;
    for (family, language) in more.zip(ENGLISH) {
        records.push(([3, 1, language, 1], family.encode_utf16().flat_map(u16::to_be_bytes).collect()));
        any = true;
    }
    if !any {
        return None;
    }
    records.sort_by_key(|r| r.0);
    let start = 6 + 12 * records.len();
    let mut out: Vec<u8> = [0, records.len() as u16, start as u16].into_iter().flat_map(u16::to_be_bytes).collect();
    let mut at = 0usize;
    for (key, text) in &records {
        out.extend(key.iter().copied().chain([text.len() as u16, u16::try_from(at).ok()?]).flat_map(u16::to_be_bytes));
        at += text.len();
    }
    records.iter().for_each(|(_, text)| out.extend_from_slice(text));
    Some(out)
}

pub fn be16(d: &[u8], at: usize) -> u16 {
    d.get(at..at + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]))
}

pub fn be32(d: &[u8], at: usize) -> u32 {
    (be16(d, at) as u32) << 16 | be16(d, at + 2) as u32
}

impl Face {
    pub fn load(source: &Arc<FileSource>, index: u32) -> Result<Arc<Face>, HResult> {
        let data = source.data()?;
        let font = Font::parse_face(Cow::Borrowed(data), index).map_err(|_| DWRITE_E_FILEFORMAT)?;
        let os2 = font.table(b"OS/2").unwrap_or(&[]);
        let stretch = match be16(os2, 6) {
            w @ 1..=9 => w as u32,
            _ => 5,
        };
        let style = match font.italic {
            true if be16(os2, 62) & 0x200 != 0 => 1,
            true => 2,
            false => 0,
        };
        // PANOSE's proportion (monospaced) for Latin text faces, `post`'s
        // isFixedPitch.
        let fixed = os2.get(32) == Some(&2) && os2.get(35) == Some(&9) || be32(font.table(b"post").unwrap_or(&[]), 12) != 0;
        let symbol = Self::has_only_symbols(font.table(b"cmap").unwrap_or(&[]));
        let families = crate::font::STAND_INS.iter().filter(|(_, s)| *s == font.family).map(|(n, _)| *n);
        let names = with_families(font.table(b"name").unwrap_or(&[]), families);
        Ok(Arc::new(Face { font, source: source.clone(), index, stretch, style, fixed, symbol, ranges: Lock::new(None), names }))
    }

    /// The table `tag`, as programs are given it.
    pub fn table(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        match &self.names {
            Some(names) if tag == b"name" => Some(names),
            _ => self.font.table(tag),
        }
    }

    /// A (3, 0) character map and no Unicode one for Windows.
    fn has_only_symbols(cmap: &[u8]) -> bool {
        let has = |enc: u16| (0..be16(cmap, 2) as usize).any(|i| be16(cmap, 4 + 8 * i) == 3 && be16(cmap, 6 + 8 * i) == enc);
        has(0) && !has(1) && !has(10)
    }

    /// How many faces a file has, and whether it's a collection. None if it
    /// isn't a kind that's supported.
    pub fn count_in(data: &'static [u8]) -> Option<(u32, bool)> {
        let (count, collection) = if data.starts_with(b"ttcf") { (be32(data, 8), true) } else { (1, false) };
        (count > 0 && Font::parse_face(Cow::Borrowed(data), 0).is_ok()).then_some((count, collection))
    }

    pub fn has(&self, c: u32) -> bool {
        self.glyph(c) != 0
    }

    pub fn glyph(&self, c: u32) -> u16 {
        // Surrogates have no glyphs of their own.
        char::from_u32(c).map_or(0, |c| self.font.glyph_index(c))
    }

    /// Ranges (first, last) of the characters it has, in order.
    pub fn ranges(&self) -> Arc<Vec<(u32, u32)>> {
        if let Some(r) = &*self.ranges.lock() {
            return r.clone();
        }
        // The candidates: what its character maps' segments and groups cover.
        let cmap = self.font.table(b"cmap").unwrap_or(&[]);
        let mut spans: Vec<(u32, u32)> = Vec::new();
        for i in 0..(be16(cmap, 2) as usize).min(64) {
            let at = be32(cmap, 8 + 8 * i) as usize;
            let t = cmap.get(at..).unwrap_or(&[]);
            match be16(t, 0) {
                4 => {
                    let n = be16(t, 6) as usize / 2;
                    spans.extend((0..n).map(|k| (be16(t, 16 + 2 * n + 2 * k) as u32, be16(t, 14 + 2 * k) as u32)));
                }
                6 => spans.push((be16(t, 6) as u32, (be16(t, 6) as u32 + be16(t, 8) as u32).saturating_sub(1))),
                12 => spans.extend((0..(be32(t, 12) as usize).min(65536)).map(|k| (be32(t, 16 + 12 * k), be32(t, 20 + 12 * k)))),
                _ => {}
            }
        }
        spans.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::new();
        let mut next = 0;
        for (first, last) in spans {
            for c in first.max(next)..=last.min(0x10FFFF) {
                next = c + 1;
                if self.has(c) {
                    match out.last_mut() {
                        Some(r) if r.1 + 1 == c => r.1 = c,
                        _ => out.push((c, c)),
                    }
                }
            }
        }
        let made = Arc::new(out);
        *self.ranges.lock() = Some(made.clone());
        made
    }
}

// -----| collections |-----

pub struct Family {
    pub name: String,
    /// Into the collection's faces.
    pub faces: Vec<usize>,
}

pub struct Collection {
    pub faces: Vec<Arc<Face>>,
    pub families: Vec<Family>,
}

pub fn same_name(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

impl Collection {
    pub fn of(faces: Vec<Arc<Face>>) -> Collection {
        let mut families: Vec<Family> = Vec::new();
        for (i, f) in faces.iter().enumerate() {
            match families.iter_mut().find(|m| same_name(&m.name, &f.font.family)) {
                Some(m) => m.faces.push(i),
                None => families.push(Family { name: f.font.family.clone(), faces: alloc::vec![i] }),
            }
        }
        Collection { faces, families }
    }

    /// The family called `name`, or the one that stands in for it.
    pub fn find(&self, name: &str) -> Option<usize> {
        let named = |name: &str| self.families.iter().position(|f| same_name(&f.name, name));
        named(name).or_else(|| named(crate::font::stand_in(name)?))
    }

    /// A family's faces, the best match first: by width, then slant, then
    /// weight (as CSS and DirectWrite order them).
    pub fn ranked(&self, family: usize, weight: u32, stretch: u32, style: u32) -> Vec<usize> {
        let mut list = self.families[family].faces.clone();
        list.sort_by_key(|&i| {
            let f = &self.faces[i];
            let slant = match (style, f.style) {
                (a, b) if a == b => 0,
                (1, 2) | (2, 1) => 1,
                _ => 2,
            };
            let w = f.font.weight as i32 - weight as i32;
            // Of two as far away, bold text wants the bolder one.
            let side = if weight > 500 { w < 0 } else { w > 0 };
            (f.stretch.abs_diff(stretch), slant, w.abs(), side)
        });
        list
    }
}

/// The font files in a folder ("C:\FONTS\", ended by its slash), by name.
fn files_in(folder: &str) -> Vec<Vec<u16>> {
    let folder: Vec<u16> = folder.encode_utf16().collect();
    let mut names: Vec<Vec<u16>> = Vec::new();
    for kind in ["*.ttf", "*.ttc"] {
        let pattern: Vec<u16> = folder.iter().copied().chain(kind.encode_utf16()).chain([0]).collect();
        let mut find = [0u8; 592]; // WIN32_FIND_DATAW: the name at 44.
        let h = unsafe { FindFirstFileW(pattern.as_ptr(), find.as_mut_ptr()) };
        if h == u64::MAX {
            continue;
        }
        loop {
            let name = (0..260).map(|i| u16::from_le_bytes([find[44 + 2 * i], find[45 + 2 * i]])).take_while(|&c| c != 0);
            names.push(folder.iter().copied().chain(name).collect());
            if unsafe { FindNextFileW(h, find.as_mut_ptr()) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
    }
    names.sort_by_key(|n| lower_units(n));
    names
}

static SYSTEM: Lock<Option<Arc<Collection>>> = Lock::new(None);

/// The system's fonts, read the first time they're asked for.
pub fn system() -> Arc<Collection> {
    if let Some(c) = &*SYSTEM.lock() {
        return c.clone();
    }
    let mut faces = Vec::new();
    for path in ["C:\\FONTS\\", "C:\\FONTS\\LIBERATION\\", "C:\\FONTS\\FALLBACK\\"].iter().flat_map(|f| files_in(f)) {
        let Some(file) = map_file(&path) else { continue };
        let count = if file.data.starts_with(b"ttcf") { be32(file.data, 8).min(64) } else { 1 };
        let source = FileSource::local(&path, file.written);
        faces.extend((0..count).filter_map(|i| Face::load(&source, i).ok()));
    }
    let made = Arc::new(Collection::of(faces));
    // Whoever was first keeps the one all share.
    SYSTEM.lock().get_or_insert(made).clone()
}
