//! IDWriteFontFace4 and IDWriteFontFaceReference: a face's tables, metrics,
//! glyphs and outlines.
//!
//! Outlines aren't hinted, so the metrics for GDI's look are the plain ones,
//! and every size recommends smooth drawing.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::collection::{give_string, information, Strings};
use crate::com::*;
use crate::file::{FontFile, FILE};
use crate::library::{be16, be32, Face};

pub struct Sized {
    pub face: Arc<Face>,
    /// DWRITE_FONT_SIMULATIONS: 1 bold, 2 slanted.
    pub simulations: u32,
}
pub type FaceObj = Obj<Sized>;

static FACE_VTBL: Vtbl<53> = vtbl![
    face_type, files, index, simulations, is_symbol, get_metrics, glyph_count, glyph_metrics, glyph_indices, font_table, release_table,
    run_outline, recommended_mode, gdi_metrics, gdi_glyph_metrics,
    // IDWriteFontFace1
    get_metrics1, gdi_metrics1, caret_metrics, unicode_ranges, is_fixed, advances, gdi_advances, kerning, has_kerning,
    recommended_mode1, vertical_variants, has_vertical,
    // IDWriteFontFace2
    is_colour, palette_count, palette_entry_count, palette_entries, recommended_mode2,
    // IDWriteFontFace3
    reference, get_panose, weight, stretch, style, family_names, face_names, get_information, has_character, recommended_mode2,
    character_local, glyph_local, are_local, are_local,
    // IDWriteFontFace4
    glyph_formats_at, face_formats, glyph_image, release_image,
];
pub static FACE: Kind = Kind::of::<Sized, 53>(
    &[
        Guid(0x5f49804d, 0x7024, 0x4d43, [0xbf, 0xa9, 0xd2, 0x59, 0x84, 0xf5, 0x38, 0x49]),
        Guid(0xa71efdb4, 0x9fdb, 0x4838, [0xad, 0x90, 0xcf, 0xc3, 0xbe, 0x8c, 0x3d, 0xaf]),
        Guid(0xd8b768ff, 0x64bc, 0x4e66, [0x98, 0x2b, 0xec, 0x8e, 0x87, 0xf6, 0x93, 0xf7]),
        Guid(0xd37d7598, 0x09be, 0x4222, [0xa2, 0x36, 0x20, 0x81, 0x34, 0x1c, 0xc1, 0xf2]),
        Guid(0x27f2a904, 0x4eb8, 0x441d, [0x96, 0x78, 0x05, 0x63, 0xf5, 0x3e, 0x3e, 0x2f]),
    ],
    &FACE_VTBL,
);

pub unsafe fn of<'a>(p: *const ()) -> Option<&'a Sized> {
    unsafe { is(p, &FACE).then(|| &(*(p as *const FaceObj)).body) }
}

pub unsafe fn give_face(out: *mut *mut FaceObj, face: Arc<Face>, simulations: u32) -> HResult {
    unsafe { give(out, &FACE, Sized { face, simulations }) }
}

// -----| what it is |-----

unsafe extern "system" fn face_type(this: &FaceObj) -> u32 {
    let collection = this.body.face.source.data().is_ok_and(|d| d.starts_with(b"ttcf"));
    1 + collection as u32
}

/// How many files (one), or the files themselves.
unsafe extern "system" fn files(this: &FaceObj, count: *mut u32, out: *mut *mut FontFile) -> HResult {
    if count.is_null() {
        return E_POINTER;
    }
    unsafe {
        if out.is_null() {
            *count = 1;
            return S_OK;
        }
        if *count < 1 {
            return E_NOT_SUFFICIENT_BUFFER;
        }
        *count = 1;
        give(out, &FILE, this.body.face.source.clone())
    }
}

