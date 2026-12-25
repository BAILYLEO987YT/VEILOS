//! dwrite.dll: DirectWrite's fonts (collections, matching, fallback, metrics,
//! outlines and glyph pictures) over the kernel's font engine,
//! src/gfx/font.rs, compiled in.
//!
//! Not here: laying out text (IDWriteTextLayout, IDWriteTextAnalyzer), font
//! sets, layered colour glyphs, hinting, CFF outlines and variable fonts'
//! axes. A method that isn't implemented says its name in the debug output.
#![no_std]
#![no_main]
// Windows' names and calling convention; every caller passes raw pointers.
#![allow(non_snake_case, clippy::missing_safety_doc)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

#[path = "../../dllrt.rs"]
mod dllrt;
#[path = "../../../src/gfx/font.rs"]
#[allow(dead_code)]
mod font;
#[path = "../../gdi32/src/render2d.rs"]
#[allow(dead_code)]
mod render2d;

mod collection;
mod com;
mod face;
mod fallback;
mod file;
mod library;
mod render;

use collection::{CollectionObj, FontObj, COLLECTION, FONT};
use com::*;
use dllrt::Lock;
use face::{FaceObj, Matrix, Run};
use file::{FontFile, FILE};
use library::{Collection, Face, FileSource};
use render::{Analysis, Params, ParamsObj};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn OutputDebugStringA(text: *const u8);
}

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

pub(crate) unsafe fn units<'a>(p: *const u16) -> &'a [u16] {
    let mut n = 0;
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(p, n)
    }
}

pub(crate) unsafe fn wide_str(p: *const u16) -> String {
    String::from_utf16_lossy(unsafe { units(p) })
}

/// Copies text and its 0, if `room` has space for both.
pub(crate) unsafe fn text_out(s: &[u16], out: *mut u16, room: u32) -> HResult {
    if out.is_null() || (room as usize) <= s.len() {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), out, s.len());
        *out.add(s.len()) = 0;
    }
    S_OK
}

// -----| the factory |-----

/// The loaders a program has registered.
struct Loaders {
    files: Lock<Vec<Held>>,
    collections: Lock<Vec<Held>>,
}
type Factory = Obj<Loaders>;

const FACTORY_IIDS: [Guid; 4] = [
    Guid(0xb859ee5a, 0xd838, 0x4b5b, [0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48]),
    Guid(0x30572f99, 0xdac6, 0x41db, [0xa1, 0x6e, 0x04, 0x86, 0x30, 0x7e, 0x60, 0x6a]),
    Guid(0x0439fc60, 0xca44, 0x4994, [0x8d, 0xee, 0x3a, 0x9a, 0xf7, 0xb7, 0x32, 0xec]),
    Guid(0x9a1b41c3, 0xd3bb, 0x466a, [0x87, 0xfc, 0xfe, 0x67, 0x55, 0x6a, 0x3b, 0x65]),
];
static FACTORY_VTBL: Vtbl<40> = vtbl![
    system_collection,
    custom_collection,
    register_collection_loader,
    unregister_collection_loader,
    file_reference,
    custom_file_reference,
    create_face,
    default_params,
    monitor_params,
    custom_params,
    register_file_loader,
    unregister_file_loader,
    missing!("IDWriteFactory::CreateTextFormat"),
    missing!("IDWriteFactory::CreateTypography"),
    gdi_interop,
    missing!("IDWriteFactory::CreateTextLayout"),
    missing!("IDWriteFactory::CreateGdiCompatibleTextLayout"),
    missing!("IDWriteFactory::CreateEllipsisTrimmingSign"),
    missing!("IDWriteFactory::CreateTextAnalyzer"),
    number_substitution,
    run_analysis,
    // IDWriteFactory1
    eudc_collection,
    custom_params1,
    // IDWriteFactory2
    system_fallback,
    missing!("IDWriteFactory2::CreateFontFallbackBuilder"),
    colour_run,
    custom_params2,
    run_analysis2,
    // IDWriteFactory3
    run_analysis2,
    custom_params2,
    face_reference_from_file,
    face_reference,
    missing!("IDWriteFactory3::GetSystemFontSet"),
    missing!("IDWriteFactory3::CreateFontSetBuilder"),
    missing!("IDWriteFactory3::CreateFontCollectionFromFontSet"),
    system_collection3,
    missing!("IDWriteFactory3::GetFontDownloadQueue"),
];
static FACTORY: Kind = Kind::of::<Loaders, 40>(&FACTORY_IIDS, &FACTORY_VTBL);

