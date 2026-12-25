//! IDWriteFontCollection1, IDWriteFontFamily1, IDWriteFontList1 and
//! IDWriteFont3, and IDWriteLocalizedStrings (in English alone).
//!
//! A family lists the faces it has. It doesn't add made-up bold and slanted
//! ones, as Windows does: the closest real face is the match, and a program
//! that wants it bolder or slanted sees from its weight and style that it
//! isn't.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::com::*;
use crate::face::{self, FaceObj};
use crate::library::{Collection, Face};
use crate::wide_str;

// -----| strings |-----

pub type Strings = Obj<String>;

static STRINGS_VTBL: Vtbl<9> = vtbl![strings_count, find_locale, locale_length, locale_name, string_length, string];
static STRINGS: Kind = Kind::of::<String, 9>(&[Guid(0x08256209, 0x099a, 0x4b34, [0xb8, 0x6d, 0xc2, 0x2b, 0x11, 0x0e, 0x77, 0x71])], &STRINGS_VTBL);
const LOCALE: &str = "en-us";

pub unsafe fn give_string(out: *mut *mut Strings, s: String) -> HResult {
    unsafe { give(out, &STRINGS, s) }
}

unsafe extern "system" fn strings_count(_this: *mut ()) -> u32 {
    1
}

unsafe extern "system" fn find_locale(_this: *mut (), name: *const u16, index: *mut u32, exists: *mut i32) -> HResult {
    if name.is_null() || index.is_null() || exists.is_null() {
        return E_POINTER;
    }
    let found = unsafe { wide_str(name) }.eq_ignore_ascii_case(LOCALE);
    unsafe { (*index, *exists) = if found { (0, 1) } else { (u32::MAX, 0) } };
    S_OK
}

unsafe fn length_out(s: &str, index: u32, out: *mut u32) -> HResult {
    if index != 0 {
        unsafe { *out = u32::MAX };
        return E_FAIL;
    }
    unsafe { *out = s.encode_utf16().count() as u32 };
    S_OK
}

unsafe fn str_out(s: &str, index: u32, out: *mut u16, room: u32) -> HResult {
    if index != 0 {
        return E_FAIL;
    }
    unsafe { crate::text_out(&s.encode_utf16().collect::<Vec<u16>>(), out, room) }
}

unsafe extern "system" fn locale_length(_this: *mut (), index: u32, out: *mut u32) -> HResult {
    unsafe { length_out(LOCALE, index, out) }
}
unsafe extern "system" fn locale_name(_this: *mut (), index: u32, out: *mut u16, room: u32) -> HResult {
    unsafe { str_out(LOCALE, index, out, room) }
}
unsafe extern "system" fn string_length(this: &Strings, index: u32, out: *mut u32) -> HResult {
    unsafe { length_out(&this.body, index, out) }
}
unsafe extern "system" fn string(this: &Strings, index: u32, out: *mut u16, room: u32) -> HResult {
    unsafe { str_out(&this.body, index, out, room) }
}

/// GetInformationalStrings: the `name` table's string for each id.
pub unsafe fn information(face: &Face, id: u32, out: *mut *mut Strings, exists: *mut i32) -> HResult {
    if out.is_null() || exists.is_null() {
        return E_POINTER;
    }
    let name = |n: u16| face.font.name(n);
    let s = match id {
        1 => name(0),
        2 => name(5),
        3 => name(7),
        4 => name(8),
        5 => name(9),
        6 => name(12),
        7 => name(10),
        8 => name(11),
        9 => name(13),
        10 => name(14),
        11 => name(1),
        12 => name(2),
        13 => name(16),
        14 => name(17),
        15 => name(19),
        16 => name(4),
        17 => name(6),
        18 => name(20),
        19 => name(21),
        _ => None,
    };
    unsafe {
        *out = core::ptr::null_mut();
        *exists = s.is_some() as i32;
        s.map_or(S_OK, |s| give_string(out, s))
    }
}

// -----| collections |-----

pub type CollectionObj = Obj<Arc<Collection>>;

static COLLECTION_VTBL: Vtbl<9> =
    vtbl![family_count, family_at, find_family, font_from_face, missing!("IDWriteFontCollection1::GetFontSet"), family_at];
pub static COLLECTION: Kind = Kind::of::<Arc<Collection>, 9>(
    &[
        Guid(0xa84cee02, 0x3eea, 0x4eee, [0xa8, 0x27, 0x87, 0xc1, 0xa0, 0x2a, 0x0f, 0xcc]),
        Guid(0x53585141, 0xd9f8, 0x4095, [0x83, 0x21, 0xd7, 0x3c, 0xf6, 0xbd, 0x11, 0x6c]),
    ],
    &COLLECTION_VTBL,
);

unsafe extern "system" fn family_count(this: &CollectionObj) -> u32 {
    this.body.families.len() as u32
}