unsafe extern "system" fn index(this: &FaceObj) -> u32 {
    this.body.face.index
}
unsafe extern "system" fn simulations(this: &FaceObj) -> u32 {
    this.body.simulations
}
unsafe extern "system" fn is_symbol(this: &FaceObj) -> i32 {
    this.body.face.symbol as i32
}
unsafe extern "system" fn is_fixed(this: &FaceObj) -> i32 {
    this.body.face.fixed as i32
}
unsafe extern "system" fn weight(this: &FaceObj) -> u32 {
    this.body.face.font.weight as u32
}
unsafe extern "system" fn stretch(this: &FaceObj) -> u32 {
    this.body.face.stretch
}
unsafe extern "system" fn style(this: &FaceObj) -> u32 {
    this.body.face.style
}
unsafe extern "system" fn family_names(this: &FaceObj, out: *mut *mut Strings) -> HResult {
    unsafe { give_string(out, this.body.face.font.family.clone()) }
}
unsafe extern "system" fn face_names(this: &FaceObj, out: *mut *mut Strings) -> HResult {
    unsafe { give_string(out, this.body.face.font.subfamily.clone()) }
}
unsafe extern "system" fn get_information(this: &FaceObj, id: u32, out: *mut *mut Strings, exists: *mut i32) -> HResult {
    unsafe { information(&this.body.face, id, out, exists) }
}

pub fn panose(face: &Face) -> [u8; 10] {
    face.font.table(b"OS/2").and_then(|t| t.get(32..42)).map_or([0; 10], |p| p.try_into().unwrap())
}
unsafe extern "system" fn get_panose(this: &FaceObj, out: *mut [u8; 10]) {
    unsafe { *out = panose(&this.body.face) };
}

// -----| tables |-----

/// Points into the file, or what the face made of it, which it keeps:
/// nothing to release.
unsafe extern "system" fn font_table(this: &FaceObj, tag: u32, data: *mut *const u8, size: *mut u32, context: *mut *mut (), exists: *mut i32) -> HResult {
    if data.is_null() || size.is_null() || context.is_null() || exists.is_null() {
        return E_POINTER;
    }
    let t = this.body.face.table(&tag.to_le_bytes());
    unsafe {
        *data = t.map_or(core::ptr::null(), |t| t.as_ptr());
        *size = t.map_or(0, |t| t.len() as u32);
        *context = core::ptr::null_mut();
        *exists = t.is_some() as i32;
    }
    S_OK
}
unsafe extern "system" fn release_table(_this: *mut (), _context: *mut ()) {}

// -----| metrics |-----

/// DWRITE_FONT_METRICS
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Metrics {
    em: u16,
    ascent: u16,
    descent: u16,
    line_gap: i16,
    cap_height: u16,
    x_height: u16,
    underline: i16,
    underline_size: u16,
    strike: i16,
    strike_size: u16,
}

/// DWRITE_FONT_METRICS1
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Metrics1 {
    pub base: Metrics,
    /// Left, top, right, bottom.
    glyph_box: [i16; 4],
    /// Position x, y and size x, y of subscripts, then superscripts.
    scripts: [i16; 8],
    typographic: i32,
}