/// The one that DWRITE_FACTORY_TYPE_SHARED gives everyone.
static SHARED: Lock<Option<Held>> = Lock::new(None);

fn new_factory() -> *mut () {
    new(&FACTORY, Loaders { files: Lock::new(Vec::new()), collections: Lock::new(Vec::new()) }) as *mut ()
}

#[no_mangle]
pub unsafe extern "system" fn DWriteCreateFactory(kind: u32, iid: *const Guid, out: *mut *mut ()) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let factory = match kind {
        0 => SHARED.lock().get_or_insert_with(|| Held(new_factory())).clone(),
        1 => Held(new_factory()),
        _ => return E_INVALIDARG,
    };
    unsafe { query(factory.0 as *mut _, iid, out as *mut _) }
}

// -----| collections |-----

unsafe extern "system" fn system_collection(_this: *mut (), out: *mut *mut CollectionObj, _check: i32) -> HResult {
    unsafe { give(out, &COLLECTION, library::system()) }
}
unsafe extern "system" fn system_collection3(_this: *mut (), _downloadable: i32, out: *mut *mut CollectionObj, _check: i32) -> HResult {
    unsafe { give(out, &COLLECTION, library::system()) }
}
/// No characters of the user's own: an empty collection.
unsafe extern "system" fn eudc_collection(_this: *mut (), out: *mut *mut CollectionObj, _check: i32) -> HResult {
    unsafe { give(out, &COLLECTION, Arc::new(Collection::of(Vec::new()))) }
}

/// The fonts in the files the program's loader lists. Files that aren't fonts
/// we can use are left out.
unsafe extern "system" fn custom_collection(this: *mut Factory, loader: *mut (), key: *const u8, size: u32, out: *mut *mut CollectionObj) -> HResult {
    if out.is_null() || !registered(unsafe { &(*this).body.collections }, loader) {
        return E_INVALIDARG;
    }
    unsafe {
        let mut files: *mut () = core::ptr::null_mut();
        let hr = method::<unsafe extern "system" fn(*mut (), *mut (), *const u8, u32, *mut *mut ()) -> HResult>(loader, 3)(loader, this as *mut (), key, size, &mut files);
        if hr < 0 || files.is_null() {
            return if hr < 0 { hr } else { E_FAIL };
        }
        let files = Held(files);
        let mut faces = Vec::new();
        loop {
            let mut more = 0i32;
            let hr = method::<unsafe extern "system" fn(*mut (), *mut i32) -> HResult>(files.0, 3)(files.0, &mut more);
            if hr < 0 {
                return hr;
            }
            if more == 0 {
                break;
            }
            let mut file: *mut () = core::ptr::null_mut();
            let hr = method::<unsafe extern "system" fn(*mut (), *mut *mut ()) -> HResult>(files.0, 4)(files.0, &mut file);
            if hr < 0 || file.is_null() {
                return if hr < 0 { hr } else { E_FAIL };
            }
            let file = Held(file);
            let Some(source) = file::source_of(file.0) else { return E_INVALIDARG };
            let Some((count, _)) = source.data().ok().and_then(Face::count_in) else { continue };
            faces.extend((0..count).filter_map(|i| Face::load(&source, i).ok()));
        }
        give(out, &COLLECTION, Arc::new(Collection::of(faces)))
    }
}