unsafe extern "system" fn family_at(this: &CollectionObj, index: u32, out: *mut *mut FamilyObj) -> HResult {
    let c = &this.body;
    if index as usize >= c.families.len() {
        return E_INVALIDARG;
    }
    let faces = c.families[index as usize].faces.clone();
    unsafe { give(out, &FAMILY, List { collection: c.clone(), family: index as usize, faces }) }
}

unsafe extern "system" fn find_family(this: &CollectionObj, name: *const u16, index: *mut u32, exists: *mut i32) -> HResult {
    if name.is_null() || index.is_null() || exists.is_null() {
        return E_POINTER;
    }
    let found = this.body.find(&unsafe { wide_str(name) });
    unsafe { (*index, *exists) = found.map_or((u32::MAX, 0), |i| (i as u32, 1)) };
    S_OK
}

/// The font a face is of, if it's one of the collection's: the same file.
unsafe extern "system" fn font_from_face(this: &CollectionObj, p: *mut (), out: *mut *mut FontObj) -> HResult {
    if p.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let c = &this.body;
    unsafe {
        *out = core::ptr::null_mut();
        let Some(f) = face::of(p) else { return E_INVALIDARG };
        match c.faces.iter().position(|x| x.index == f.face.index && x.source.key == f.face.source.key && x.source.loader.0 == f.face.source.loader.0) {
            Some(i) => give(out, &FONT, FontRef { collection: c.clone(), face: i }),
            None => DWRITE_E_NOFONT,
        }
    }
}

// -----| families, and lists of their fonts |-----

pub struct List {
    collection: Arc<Collection>,
    family: usize,
    faces: Vec<usize>,
}
pub type FamilyObj = Obj<List>;

const LIST_IIDS: [Guid; 2] = [
    Guid(0x1a0d8438, 0x1d97, 0x4ec1, [0xae, 0xf9, 0xa2, 0xfb, 0x86, 0xed, 0x6a, 0xcb]),
    Guid(0xda20d8ef, 0x812a, 0x4c43, [0x98, 0x02, 0x62, 0xec, 0x4a, 0xbd, 0x7a, 0xde]),
];
static FAMILY_VTBL: Vtbl<12> = vtbl![
    list_collection, list_count, list_font, family_names, first_matching, matching_fonts,
    // IDWriteFontFamily1
    list_locality, list_font, list_reference,
];
pub static FAMILY: Kind = Kind::of::<List, 12>(
    &[
        LIST_IIDS[0],
        Guid(0xda20d8ef, 0x812a, 0x4c43, [0x98, 0x02, 0x62, 0xec, 0x4a, 0xbd, 0x7a, 0xdd]),
        Guid(0xda20d8ef, 0x812a, 0x4c43, [0x98, 0x02, 0x62, 0xec, 0x4a, 0xbd, 0x7a, 0xdf]),
    ],
    &FAMILY_VTBL,
);
static LIST_VTBL: Vtbl<9> = vtbl![list_collection, list_count, list_font, list_locality, list_font, list_reference];
static LIST: Kind = Kind::of::<List, 9>(&LIST_IIDS, &LIST_VTBL);

unsafe extern "system" fn list_collection(this: &FamilyObj, out: *mut *mut CollectionObj) -> HResult {
    unsafe { give(out, &COLLECTION, this.body.collection.clone()) }
}

unsafe extern "system" fn list_count(this: &FamilyObj) -> u32 {
    this.body.faces.len() as u32
}

unsafe extern "system" fn list_font(this: &FamilyObj, index: u32, out: *mut *mut FontObj) -> HResult {
    match this.body.faces.get(index as usize) {
        Some(&face) => unsafe { give(out, &FONT, FontRef { collection: this.body.collection.clone(), face }) },
        None => E_INVALIDARG,
    }
}

/// DWRITE_LOCALITY_LOCAL: nothing is downloaded.
unsafe extern "system" fn list_locality(_this: *mut (), _index: u32) -> u32 {
    3
}

unsafe extern "system" fn list_reference(this: &FamilyObj, index: u32, out: *mut *mut face::Reference) -> HResult {
    match this.body.faces.get(index as usize) {
        Some(&f) => unsafe { face::give_reference(out, this.body.collection.faces[f].clone(), 0) },
        None => E_INVALIDARG,
    }
}

unsafe extern "system" fn family_names(this: &FamilyObj, out: *mut *mut Strings) -> HResult {
    unsafe { give_string(out, this.body.collection.families[this.body.family].name.clone()) }
}

unsafe extern "system" fn first_matching(this: &FamilyObj, weight: u32, stretch: u32, style: u32, out: *mut *mut FontObj) -> HResult {
    let l = &this.body;
    let face = l.collection.ranked(l.family, weight, stretch, style)[0];
    unsafe { give(out, &FONT, FontRef { collection: l.collection.clone(), face }) }
}

unsafe extern "system" fn matching_fonts(this: &FamilyObj, weight: u32, stretch: u32, style: u32, out: *mut *mut FamilyObj) -> HResult {
    let l = &this.body;
    let faces = l.collection.ranked(l.family, weight, stretch, style);
    unsafe { give(out, &LIST, List { collection: l.collection.clone(), family: l.family, faces }) }
}