pub fn metrics(face: &Face) -> Metrics1 {
    let f = &face.font;
    let (os2, hhea) = (f.table(b"OS/2").unwrap_or(&[]), f.table(b"hhea").unwrap_or(&[]));
    let (post, head) = (f.table(b"post").unwrap_or(&[]), f.table(b"head").unwrap_or(&[]));
    let i = |t: &[u8], at: usize| be16(t, at) as i16;
    let typographic = os2.len() >= 78 && be16(os2, 62) & 0x80 != 0;
    // The typographic heights if the font says to use them, else Windows' own,
    // with what the line gap has beyond them.
    let (ascent, descent, line_gap) = if typographic {
        (i(os2, 68) as i32, -(i(os2, 70) as i32), i(os2, 72) as i32)
    } else {
        let h = (i(hhea, 4) as i32, -(i(hhea, 6) as i32), i(hhea, 8) as i32);
        if os2.len() >= 78 && be16(os2, 74) | be16(os2, 76) != 0 {
            let (a, d) = (be16(os2, 74) as i32, be16(os2, 76) as i32);
            (a, d, (h.2 - (a + d - h.0 - h.1)).max(0))
        } else {
            h
        }
    };
    Metrics1 {
        base: Metrics {
            em: f.units_per_em,
            ascent: ascent as u16,
            descent: descent as u16,
            line_gap: line_gap as i16,
            cap_height: f.cap_height as u16,
            x_height: f.x_height as u16,
            underline: i(post, 8),
            underline_size: be16(post, 10),
            strike: i(os2, 28),
            strike_size: be16(os2, 26),
        },
        glyph_box: [i(head, 36), i(head, 42), i(head, 40), i(head, 38)],
        scripts: [i(os2, 14), -i(os2, 16), i(os2, 10), i(os2, 12), i(os2, 22), i(os2, 24), i(os2, 18), i(os2, 20)],
        typographic: typographic as i32,
    }
}

unsafe extern "system" fn get_metrics(this: &FaceObj, out: *mut Metrics) {
    unsafe { *out = metrics(&this.body.face).base };
}
unsafe extern "system" fn get_metrics1(this: &FaceObj, out: *mut Metrics1) {
    unsafe { *out = metrics(&this.body.face) };
}
unsafe extern "system" fn gdi_metrics(this: &FaceObj, _em: f32, _per_dip: f32, _transform: *const Matrix, out: *mut Metrics) -> HResult {
    unsafe { *out = metrics(&this.body.face).base };
    S_OK
}
unsafe extern "system" fn gdi_metrics1(this: &FaceObj, _em: f32, _per_dip: f32, _transform: *const Matrix, out: *mut Metrics1) -> HResult {
    unsafe { *out = metrics(&this.body.face) };
    S_OK
}
unsafe extern "system" fn caret_metrics(this: &FaceObj, out: *mut [i16; 3]) {
    let hhea = this.body.face.font.table(b"hhea").unwrap_or(&[]);
    unsafe { *out = [18, 20, 22].map(|at| be16(hhea, at) as i16) };
}

/// DWRITE_GLYPH_METRICS
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GlyphMetrics {
    left: i32,
    advance: u32,
    right: i32,
    top: i32,
    height: u32,
    bottom: i32,
    origin_y: i32,
}

fn metrics_of(face: &Face, m: &Metrics, gid: u16) -> GlyphMetrics {
    let advance = face.font.advance(gid) as i32;
    let o = face.font.outline(gid).filter(|o| !o.pts.is_empty());
    let (x0, y0, x1, y1) = o.map_or((0, 0, 0, 0), |o| {
        o.pts.iter().fold((i32::MAX, i32::MAX, i32::MIN, i32::MIN), |b, p| (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1)))
    });
    // With no vertical metrics of its own, a glyph is as high as the line.
    let (origin, height) = (m.ascent as i32, m.ascent as i32 + m.descent as i32);
    GlyphMetrics { left: x0, advance: advance as u32, right: advance - x1, top: origin - y1, height: height as u32, bottom: height - (origin - y0), origin_y: origin }
}

unsafe fn all_metrics(this: &FaceObj, ids: *const u16, count: u32, out: *mut GlyphMetrics) -> HResult {
    let face = &this.body.face;
    let m = metrics(face).base;
    for i in 0..count as usize {
        let gid = unsafe { *ids.add(i) };
        if gid >= face.font.num_glyphs() {
            return E_INVALIDARG;
        }
        unsafe { *out.add(i) = metrics_of(face, &m, gid) };
    }
    S_OK
}
unsafe extern "system" fn glyph_metrics(this: &FaceObj, ids: *const u16, count: u32, out: *mut GlyphMetrics, _sideways: i32) -> HResult {
    unsafe { all_metrics(this, ids, count, out) }
}
unsafe extern "system" fn gdi_glyph_metrics(this: &FaceObj, _em: f32, _per_dip: f32, _transform: *const Matrix, _natural: i32, ids: *const u16, count: u32, out: *mut GlyphMetrics, _sideways: i32) -> HResult {
    unsafe { all_metrics(this, ids, count, out) }
}