// -----| loaders |-----

fn registered(list: &Lock<Vec<Held>>, loader: *mut ()) -> bool {
    list.lock().iter().any(|h| h.0 == loader)
}

unsafe fn register(list: &Lock<Vec<Held>>, loader: *mut ()) -> HResult {
    if loader.is_null() {
        return E_INVALIDARG;
    }
    if registered(list, loader) {
        return DWRITE_E_ALREADYREGISTERED;
    }
    let held = unsafe { Held::new(loader) };
    list.lock().push(held);
    S_OK
}

fn unregister(list: &Lock<Vec<Held>>, loader: *mut ()) -> HResult {
    let gone = {
        let mut l = list.lock();
        l.iter().position(|h| h.0 == loader).map(|i| l.remove(i))
    };
    // Released outside the lock: it's the program's code.
    if gone.is_some() { S_OK } else { E_INVALIDARG }
}

unsafe extern "system" fn register_collection_loader(this: &Factory, loader: *mut ()) -> HResult {
    unsafe { register(&this.body.collections, loader) }
}
unsafe extern "system" fn unregister_collection_loader(this: &Factory, loader: *mut ()) -> HResult {
    unregister(&this.body.collections, loader)
}
unsafe extern "system" fn register_file_loader(this: &Factory, loader: *mut ()) -> HResult {
    unsafe { register(&this.body.files, loader) }
}
unsafe extern "system" fn unregister_file_loader(this: &Factory, loader: *mut ()) -> HResult {
    unregister(&this.body.files, loader)
}

// -----| files and faces |-----

/// The file is there to be opened; whether it's a font shows later.
unsafe fn local_source(path: *const u16, written: *const u64) -> Result<Arc<FileSource>, HResult> {
    if path.is_null() {
        return Err(E_INVALIDARG);
    }
    let path = unsafe { units(path) };
    let file = library::map_file(path).ok_or(DWRITE_E_FILENOTFOUND)?;
    Ok(FileSource::local(path, if written.is_null() { file.written } else { unsafe { core::ptr::read_unaligned(written) } }))
}

unsafe extern "system" fn file_reference(_this: *mut (), path: *const u16, written: *const u64, out: *mut *mut FontFile) -> HResult {
    match unsafe { local_source(path, written) } {
        Ok(s) => unsafe { give(out, &FILE, s) },
        Err(e) => e,
    }
}

unsafe extern "system" fn custom_file_reference(this: &Factory, key: *const u8, size: u32, loader: *mut (), out: *mut *mut FontFile) -> HResult {
    if key.is_null() || !(registered(&this.body.files, loader) || unsafe { file::is_local(loader) }) {
        return E_INVALIDARG;
    }
    let key = unsafe { core::slice::from_raw_parts(key, size as usize) }.to_vec();
    unsafe { give(out, &FILE, FileSource::new(Held::new(loader), key)) }
}

/// The face type is what the program found with Analyze; what the file is
/// decides.
unsafe extern "system" fn create_face(_this: *mut (), _kind: u32, count: u32, files: *const *const (), index: u32, simulations: u32, out: *mut *mut FaceObj) -> HResult {
    if count != 1 || files.is_null() || simulations > 3 {
        return E_INVALIDARG;
    }
    let Some(source) = (unsafe { file::source_of(*files) }) else { return E_INVALIDARG };
    match Face::load(&source, index) {
        Ok(f) => unsafe { face::give_face(out, f, simulations) },
        Err(e) => e,
    }
}

