//! IDWriteFontFile, and the loader and streams for files on the disk.

use alloc::sync::Arc;

use crate::com::*;
use crate::library::{map_file, Face, FileSource, Mapped};

// -----| IDWriteFontFile |-----

pub type FontFile = Obj<Arc<FileSource>>;

static FILE_VTBL: Vtbl<6> = vtbl![reference_key, loader, analyze];
pub static FILE: Kind = Kind::of::<Arc<FileSource>, 6>(&[Guid(0x739d886a, 0xcef5, 0x47dc, [0x87, 0x69, 0x1a, 0x8b, 0x41, 0xbe, 0xbb, 0xb0])], &FILE_VTBL);

/// The source of a file object of ours.
pub unsafe fn source_of(p: *const ()) -> Option<Arc<FileSource>> {
    unsafe { is(p, &FILE).then(|| (*(p as *const FontFile)).body.clone()) }
}

unsafe extern "system" fn reference_key(this: &FontFile, key: *mut *const u8, size: *mut u32) -> HResult {
    if key.is_null() || size.is_null() {
        return E_POINTER;
    }
    unsafe {
        *key = this.body.key.as_ptr();
        *size = this.body.key.len() as u32;
    }
    S_OK
}

unsafe extern "system" fn loader(this: &FontFile, out: *mut *mut ()) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = this.body.loader.give() };
    S_OK
}

/// Is it a font we can use? What isn't reads as "no", not as an error; not
/// being able to read the file is one.
unsafe extern "system" fn analyze(this: &FontFile, supported: *mut i32, file_type: *mut u32, face_type: *mut u32, faces: *mut u32) -> HResult {
    if supported.is_null() || file_type.is_null() || faces.is_null() {
        return E_POINTER;
    }
    let (ok, kind, face, count) = match this.body.data() {
        Err(e) => {
            unsafe { (*supported, *file_type, *faces) = (0, 0, 0) };
            return e;
        }
        Ok(d) => match Face::count_in(d) {
            Some((n, true)) => (1, 3, 2, n),
            Some((n, false)) => (1, 2, 1, n),
            None => (0, 0, 6, 0),
        },
    };
    unsafe {
        (*supported, *file_type, *faces) = (ok, kind, count);
        if !face_type.is_null() {
            *face_type = face;
        }
    }
    S_OK
}

// -----| IDWriteLocalFontFileLoader: one, for good |-----

const FONT_FILE_LOADER: Guid = Guid(0x727cad4e, 0xd6af, 0x4c9e, [0x8a, 0x08, 0xd6, 0x95, 0xb1, 0x1c, 0xaa, 0x49]);
const LOCAL_LOADER: Guid = Guid(0xb2d9f3ec, 0xc9fe, 0x4a11, [0xa2, 0xec, 0xd8, 0x62, 0x08, 0xf7, 0xc0, 0xa2]);

static LOCAL_VTBL: Vtbl<7> = vtbl![stream_from_key, path_length, path, write_time];
static LOCAL: Kind = Kind::of::<(), 7>(&[FONT_FILE_LOADER, LOCAL_LOADER], &LOCAL_VTBL);
static LOADER: crate::dllrt::Lock<Option<Held>> = crate::dllrt::Lock::new(None);

pub fn local_loader() -> Held {
    LOADER.lock().get_or_insert_with(|| Held(new(&LOCAL, ()) as *mut ())).clone()
}

pub unsafe fn is_local(p: *const ()) -> bool {
    unsafe { is(p, &LOCAL) }
}

unsafe fn key_path(key: *const u8, size: u32) -> Option<alloc::vec::Vec<u16>> {
    if key.is_null() {
        return None;
    }
    FileSource::path_of(unsafe { core::slice::from_raw_parts(key, size as usize) })
}

unsafe extern "system" fn stream_from_key(_this: *mut (), key: *const u8, size: u32, out: *mut *mut Obj<Mapped>) -> HResult {
    let Some(path) = (unsafe { key_path(key, size) }) else { return E_INVALIDARG };
    match map_file(&path) {
        Some(f) => unsafe { give(out, &STREAM, f) },
        None => DWRITE_E_FILENOTFOUND,
    }
}

unsafe extern "system" fn path_length(_this: *mut (), key: *const u8, size: u32, length: *mut u32) -> HResult {
    let Some(path) = (unsafe { key_path(key, size) }) else { return E_INVALIDARG };
    unsafe { *length = path.len() as u32 };
    S_OK
}

unsafe extern "system" fn path(_this: *mut (), key: *const u8, size: u32, out: *mut u16, room: u32) -> HResult {
    let Some(path) = (unsafe { key_path(key, size) }) else { return E_INVALIDARG };
    unsafe { crate::text_out(&path, out, room) }
}

unsafe extern "system" fn write_time(_this: *mut (), key: *const u8, size: u32, out: *mut u64) -> HResult {
    if key.is_null() || size < 8 {
        return E_INVALIDARG;
    }
    unsafe { core::ptr::write_unaligned(out, core::ptr::read_unaligned(key as *const u64)) };
    S_OK
}

// -----| IDWriteFontFileStream over a mapped file |-----

static STREAM_VTBL: Vtbl<7> = vtbl![read_fragment, release_fragment, file_size, last_write];
static STREAM: Kind = Kind::of::<Mapped, 7>(&[Guid(0x6d4865fe, 0x0ab8, 0x4d91, [0x8f, 0x62, 0x5d, 0xd6, 0xbe, 0x34, 0xa3, 0xe0])], &STREAM_VTBL);

unsafe extern "system" fn read_fragment(this: &Obj<Mapped>, start: *mut *const u8, offset: u64, size: u64, context: *mut *mut ()) -> HResult {
    let all = this.body.data;
    if offset.checked_add(size).is_none_or(|end| end > all.len() as u64) {
        return E_FAIL;
    }
    unsafe {
        *start = all.as_ptr().add(offset as usize);
        *context = core::ptr::null_mut();
    }
    S_OK
}

unsafe extern "system" fn release_fragment(_this: *mut (), _context: *mut ()) {}

unsafe extern "system" fn file_size(this: &Obj<Mapped>, out: *mut u64) -> HResult {
    unsafe { *out = this.body.data.len() as u64 };
    S_OK
}

unsafe extern "system" fn last_write(this: &Obj<Mapped>, out: *mut u64) -> HResult {
    unsafe { *out = this.body.written };
    S_OK
}