unsafe fn all_advances(this: &FaceObj, count: u32, ids: *const u16, out: *mut i32, sideways: i32) -> HResult {
    let m = metrics(&this.body.face).base;
    for i in 0..count as usize {
        let a = if sideways != 0 { m.ascent as i32 + m.descent as i32 } else { this.body.face.font.advance(unsafe { *ids.add(i) }) as i32 };
        unsafe { *out.add(i) = a };
    }
    S_OK
}
unsafe extern "system" fn advances(this: &FaceObj, count: u32, ids: *const u16, out: *mut i32, sideways: i32) -> HResult {
    unsafe { all_advances(this, count, ids, out, sideways) }
}
unsafe extern "system" fn gdi_advances(this: &FaceObj, _em: f32, _per_dip: f32, _transform: *const Matrix, _natural: i32, sideways: i32, count: u32, ids: *const u16, out: *mut i32) -> HResult {
    unsafe { all_advances(this, count, ids, out, sideways) }
}

/// Pairs from the `kern` table alone, as documented (a `kern` feature is the
/// text engine's to apply).
unsafe extern "system" fn kerning(this: &FaceObj, count: u32, ids: *const u16, out: *mut i32) -> HResult {
    for i in 0..count as usize {
        let k = if i + 1 < count as usize && has_kern_table(&this.body.face) { unsafe { this.body.face.font.kern(*ids.add(i), *ids.add(i + 1)) } } else { 0 };
        unsafe { *out.add(i) = k };
    }
    S_OK
}
fn has_kern_table(face: &Face) -> bool {
    face.font.table(b"kern").is_some() && face.font.table(b"GPOS").is_none()
}
unsafe extern "system" fn has_kerning(this: &FaceObj) -> i32 {
    has_kern_table(&this.body.face) as i32
}

// -----| characters and glyphs |-----

unsafe extern "system" fn glyph_count(this: &FaceObj) -> u16 {
    this.body.face.font.num_glyphs()
}
unsafe extern "system" fn glyph_indices(this: &FaceObj, chars: *const u32, count: u32, out: *mut u16) -> HResult {
    if count != 0 && (chars.is_null() || out.is_null()) {
        return E_POINTER;
    }
    for i in 0..count as usize {
        unsafe { *out.add(i) = this.body.face.glyph(*chars.add(i)) };
    }
    S_OK
}
unsafe extern "system" fn has_character(this: &FaceObj, c: u32) -> i32 {
    this.body.face.has(c) as i32
}

pub unsafe fn give_ranges(face: &Face, max: u32, out: *mut [u32; 2], count: *mut u32) -> HResult {
    if count.is_null() || out.is_null() && max != 0 {
        return E_INVALIDARG;
    }
    let ranges = face.ranges();
    unsafe {
        *count = ranges.len() as u32;
        for (i, r) in ranges.iter().take(max as usize).enumerate() {
            *out.add(i) = [r.0, r.1];
        }
    }
    if ranges.len() > max as usize { E_NOT_SUFFICIENT_BUFFER } else { S_OK }
}
unsafe extern "system" fn unicode_ranges(this: &FaceObj, max: u32, out: *mut [u32; 2], count: *mut u32) -> HResult {
    unsafe { give_ranges(&this.body.face, max, out, count) }
}

/// Vertical forms (the `vert` feature) aren't looked up: none.
unsafe extern "system" fn vertical_variants(_this: *mut (), count: u32, ids: *const u16, out: *mut u16) -> HResult {
    unsafe { core::ptr::copy(ids, out, count as usize) };
    S_OK
}
unsafe extern "system" fn has_vertical(_this: *mut ()) -> i32 {
    0
}

