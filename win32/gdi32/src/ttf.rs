//! TrueType fonts: the kernel's font engine (src/gfx/font.rs, compiled in) over
//! the .ttf files in C:\FONTS, and which face and size a LOGFONT gets.
//!
//! Windows' own fonts aren't here, so a request is matched by family name
//! if a face has it, else by kind: fixed-pitch requests (FIXED_PITCH,
//! FF_MODERN, Courier, Consolas, ...) get a monospaced face, the rest a
//! proportional one. "System", "Fixedsys" and "Terminal" stay the built-in
//! bitmap font. Bold is synthesized (drawn twice, a pixel apart) when the
//! face isn't bold itself.
//!
//! Characters a face lacks come from the fallback faces in C:\FONTS\FALLBACK
//! (CJK, symbols, colour emoji), as Windows links fonts: they're read the
//! first time text has such a character, so a program that never shows one
//! doesn't carry them. They're never matched by name or listed.

use alloc::string::String;
use alloc::vec::Vec;

use crate::dllrt::Lock;
use crate::font::{Font as Face, GlyphCache};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessMitigationPolicy(process: u64, policy: u32, out: *mut u32, size: usize) -> i32;
    fn FindFirstFileW(name: *const u16, data: *mut u8) -> u64;
    fn FindNextFileW(find: u64, data: *mut u8) -> i32;
    fn FindClose(find: u64) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disposition: u32, flags: u32, template: u64) -> u64;
    fn GetFileSizeEx(file: u64, size: *mut i64) -> i32;
    fn ReadFile(file: u64, buf: *mut u8, n: u32, read: *mut u32, ov: usize) -> i32;
    fn CloseHandle(h: u64) -> i32;
}

struct Library {
    loaded: bool,
    faces: Vec<Face>,
    /// Each face is monospaced.
    fixed: Vec<bool>,
    /// Faces of C:\FONTS\LIBERATION, read when a program names the family
    /// they stand in for: never picked for one that isn't here.
    stand_ins: Vec<usize>,
    /// Faces a program added (AddFontResourceEx): their file, upper-cased,
    /// and which face.
    added: Vec<(Vec<u16>, usize)>,
    /// The fallback faces, and whether they've been looked for.
    fallback: Vec<Face>,
    fallback_tried: bool,
}

static LIB: Lock<Library> = Lock::new(Library { loaded: false, faces: Vec::new(), fixed: Vec::new(), stand_ins: Vec::new(), added: Vec::new(), fallback: Vec::new(), fallback_tried: false });

/// A laid-out glyph: its face (FALLBACK | index into the fallback faces,
/// else an index into the faces) above, its glyph id below.
pub const FALLBACK: u32 = 0x8000;

fn glyph_ref(face: u32, gid: u16) -> u32 {
    face << 16 | gid as u32
}

impl Library {
    fn face_of(&self, g: u32) -> Option<&Face> {
        if g == NOTHING {
            return None;
        }
        let f = g >> 16;
        if f & FALLBACK != 0 { self.fallback.get((f & !FALLBACK) as usize) } else { self.faces.get(f as usize) }
    }

    /// The Liberation family that is as wide as `name` (Arial, Times New Roman
    /// or Courier New): its faces, read the first time.
    fn stand_in(&mut self, name: &str) -> Vec<usize> {
        let family = match crate::font::stand_in(name) {
            Some(f) if matches!(name, "arial" | "times new roman" | "courier new" | "helvetica" | "times" | "courier") => f,
            _ => return Vec::new(),
        };
        let of_it = |lib: &Library| lib.stand_ins.iter().copied().filter(|&i| lib.faces[i].family == family).collect::<Vec<usize>>();
        let have = of_it(self);
        if !have.is_empty() {
            return have;
        }
        let file: String = family.chars().filter(|c| *c != ' ').collect();
        for style in ["Regular", "Bold", "Italic", "BoldItalic"] {
            let path = wide(&alloc::format!("C:\\FONTS\\LIBERATION\\{file}-{style}.ttf"));
            if let Some(face) = read_file(&path).and_then(|d| Face::parse(d).ok()) {
                self.stand_ins.push(self.faces.len());
                self.fixed.push(face.advance(face.glyph_index('i')) == face.advance(face.glyph_index('W')));
                self.faces.push(face);
            }
        }
        of_it(self)
    }