unsafe fn reference_to(source: Arc<FileSource>, index: u32, simulations: u32, out: *mut *mut face::Reference) -> HResult {
    match Face::load(&source, index) {
        Ok(f) => unsafe { face::give_reference(out, f, simulations) },
        Err(e) => e,
    }
}
unsafe extern "system" fn face_reference_from_file(_this: *mut (), file: *const (), index: u32, simulations: u32, out: *mut *mut face::Reference) -> HResult {
    match unsafe { file::source_of(file) } {
        Some(s) => unsafe { reference_to(s, index, simulations, out) },
        None => E_INVALIDARG,
    }
}
unsafe extern "system" fn face_reference(_this: *mut (), path: *const u16, written: *const u64, index: u32, simulations: u32, out: *mut *mut face::Reference) -> HResult {
    match unsafe { local_source(path, written) } {
        Ok(s) => unsafe { reference_to(s, index, simulations, out) },
        Err(e) => e,
    }
}

unsafe extern "system" fn system_fallback(_this: *mut (), out: *mut *mut Obj<()>) -> HResult {
    unsafe { give(out, &fallback::FALLBACK, ()) }
}

// -----| digits |-----

static DIGITS_VTBL: Vtbl<3> = vtbl![];
static DIGITS: Kind = Kind::of::<(), 3>(&[Guid(0x14885cc9, 0xbab0, 0x4f90, [0xb6, 0xed, 0x5c, 0x36, 0x6a, 0x2c, 0xd0, 0x3d])], &DIGITS_VTBL);

/// Which digits 0 to 9 are drawn as: themselves (DWRITE_NUMBER_SUBSTITUTION_
/// METHOD_NONE, 2), the one way there is here.
unsafe extern "system" fn number_substitution(_this: *mut (), method: u32, _locale: *const u16, _ignore_user: i32, out: *mut *mut Obj<()>) -> HResult {
    if method != 2 {
        com::say(b"[DWRITE] IDWriteFactory::CreateNumberSubstitution has only METHOD_NONE\n\0");
        return E_NOTIMPL;
    }
    unsafe { give(out, &DIGITS, ()) }
}

// -----| drawing |-----

unsafe extern "system" fn default_params(_this: *mut (), out: *mut *mut ParamsObj) -> HResult {
    unsafe { Params::DEFAULT.give(out) }
}
unsafe extern "system" fn monitor_params(_this: *mut (), _monitor: usize, out: *mut *mut ParamsObj) -> HResult {
    unsafe { Params::DEFAULT.give(out) }
}
unsafe extern "system" fn custom_params(_this: *mut (), gamma: f32, contrast: f32, level: f32, geometry: u32, mode: u32, out: *mut *mut ParamsObj) -> HResult {
    unsafe { Params { gamma, contrast, grey_contrast: contrast, level, geometry, mode, grid: 0 }.give(out) }
}
unsafe extern "system" fn custom_params1(_this: *mut (), gamma: f32, contrast: f32, grey_contrast: f32, level: f32, geometry: u32, mode: u32, out: *mut *mut ParamsObj) -> HResult {
    unsafe { Params { gamma, contrast, grey_contrast, level, geometry, mode, grid: 0 }.give(out) }
}
#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn custom_params2(
    _this: *mut (), gamma: f32, contrast: f32, grey_contrast: f32, level: f32, geometry: u32, mode: u32, grid: u32, out: *mut *mut ParamsObj,
) -> HResult {
    unsafe { Params { gamma, contrast, grey_contrast, level, geometry, mode, grid }.give(out) }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn run_analysis(
    _this: *mut (), run: *const Run, per_dip: f32, transform: *const Matrix, mode: u32, _measuring: u32, x: f32, y: f32, out: *mut *mut Analysis,
) -> HResult {
    unsafe { render::analyse(run, per_dip, transform, mode, false, (x, y), out) }
}
#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn run_analysis2(
    _this: *mut (), run: *const Run, transform: *const Matrix, mode: u32, _measuring: u32, _grid: u32, antialias: u32, x: f32, y: f32, out: *mut *mut Analysis,
) -> HResult {
    unsafe { render::analyse(run, 1.0, transform, mode, antialias == 1, (x, y), out) }
}