/// Everything is on this computer.
unsafe extern "system" fn character_local(this: &FaceObj, c: u32) -> i32 {
    this.body.face.has(c) as i32
}
unsafe extern "system" fn glyph_local(this: &FaceObj, gid: u16) -> i32 {
    (gid < this.body.face.font.num_glyphs()) as i32
}
unsafe extern "system" fn are_local(_this: *mut (), _list: *const u16, _count: u32, _enqueue: i32, out: *mut i32) -> HResult {
    unsafe { *out = 1 };
    S_OK
}

// -----| outlines |-----

/// DWRITE_MATRIX: m11, m12, m21, m22, dx, dy.
pub type Matrix = [f32; 6];

fn sqrt(x: f32) -> f32 {
    use core::arch::x86_64::{_mm_cvtss_f32, _mm_set_ss, _mm_sqrt_ss};
    unsafe { _mm_cvtss_f32(_mm_sqrt_ss(_mm_set_ss(x))) }
}

/// A glyph's contours in font units, with the simulations applied.
pub struct Shape {
    pub pts: Vec<(f32, f32, bool)>,
    pub ends: Vec<usize>,
}

pub fn shape(s: &Sized, gid: u16) -> Option<Shape> {
    let o = s.face.font.outline(gid)?;
    let mut pts: Vec<(f32, f32, bool)> = o.pts.iter().map(|p| (p.0 as f32, p.1 as f32, p.2)).collect();
    if s.simulations & 1 != 0 {
        let by = s.face.font.units_per_em as f32 / 50.0;
        let mut start = 0;
        for &e in &o.ends {
            if e >= pts.len() || e < start {
                return None;
            }
            embolden(&mut pts[start..=e], by);
            start = e + 1;
        }
    }
    if s.simulations & 2 != 0 {
        // Slanted 20 degrees.
        pts.iter_mut().for_each(|p| p.0 += p.1 * 0.363_97);
    }
    Some(Shape { pts, ends: o.ends })
}

/// Move each point of a contour outward by `by`, along the bisector of its
/// two edges. (TrueType contours go clockwise, their outside on the left.)
fn embolden(c: &mut [(f32, f32, bool)], by: f32) {
    let old = c.to_vec();
    let n = old.len();
    let toward = |a: usize, b: usize| {
        let (x, y) = (old[b].0 - old[a].0, old[b].1 - old[a].1);
        let len = sqrt(x * x + y * y);
        (len > 0.0).then(|| (x / len, y / len))
    };
    for i in 0..n {
        // The nearest neighbours that aren't at the same place.
        let Some(into) = (1..n).find_map(|k| toward((i + n - k) % n, i)) else { return };
        let Some(out) = (1..n).find_map(|k| toward(i, (i + k) % n)) else { return };
        let (x, y) = (-(into.1 + out.1), into.0 + out.0);
        // How far along the bisector both edges have moved by `by`; not
        // without end at a sharp corner.
        let scale = by / (1.0 + into.0 * out.0 + into.1 * out.1).max(0.25);
        c[i].0 += x * scale;
        c[i].1 += y * scale;
    }
}

/// DWRITE_GLYPH_RUN
#[repr(C)]
pub struct Run {
    pub face: *mut (),
    pub em: f32,
    pub count: u32,
    pub ids: *const u16,
    pub advances: *const f32,
    /// Advance and ascender offsets.
    pub offsets: *const [f32; 2],
    pub sideways: i32,
    pub level: u32,
}

/// Where each glyph's origin goes, in ems-scaled units (y downward).
pub unsafe fn places(face: &Face, run: &Run) -> Vec<(u16, f32, f32)> {
    let scale = run.em / face.font.units_per_em as f32;
    let backward = run.level & 1 != 0;
    let mut pen = 0.0f32;
    (0..run.count as usize)
        .map(|i| unsafe {
            let gid = *run.ids.add(i);
            let advance = if run.advances.is_null() { face.font.advance(gid) as f32 * scale } else { *run.advances.add(i) };
            let [along, up] = if run.offsets.is_null() { [0.0, 0.0] } else { *run.offsets.add(i) };
            let at = if backward {
                pen -= advance;
                (gid, pen - along, -up)
            } else {
                pen += advance;
                (gid, pen - advance + along, -up)
            };
            at
        })
        .collect()
}