    /// Read C:\FONTS\FALLBACK's faces (once).
    fn load_fallbacks(&mut self) {
        if self.fallback_tried {
            return;
        }
        self.fallback_tried = true;
        crate::font::set_png_decoder(decode_png);
        let mut find = [0u8; 592];
        let h = unsafe { FindFirstFileW(wide("C:\\FONTS\\FALLBACK\\*.TTF").as_ptr(), find.as_mut_ptr()) };
        if h == u64::MAX {
            return;
        }
        let mut names: Vec<Vec<u16>> = Vec::new();
        loop {
            names.push((0..260).map(|i| u16::from_le_bytes([find[44 + 2 * i], find[45 + 2 * i]])).take_while(|&c| c != 0).collect());
            if unsafe { FindNextFileW(h, find.as_mut_ptr()) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
        // In name order, as the kernel tries them.
        names.sort_by_key(|n| n.iter().map(|&c| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c }).collect::<Vec<u16>>());
        for name in names {
            let mut path = wide("C:\\FONTS\\FALLBACK\\");
            path.pop();
            path.extend_from_slice(&name);
            path.push(0);
            if let Some(face) = read_file(&path).and_then(|d| Face::parse(d).ok()) {
                self.fallback.push(face);
            }
        }
    }
}

/// PNG to straight 0xAARRGGBB pixels: colour emoji glyphs.
fn decode_png(raw: &[u8]) -> Option<(u32, u32, Vec<u32>)> {
    use zune_png::zune_core::bytestream::ZCursor;
    use zune_png::zune_core::colorspace::ColorSpace;
    let mut d = zune_png::PngDecoder::new(ZCursor::new(raw));
    d.decode_headers().ok()?;
    let (w, h) = d.dimensions()?;
    if w.saturating_mul(h) > 1024 * 1024 {
        return None;
    }
    let px = d.decode_raw().ok()?;
    let n = w * h;
    let out: Vec<u32> = match d.colorspace()? {
        ColorSpace::RGBA => px.chunks_exact(4).take(n).map(|p| (p[3] as u32) << 24 | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect(),
        ColorSpace::RGB => px.chunks_exact(3).take(n).map(|p| 0xFF00_0000 | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect(),
        _ => return None,
    };
    (out.len() == n).then_some((w as u32, h as u32, out))
}
static GLYPHS: Lock<GlyphCache> = Lock::new(GlyphCache::new());

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

fn read_file(path: &[u16]) -> Option<Vec<u8>> {
    let h = unsafe { CreateFileW(path.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
    if h == u64::MAX {
        return None;
    }
    let mut size = 0i64;
    unsafe { GetFileSizeEx(h, &mut size) };
    let mut data = alloc::vec![0u8; size.clamp(0, 64 << 20) as usize];
    let mut got = 0u32;
    let ok = unsafe { ReadFile(h, data.as_mut_ptr(), data.len() as u32, &mut got, 0) } != 0;
    unsafe { CloseHandle(h) };
    (ok && got as usize == data.len()).then_some(data)
}

impl Library {
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let mut find = [0u8; 592];
        let h = unsafe { FindFirstFileW(wide("C:\\FONTS\\*.TTF").as_ptr(), find.as_mut_ptr()) };
        if h == u64::MAX {
            return;
        }
        loop {
            let name: Vec<u16> = (0..260).map(|i| u16::from_le_bytes([find[44 + 2 * i], find[45 + 2 * i]])).take_while(|&c| c != 0).collect();
            let mut path = wide("C:\\FONTS\\");
            path.pop();
            path.extend_from_slice(&name);
            path.push(0);
            if let Some(face) = read_file(&path).and_then(|d| Face::parse(d).ok()) {
                let fixed = face.advance(face.glyph_index('i')) == face.advance(face.glyph_index('W'));
                self.faces.push(face);
                self.fixed.push(fixed);
            }
            if unsafe { FindNextFileW(h, find.as_mut_ptr()) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
    }
}

/// A LOGFONT made real: the face and size it draws with.
#[derive(Clone)]
pub struct Realized {
    face: usize,
    pub size_q6: u32,
    pub em_px: i32,
    pub ascent: i32,
    pub descent: i32,
    pub line_gap: i32,
    pub weight: i32,
    /// Bold drawn by doubling: every glyph a pixel wider.
    pub embolden: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub fixed: bool,
    pub family: u8,
    pub avg_w: i32,
    pub max_w: i32,
    pub x_height: i32,
}

fn lower(s: &str) -> String {
    s.chars().map(|c| c.to_ascii_lowercase()).collect()
}

const FIXED_NAMES: [&str; 6] = ["courier", "consolas", "lucida console", "mono", "lucida sans typewriter", "ocr"];

/// The face and size for LOGFONTW `log`, or None for the bitmap font.
pub fn realize(log: &[u8; 92]) -> Option<Realized> {
    let height = i32::from_le_bytes(log[0..4].try_into().unwrap());
    let weight = i32::from_le_bytes(log[16..20].try_into().unwrap());
    let (italic, underline, strike) = (log[20] != 0, log[21] != 0, log[22] != 0);
    let pitch_family = log[27];
    let name: String = char::decode_utf16((0..32).map(|i| u16::from_le_bytes([log[28 + 2 * i], log[29 + 2 * i]])).take_while(|&c| c != 0))
        .map(|c| c.unwrap_or('?'))
        .collect();
    let name = lower(&name);
    if matches!(name.as_str(), "system" | "fixedsys" | "terminal") {
        return None;
    }
    let mut lib = LIB.lock();
    lib.load();
    if lib.faces.is_empty() {
        return None;
    }
    let want_fixed = pitch_family & 3 == 1 || pitch_family & 0xF0 == 0x30 || FIXED_NAMES.iter().any(|n| name.contains(n));
    let want_weight = if weight == 0 { 400 } else { weight };
    // A face of the family asked for, else one of the right kind; the
    // closest weight and slant among them.
    let named: Vec<usize> = (0..lib.faces.len()).filter(|&i| !name.is_empty() && lower(&lib.faces[i].family) == name).collect();
    let named = if named.is_empty() { lib.stand_in(&name) } else { named };
    let pool: Vec<usize> = if !named.is_empty() {
        named
    } else {
        let ours = |i: &usize| !lib.stand_ins.contains(i);
        let kind: Vec<usize> = (0..lib.faces.len()).filter(ours).filter(|&i| lib.fixed[i] == want_fixed).collect();
        if kind.is_empty() { (0..lib.faces.len()).filter(ours).collect() } else { kind }
    };
    let face = *pool
        .iter()
        .min_by_key(|&&i| {
            let f = &lib.faces[i];
            (f.weight as i32 - want_weight).abs() + if f.italic != italic { 1000 } else { 0 }
        })
        .unwrap();
    let f = &lib.faces[face];
    let upem = f.units_per_em.max(1) as i64;
    let cell_fu = (f.ascent as i64 - f.descent as i64).max(1);
    // Negative: the em height; positive: the cell height (ascent + descent).
    let size_q6 = match height {
        h if h < 0 => (-h as i64 * 64) as u32,
        0 => (16 * 64 * upem / cell_fu) as u32,
        h => (h as i64 * 64 * upem / cell_fu) as u32,
    }
    .clamp(64, 64 * 255);
    let m = f.metrics(size_q6);
    let px = |q6: i32| (q6 + 63).div_euclid(64);
    let embolden = want_weight >= 600 && f.weight < 600;
    let adv = |c: char| px(f.scale_q6(f.advance(f.glyph_index(c)) as i64, size_q6)) + embolden as i32;
    let max_w = (0x20u8..0x7F).map(|c| adv(c as char)).max().unwrap_or(0);
    Some(Realized {
        face,
        size_q6,
        em_px: (size_q6 as i32 + 32) / 64,
        ascent: px(m.ascent_q6),
        descent: px(m.descent_q6),
        line_gap: (m.line_gap_q6 + 32).div_euclid(64),
        weight: want_weight,
        embolden,
        italic,
        underline,
        strike,
        fixed: lib.fixed[face],
        family: if lib.fixed[face] { 0x30 } else { 0x20 },
        avg_w: adv('x'),
        max_w,
        x_height: px(f.scale_q6(f.x_height as i64, size_q6)),
    })
}

/// Where each character's glyph goes (q6 pixels from the start) and the
/// total advance, with kerning; or with the caller's advances (pixels).
/// Each glyph is a `glyph_ref`: a character the face lacks comes from a
/// fallback face.
pub fn layout(r: &Realized, text: &[u16], advances: Option<&[i32]>) -> (Vec<(u32, i32)>, i32) {
    let mut lib = LIB.lock();
    let chars: Vec<char> = char::decode_utf16(text.iter().copied()).map(|c| c.unwrap_or('\u{FFFD}')).collect();
    // A first character none of the faces has: the fallbacks are read, and
    // it's laid out again with them.
    for attempt in 0..2 {
        let _ = crate::font::take_wants_fallback();
        let out = layout_in(&lib, r, &chars, advances);
        if attempt == 0 && crate::font::take_wants_fallback() && !lib.fallback_tried {
            lib.load_fallbacks();
            if !lib.fallback.is_empty() {
                continue;
            }
        }
        return out;
    }
    layout_in(&lib, r, &chars, advances)
}

/// A character that draws nothing and takes no room (a variation
/// selector, a joiner): its entry keeps the text's characters and glyphs one
/// to one, as GetTextExtentExPoint and the caller's advances count them.
pub const NOTHING: u32 = 0x7FFF_0000;

fn layout_in(lib: &Library, r: &Realized, chars: &[char], advances: Option<&[i32]>) -> (Vec<(u32, i32)>, i32) {
    let f = &lib.faces[r.face];
    let fb: Vec<&Face> = lib.fallback.iter().collect();
    let refer = |face: &Face, gid: u16| -> u32 {
        if core::ptr::eq(face, f) {
            return glyph_ref(r.face as u32, gid);
        }
        match lib.fallback.iter().position(|x| core::ptr::eq(x, face)) {
            Some(i) => glyph_ref(FALLBACK | i as u32, gid),
            None => glyph_ref(r.face as u32, 0),
        }
    };
    let size = r.size_q6;
    let mut out = Vec::with_capacity(chars.len());
    // The pen: where the current face's run began (q6), and how far it has
    // gone in that face's units.
    let (mut run_q6, mut run_fu, mut run_face) = (0i64, 0i64, f);
    let mut extra = 0i32;
    let mut prev: Option<u16> = None;
    let mut given = 0i32;
    let pen = |run_q6: i64, run_fu: i64, face: &Face, extra: i32| (run_q6 + face.scale_q6(run_fu, size) as i64) as i32 + extra;
    for (i, &ch) in chars.iter().enumerate() {
        let ch = if ch == '\t' { ' ' } else { ch };
        if crate::font::invisible(ch) {
            let x = if advances.is_some() { given * 64 } else { pen(run_q6, run_fu, run_face, extra) };
            out.push((NOTHING, x));
            if let Some(a) = advances {
                given += a.get(i).copied().unwrap_or(0);
            }
            continue;
        }
        // VS16 after it asks for an emoji, VS15 for text.
        let emoji = match chars.get(i + 1).map(|c| *c as u32) {
            Some(0xFE0F) => true,
            Some(0xFE0E) => false,
            _ => crate::font::emoji_by_default(ch),
        };
        let (face, gid) = crate::font::face_for(f, &fb, ch, emoji);
        if let Some(a) = advances {
            out.push((refer(face, gid), given * 64));
            given += a.get(i).copied().unwrap_or(0);
            continue;
        }
        if !core::ptr::eq(face, run_face) {
            run_q6 += run_face.scale_q6(run_fu, size) as i64;
            run_fu = 0;
            run_face = face;
            prev = None;
        }
        if let Some(p) = prev {
            run_fu += face.kern(p, gid) as i64;
        }
        out.push((refer(face, gid), pen(run_q6, run_fu, face, extra)));
        run_fu += face.advance(gid) as i64;
        // Synthesized bold makes every glyph a pixel wider.
        if r.embolden {
            extra += 64;
        }
        prev = Some(gid);
    }
    let total = if advances.is_some() { given * 64 } else { pen(run_q6, run_fu, run_face, extra) };
    (out, total)
}

/// Width in pixels of `q6`.
pub fn px(q6: i32) -> i32 {
    (q6 + 63).div_euclid(64)
}

/// Draw glyph `gid` with its origin at device q6 x `x_q6` on `baseline`,
/// blending `color` (a pixel) by its coverage.
pub fn draw_glyph(c: &crate::draw::Canvas, r: &Realized, glyph: u32, x_q6: i32, baseline: i32, color: u32) {
    let lib = LIB.lock();
    let Some(f) = lib.face_of(glyph) else { return };
    let gid = glyph as u16;
    let mut cache = GLYPHS.lock();
    let ix = x_q6.div_euclid(64);
    let sub = (x_q6.rem_euclid(64) >> 4) as u8;
    let Some(g) = cache.get(f, gid, r.size_q6, sub) else { return };
    // A colour glyph (an emoji): its own colours over what's there.
    if let Some(px) = &g.colour {
        for gy in 0..g.h {
            let y = baseline + g.top + gy;
            for gx in 0..g.w {
                let p = px[(gy * g.w + gx) as usize];
                let a = p >> 24;
                let x = ix + g.left + gx;
                if a == 0 || !c.contains(x, y) {
                    continue;
                }
                let at = c.at(x, y);
                let d = unsafe { *at };
                let mut out = 0u32;
                for s in [0, 8, 16] {
                    let (sv, dv) = ((p >> s) & 0xFF, (d >> s) & 0xFF);
                    out |= (sv + dv * (255 - a) / 255).min(255) << s;
                }
                unsafe { *at = out };
            }
        }
        return;
    }
    let passes = if r.embolden { 2 } else { 1 };
    for pass in 0..passes {
        for gy in 0..g.h {
            let y = baseline + g.top + gy;
            for gx in 0..g.w {
                let cov = g.data[(gy * g.w + gx) as usize] as u32;
                // A slant for italic: rows above the baseline shift right.
                let lean = if r.italic { (-(g.top + gy)).max(0) / 4 } else { 0 };
                let x = ix + g.left + gx + pass + lean;
                if cov == 0 || !c.contains(x, y) {
                    continue;
                }
                let at = c.at(x, y);
                let d = unsafe { *at };
                let mut out = 0u32;
                for s in [0, 8, 16] {
                    let (fv, dv) = ((color >> s) & 0xFF, (d >> s) & 0xFF);
                    out |= ((fv * cov + dv * (255 - cov)) / 255) << s;
                }
                unsafe { *at = out };
            }
        }
    }
}

/// AddFontResourceEx: a .ttf file's face joins the library (once per
/// file); its (family, weight, italic).
pub fn add_file(path: &[u16]) -> Option<(String, i32, bool)> {
    // A program that has given up fonts of its own (ProcessFontDisablePolicy).
    let mut only_system = 0u32;
    unsafe { GetProcessMitigationPolicy(u64::MAX, nt_abi::mitigation::FONTS as u32, &mut only_system, 4) };
    if only_system & 1 != 0 {
        return None;
    }
    let mut lib = LIB.lock();
    lib.load();
    let key: Vec<u16> = path.iter().copied().take_while(|&c| c != 0).map(|c| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c }).collect();
    if let Some(i) = lib.added.iter().position(|(k, _)| *k == key) {
        let f = &lib.faces[lib.added[i].1];
        return Some((f.family.clone(), f.weight as i32, f.italic));
    }
    let mut z = key.clone();
    z.push(0);
    let face = read_file(&z).and_then(|d| Face::parse(d).ok())?;
    let fixed = face.advance(face.glyph_index('i')) == face.advance(face.glyph_index('W'));
    let out = (face.family.clone(), face.weight as i32, face.italic);
    lib.faces.push(face);
    lib.fixed.push(fixed);
    let n = lib.faces.len() - 1;
    lib.added.push((key, n));
    Some(out)
}

/// A character's glyph in a realized font (0: none).
pub fn glyph_index(r: &Realized, c: char) -> u16 {
    LIB.lock().faces[r.face].glyph_index(c)
}

/// A glyph rendered at the font's size: its coverage (0 ..= 255, w x h),
/// where its top-left is from the pen on the baseline (y down), and its
/// advance in pixels.
pub fn render(r: &Realized, gid: u16) -> (i32, i32, i32, i32, Vec<u8>, i32) {
    let lib = LIB.lock();
    let f = &lib.faces[r.face];
    let adv = px(f.scale_q6(f.advance(gid) as i64, r.size_q6)) + r.embolden as i32;
    let mut cache = GLYPHS.lock();
    match cache.get(f, gid, r.size_q6, 0) {
        Some(g) => (g.w, g.h, g.left, g.top, g.data.clone(), adv),
        None => (0, 0, 0, 0, Vec::new(), adv),
    }
}

/// Units per em, and the face's family and style names.
pub fn names(r: &Realized) -> (u16, String, String) {
    let lib = LIB.lock();
    let f = &lib.faces[r.face];
    (f.units_per_em, f.family.clone(), f.subfamily.clone())
}

/// Every face: (family, fixed pitch, weight, italic).
pub fn families() -> Vec<(String, bool, i32, bool)> {
    let mut lib = LIB.lock();
    lib.load();
    lib.faces.iter().zip(&lib.fixed).map(|(f, &fx)| (f.family.clone(), fx, f.weight as i32, f.italic)).collect()
}

/// The family name of a realized font's face.
pub fn face_name(r: &Realized) -> String {
    LIB.lock().faces[r.face].family.clone()
}