/// No font has its layered colour glyphs read, so no run has them.
unsafe extern "system" fn colour_run(_this: *mut ()) -> HResult {
    DWRITE_E_NOCOLOR
}

// -----| GDI |-----

static GDI_VTBL: Vtbl<8> = vtbl![
    font_from_logfont,
    font_to_logfont,
    face_to_logfont,
    missing!("IDWriteGdiInterop::CreateFontFaceFromHdc"),
    missing!("IDWriteGdiInterop::CreateBitmapRenderTarget"),
];
static GDI: Kind = Kind::of::<(), 8>(&[Guid(0x1edd9491, 0x9853, 0x4299, [0x89, 0x8f, 0x64, 0x32, 0x98, 0x3b, 0x6f, 0x3a])], &GDI_VTBL);

/// LOGFONTW
#[repr(C)]
#[derive(Clone, Copy)]
struct LogFont {
    height: i32,
    width: i32,
    escapement: i32,
    orientation: i32,
    weight: i32,
    italic: u8,
    underline: u8,
    strike: u8,
    charset: u8,
    precision: [u8; 4],
    name: [u16; 32],
}

unsafe extern "system" fn gdi_interop(_this: *mut (), out: *mut *mut Obj<()>) -> HResult {
    unsafe { give(out, &GDI, ()) }
}

/// By GDI's family name (one for each family of four), else DirectWrite's.
unsafe extern "system" fn font_from_logfont(_this: *mut (), log: *const LogFont, out: *mut *mut FontObj) -> HResult {
    if log.is_null() {
        return E_INVALIDARG;
    }
    let log = unsafe { &*log };
    let end = log.name.iter().position(|&c| c == 0).unwrap_or(32);
    let name = String::from_utf16_lossy(&log.name[..end]);
    let fonts = library::system();
    let gdi: Vec<usize> = (0..fonts.faces.len()).filter(|&i| fonts.faces[i].font.name(1).is_some_and(|n| library::same_name(&n, &name))).collect();
    let weight = if log.weight == 0 { 400 } else { log.weight };
    let best = gdi
        .into_iter()
        .min_by_key(|&i| {
            let f = &fonts.faces[i].font;
            (f.italic != (log.italic != 0), (f.weight as i32 - weight).abs())
        })
        .or_else(|| fonts.find(&name).map(|f| fonts.ranked(f, weight.max(1) as u32, 5, (log.italic != 0) as u32 * 2)[0]));
    match best {
        Some(face) => unsafe { give(out, &FONT, collection::FontRef { collection: fonts, face }) },
        None => DWRITE_E_NOFONT,
    }
}

fn logfont(face: &Face) -> LogFont {
    let mut name = [0u16; 32];
    let family = face.font.name(1).unwrap_or_else(|| face.font.family.clone());
    for (to, u) in name[..31].iter_mut().zip(family.encode_utf16()) {
        *to = u;
    }
    LogFont {
        height: 0, width: 0, escapement: 0, orientation: 0, weight: face.font.weight as i32, italic: (face.style != 0) as u8,
        underline: 0, strike: 0, charset: 1, precision: [0; 4], name,
    }
}

unsafe extern "system" fn font_to_logfont(_this: *mut (), font: *const FontObj, out: *mut LogFont, system: *mut i32) -> HResult {
    if !unsafe { is(font as *const (), &FONT) } || out.is_null() || system.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let f = (*font).body.face();
        *out = logfont(f);
        *system = library::system().faces.iter().any(|x| Arc::ptr_eq(x, f)) as i32;
    }
    S_OK
}
unsafe extern "system" fn face_to_logfont(_this: *mut (), p: *const (), out: *mut LogFont) -> HResult {
    match unsafe { face::of(p) } {
        Some(f) if !out.is_null() => {
            unsafe { *out = logfont(&f.face) };
            S_OK
        }
        _ => E_INVALIDARG,
    }
}