const SIDEWAYS: &[u8] = b"[DWRITE] sideways glyph runs aren't implemented yet\n\0";

pub fn no_sideways() -> HResult {
    say(SIDEWAYS);
    E_NOTIMPL
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Point(f32, f32);

/// ID2D1SimplifiedGeometrySink, which the program makes. Points go by value,
/// two floats in one register.
struct Sink(*mut ());
impl Sink {
    unsafe fn fill_mode(&self, mode: u32) {
        unsafe { method::<unsafe extern "system" fn(*mut (), u32)>(self.0, 3)(self.0, mode) }
    }
    unsafe fn begin(&self, p: Point) {
        unsafe { method::<unsafe extern "system" fn(*mut (), Point, u32)>(self.0, 5)(self.0, p, 0) }
    }
    unsafe fn line(&self, p: Point) {
        unsafe { method::<unsafe extern "system" fn(*mut (), *const Point, u32)>(self.0, 6)(self.0, &p, 1) }
    }
    /// A quadratic curve, as the cubic it's the same as.
    unsafe fn curve(&self, a: Point, c: Point, b: Point) {
        let third = |p: Point| Point(p.0 + (c.0 - p.0) * 2.0 / 3.0, p.1 + (c.1 - p.1) * 2.0 / 3.0);
        let cubic = [third(a), third(b), b];
        unsafe { method::<unsafe extern "system" fn(*mut (), *const [Point; 3], u32)>(self.0, 7)(self.0, &cubic, 1) }
    }
    unsafe fn end(&self) {
        unsafe { method::<unsafe extern "system" fn(*mut (), u32)>(self.0, 8)(self.0, 1) }
    }
}

unsafe extern "system" fn run_outline(this: &FaceObj, em: f32, ids: *const u16, advances: *const f32, offsets: *const [f32; 2], count: u32, sideways: i32, backward: i32, sink: *mut ()) -> HResult {
    if sink.is_null() || count != 0 && ids.is_null() {
        return E_INVALIDARG;
    }
    if sideways != 0 {
        return no_sideways();
    }
    let s = &this.body;
    let run = Run { face: core::ptr::null_mut(), em, count, ids, advances, offsets, sideways, level: backward as u32 };
    let scale = em / s.face.font.units_per_em as f32;
    let sink = Sink(sink);
    unsafe {
        sink.fill_mode(1); // Winding.
        for (gid, x, y) in places(&s.face, &run) {
            let Some(o) = shape(s, gid) else { return DWRITE_E_FILEFORMAT };
            let mut start = 0;
            for &e in &o.ends {
                let Some(c) = o.pts.get(start..=e) else { return DWRITE_E_FILEFORMAT };
                start = e + 1;
                contour(&sink, c, |p| Point(x + p.0 * scale, y - p.1 * scale));
            }
        }
    }
    S_OK
}

/// One TrueType contour: between two points off the curve there's one on it,
/// halfway.
unsafe fn contour(sink: &Sink, c: &[(f32, f32, bool)], at: impl Fn((f32, f32, bool)) -> Point) {
    if c.len() < 2 {
        return;
    }
    let half = |a: Point, b: Point| Point((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let first = c.iter().position(|p| p.2);
    let start = first.map_or_else(|| half(at(c[0]), at(c[c.len() - 1])), |i| at(c[i]));
    let skip = first.map_or(0, |i| i + 1);
    let left = c.len() - first.is_some() as usize;
    let (mut now, mut control) = (start, None);
    unsafe {
        sink.begin(start);
        for k in 0..left {
            let p = c[(skip + k) % c.len()];
            let q = at(p);
            match (control, p.2) {
                (None, true) => {
                    sink.line(q);
                    now = q;
                }
                (None, false) => control = Some(q),
                (Some(b), on) => {
                    let to = if on { q } else { half(b, q) };
                    sink.curve(now, b, to);
                    now = to;
                    control = (!on).then_some(q);
                }
            }
        }
        if let Some(b) = control {
            sink.curve(now, b, start);
        }
        sink.end();
    }
}

// -----| how to draw it |-----

/// Smooth in both directions, or as outlines when it's big.
fn mode_for(em: f32) -> u32 {
    if em > 256.0 { 6 } else { 5 }
}
unsafe extern "system" fn recommended_mode(_this: *mut (), em: f32, per_dip: f32, _measuring: u32, _params: *mut (), out: *mut u32) -> HResult {
    unsafe { *out = mode_for(em * per_dip) };
    S_OK
}
unsafe extern "system" fn recommended_mode1(_this: *mut (), em: f32, dpi_x: f32, dpi_y: f32, _transform: *const Matrix, _sideways: i32, _threshold: u32, _measuring: u32, out: *mut u32) -> HResult {
    unsafe { *out = mode_for(em * dpi_x.max(dpi_y) / 96.0) };
    S_OK
}
unsafe extern "system" fn recommended_mode2(_this: *mut (), em: f32, dpi_x: f32, dpi_y: f32, _transform: *const Matrix, _sideways: i32, _threshold: u32, _measuring: u32, _params: *mut (), out: *mut u32, grid: *mut u32) -> HResult {
    unsafe {
        *out = mode_for(em * dpi_x.max(dpi_y) / 96.0);
        *grid = 1; // DWRITE_GRID_FIT_MODE_DISABLED
    }
    S_OK
}

// -----| colour |-----

unsafe extern "system" fn is_colour(this: &FaceObj) -> i32 {
    this.body.face.font.is_colour() as i32
}
/// Palettes are for layered (COLR) glyphs, which aren't drawn.
unsafe extern "system" fn palette_count(_this: *mut ()) -> u32 {
    0
}
unsafe extern "system" fn palette_entry_count(_this: *mut ()) -> u32 {
    0
}
unsafe extern "system" fn palette_entries(_this: *mut (), _palette: u32, _first: u32, _count: u32, _out: *mut [f32; 4]) -> HResult {
    DWRITE_E_NOCOLOR
}

const FORMAT_TRUETYPE: u32 = 1;
const FORMAT_PNG: u32 = 0x10;

unsafe extern "system" fn glyph_formats_at(this: &FaceObj, gid: u16, _first: u32, _last: u32, out: *mut u32) -> HResult {
    let f = &this.body.face.font;
    let png = f.bitmap(gid, 0).is_some();
    let outline = f.outline(gid).is_some_and(|o| !o.pts.is_empty());
    unsafe { *out = png as u32 * FORMAT_PNG | outline as u32 * FORMAT_TRUETYPE };
    S_OK
}
unsafe extern "system" fn face_formats(this: &FaceObj) -> u32 {
    let f = &this.body.face.font;
    f.is_colour() as u32 * FORMAT_PNG | f.table(b"glyf").is_some() as u32 * FORMAT_TRUETYPE
}

/// DWRITE_GLYPH_IMAGE_DATA
#[repr(C)]
pub struct GlyphImage {
    data: *const u8,
    size: u32,
    id: u32,
    em: u32,
    pixels: [u32; 2],
    /// Where the glyph's origin is in the picture, for horizontal text from
    /// the left and from the right, and vertical from the top and the bottom.
    origins: [[i32; 2]; 4],
}

unsafe extern "system" fn glyph_image(this: &FaceObj, gid: u16, ppem: u32, format: u32, out: *mut GlyphImage, context: *mut *mut ()) -> HResult {
    if out.is_null() || context.is_null() {
        return E_POINTER;
    }
    let f = &this.body.face.font;
    unsafe {
        core::ptr::write_bytes(out, 0, 1);
        *context = core::ptr::null_mut();
    }
    if format != FORMAT_PNG {
        return E_INVALIDARG;
    }
    let Some(b) = f.bitmap(gid, ppem) else { return S_OK };
    let Some(png) = f.png(&b) else { return DWRITE_E_FILEFORMAT };
    // IHDR comes first: the width at 16, the height at 20.
    let (w, h) = (be32(png, 16), be32(png, 20));
    let advance = f.advance(gid) as i32 * b.ppem as i32 / f.units_per_em as i32;
    let (x, y) = (-b.bearing_x, b.bearing_y);
    unsafe {
        *out = GlyphImage {
            data: png.as_ptr(),
            size: png.len() as u32,
            id: gid as u32,
            em: b.ppem as u32,
            pixels: [w, h],
            origins: [[x, y], [x + advance, y], [x + advance / 2, 0], [x + advance / 2, h as i32]],
        };
    }
    S_OK
}
unsafe extern "system" fn release_image(_this: *mut (), _context: *mut ()) {}

// -----| references |-----

pub type Reference = Obj<Sized>;

static REFERENCE_VTBL: Vtbl<17> = vtbl![
    reference_face, reference_face_simulated, reference_equals, index, simulations, reference_file, reference_size, reference_size, reference_time,
    reference_locality, enqueue, enqueue, enqueue, enqueue,
];
static REFERENCE: Kind =
    Kind::of::<Sized, 17>(&[Guid(0x5e7fa7ca, 0xdde3, 0x424c, [0x89, 0xf0, 0x9f, 0xcd, 0x6f, 0xed, 0x58, 0xcd])], &REFERENCE_VTBL);

pub unsafe fn give_reference(out: *mut *mut Reference, face: Arc<Face>, simulations: u32) -> HResult {
    unsafe { give(out, &REFERENCE, Sized { face, simulations }) }
}
unsafe extern "system" fn reference(this: &FaceObj, out: *mut *mut Reference) -> HResult {
    unsafe { give_reference(out, this.body.face.clone(), this.body.simulations) }
}
unsafe extern "system" fn reference_face(this: &Reference, out: *mut *mut FaceObj) -> HResult {
    unsafe { give_face(out, this.body.face.clone(), this.body.simulations) }
}
unsafe extern "system" fn reference_face_simulated(this: &Reference, simulations: u32, out: *mut *mut FaceObj) -> HResult {
    unsafe { give_face(out, this.body.face.clone(), simulations) }
}
unsafe extern "system" fn reference_equals(this: &Reference, other: *mut ()) -> i32 {
    if !unsafe { is(other, &REFERENCE) } {
        return 0;
    }
    let (a, b) = (&this.body, unsafe { &(*(other as *const Reference)).body });
    (a.simulations == b.simulations && a.face.index == b.face.index && a.face.source.key == b.face.source.key && a.face.source.loader.0 == b.face.source.loader.0) as i32
}
unsafe extern "system" fn reference_file(this: &Reference, out: *mut *mut FontFile) -> HResult {
    unsafe { give(out, &FILE, this.body.face.source.clone()) }
}
unsafe extern "system" fn reference_size(this: &Reference) -> u64 {
    this.body.face.source.data().map_or(0, |d| d.len() as u64)
}
unsafe extern "system" fn reference_time(this: &Reference, out: *mut u64) -> HResult {
    let s = &this.body.face.source;
    if !unsafe { crate::file::is_local(s.loader.0) } {
        return E_NOTIMPL;
    }
    unsafe { core::ptr::write_unaligned(out, u64::from_le_bytes(s.key[..8].try_into().unwrap())) };
    S_OK
}
unsafe extern "system" fn reference_locality(_this: *mut ()) -> u32 {
    3
}
/// It's all here: nothing to download.
unsafe extern "system" fn enqueue(_this: *mut ()) -> HResult {
    S_OK
}