// -----| fonts |-----

pub struct FontRef {
    pub collection: Arc<Collection>,
    pub face: usize,
}
pub type FontObj = Obj<FontRef>;

impl FontRef {
    pub fn face(&self) -> &Arc<Face> {
        &self.collection.faces[self.face]
    }
}

static FONT_VTBL: Vtbl<24> = vtbl![
    font_family, font_weight, font_stretch, font_style, font_is_symbol, font_names, font_information, font_simulations,
    font_metrics, font_has_character, font_create_face,
    // IDWriteFont1
    font_metrics1, font_panose, font_ranges, font_is_fixed,
    // IDWriteFont2
    font_is_colour,
    // IDWriteFont3
    font_create_face, font_equals, font_reference, font_has_character3, font_locality,
];
pub static FONT: Kind = Kind::of::<FontRef, 24>(
    &[
        Guid(0xacd16696, 0x8c14, 0x4f5d, [0x87, 0x7e, 0xfe, 0x3f, 0xc1, 0xd3, 0x27, 0x37]),
        Guid(0xacd16696, 0x8c14, 0x4f5d, [0x87, 0x7e, 0xfe, 0x3f, 0xc1, 0xd3, 0x27, 0x38]),
        Guid(0x29748ed6, 0x8c9c, 0x4a6a, [0xbe, 0x0b, 0xd9, 0x12, 0xe8, 0x53, 0x89, 0x44]),
    ],
    &FONT_VTBL,
);

unsafe extern "system" fn font_family(this: &FontObj, out: *mut *mut FamilyObj) -> HResult {
    let c = &this.body.collection;
    let Some(family) = c.families.iter().position(|f| f.faces.contains(&this.body.face)) else { return E_FAIL };
    unsafe { give(out, &FAMILY, List { collection: c.clone(), family, faces: c.families[family].faces.clone() }) }
}
unsafe extern "system" fn font_weight(this: &FontObj) -> u32 {
    this.body.face().font.weight as u32
}
unsafe extern "system" fn font_stretch(this: &FontObj) -> u32 {
    this.body.face().stretch
}
unsafe extern "system" fn font_style(this: &FontObj) -> u32 {
    this.body.face().style
}
unsafe extern "system" fn font_is_symbol(this: &FontObj) -> i32 {
    this.body.face().symbol as i32
}
unsafe extern "system" fn font_names(this: &FontObj, out: *mut *mut Strings) -> HResult {
    unsafe { give_string(out, this.body.face().font.subfamily.clone()) }
}
unsafe extern "system" fn font_information(this: &FontObj, id: u32, out: *mut *mut Strings, exists: *mut i32) -> HResult {
    unsafe { information(this.body.face(), id, out, exists) }
}
unsafe extern "system" fn font_simulations(_this: *mut ()) -> u32 {
    0
}
unsafe extern "system" fn font_metrics(this: &FontObj, out: *mut face::Metrics) {
    unsafe { *out = face::metrics(this.body.face()).base };
}
unsafe extern "system" fn font_has_character(this: &FontObj, c: u32, exists: *mut i32) -> HResult {
    unsafe { *exists = this.body.face().has(c) as i32 };
    S_OK
}
unsafe extern "system" fn font_create_face(this: &FontObj, out: *mut *mut FaceObj) -> HResult {
    unsafe { face::give_face(out, this.body.face().clone(), 0) }
}
unsafe extern "system" fn font_metrics1(this: &FontObj, out: *mut face::Metrics1) {
    unsafe { *out = face::metrics(this.body.face()) };
}
unsafe extern "system" fn font_panose(this: &FontObj, out: *mut [u8; 10]) {
    unsafe { *out = face::panose(this.body.face()) };
}
unsafe extern "system" fn font_ranges(this: &FontObj, max: u32, out: *mut [u32; 2], count: *mut u32) -> HResult {
    unsafe { face::give_ranges(this.body.face(), max, out, count) }
}
unsafe extern "system" fn font_is_fixed(this: &FontObj) -> i32 {
    this.body.face().fixed as i32
}
unsafe extern "system" fn font_is_colour(this: &FontObj) -> i32 {
    this.body.face().font.is_colour() as i32
}
unsafe extern "system" fn font_equals(this: &FontObj, other: *mut ()) -> i32 {
    unsafe { is(other, &FONT) && Arc::ptr_eq(this.body.face(), (*(other as *const FontObj)).body.face()) }.into()
}
unsafe extern "system" fn font_reference(this: &FontObj, out: *mut *mut face::Reference) -> HResult {
    unsafe { face::give_reference(out, this.body.face().clone(), 0) }
}
unsafe extern "system" fn font_has_character3(this: &FontObj, c: u32) -> i32 {
    this.body.face().has(c) as i32
}
unsafe extern "system" fn font_locality(_this: *mut ()) -> u32 {
    3
}
