//! OLE's clipboard and drag-and-drop (ole32's OleSetClipboard,
//! OleGetClipboard, RegisterDragDrop, DoDragDrop, ReleaseStgMedium; ole32.dll
//! forwards them here, where the windows and the clipboard are).
//!
//! Data goes between programs as the clipboard's does (nt_abi::clip): a
//! program's IDataObject is read out in its formats (memory; a bitmap as a
//! DIB; a stream read whole) and published; the other side gets an
//! IDataObject of its own over that data. So:
//!
//! - OleSetClipboard puts an object's formats on the clipboard;
//!   OleGetClipboard gives an object over the clipboard.
//! - A window takes drops with RegisterDragDrop (the IDropTarget kept as
//!   the window's "OleDropTargetInterface" property, as on Windows).
//!   Files dragged from the desktop or a File Manager reach it as an
//!   IDataObject with CF_HDROP (message.rs, VEIL_DROP).
//! - DoDragDrop runs the drag: over this program's own windows their
//!   targets are called directly; over another program's, the kernel asks
//!   that program (VEIL_OLEDRAG, answered by `drag_question` there with
//!   its target's effect); over the desktop or a File Manager folder,
//!   files are copied there.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use nt_abi::clip;

use crate::clipboard::{self as cb, CF_BITMAP, CF_DIB, CF_HDROP, CF_UNICODETEXT};
use crate::dllrt::Lock;
use crate::{state, Bool, Hwnd};

type HResult = i32;

const S_OK: HResult = 0;
const S_FALSE: HResult = 1;
const E_NOINTERFACE: HResult = 0x8000_4002u32 as i32;
const E_NOTIMPL: HResult = 0x8000_4001u32 as i32;
const E_INVALIDARG: HResult = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;
const DV_E_FORMATETC: HResult = 0x8004_0064u32 as i32;
const DV_E_TYMED: HResult = 0x8004_0069u32 as i32;
const DV_E_DVASPECT: HResult = 0x8004_006Bu32 as i32;
const DATA_S_SAMEFORMATETC: HResult = 0x0004_0130;
const OLE_E_ADVISENOTSUPPORTED: HResult = 0x8004_0003u32 as i32;
const CLIPBRD_E_CANT_OPEN: HResult = 0x8004_01D0u32 as i32;
const DRAGDROP_E_NOTREGISTERED: HResult = 0x8004_0100u32 as i32;
const DRAGDROP_E_ALREADYREGISTERED: HResult = 0x8004_0101u32 as i32;
const DRAGDROP_E_INVALIDHWND: HResult = 0x8004_0102u32 as i32;
const DRAGDROP_S_DROP: HResult = 0x0004_0100;
const DRAGDROP_S_CANCEL: HResult = 0x0004_0101;

const TYMED_HGLOBAL: u32 = 1;
const TYMED_FILE: u32 = 2;
const TYMED_ISTREAM: u32 = 4;
const TYMED_ISTORAGE: u32 = 8;
const TYMED_GDI: u32 = 16;
const DVASPECT_CONTENT: u32 = 1;
const DATADIR_GET: u32 = 1;

pub const DROPEFFECT_NONE: u32 = 0;
pub const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_LINK: u32 = 4;

const MK_LBUTTON: u32 = 1;
const MK_RBUTTON: u32 = 2;
const MK_SHIFT: u32 = 4;
const MK_CONTROL: u32 = 8;
const MK_MBUTTON: u32 = 0x10;
const MK_ALT: u32 = 0x20;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalFree(p: *mut u8) -> *mut u8;
    fn CoTaskMemFree(p: *mut u8);
    fn Sleep(ms: u32);
    fn GetTickCount() -> u32;
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Guid([u8; 16]);

const fn iid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    let a = d1.to_le_bytes();
    let b = d2.to_le_bytes();
    let c = d3.to_le_bytes();
    Guid([a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]])
}

const OLE_TAIL: [u8; 8] = [0xC0, 0, 0, 0, 0, 0, 0, 0x46];
const IID_IUNKNOWN: Guid = iid(0, 0, 0, OLE_TAIL);
const IID_IDATAOBJECT: Guid = iid(0x10E, 0, 0, OLE_TAIL);
const IID_IENUMFORMATETC: Guid = iid(0x103, 0, 0, OLE_TAIL);

/// FORMATETC.
#[repr(C)]
#[derive(Clone, Copy)]
struct FormatEtc {
    cf: u16,
    ptd: u64,
    aspect: u32,
    lindex: i32,
    tymed: u32,
}

/// STGMEDIUM.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct StgMedium {
    tymed: u32,
    data: u64,
    unk_release: u64,
}

// -----| calling another's COM objects |-----

/// Entry `i` of `obj`'s vtable.
unsafe fn slot(obj: u64, i: usize) -> usize {
    unsafe { *(*(obj as *const *const usize)).add(i) }
}

unsafe fn add_ref(obj: u64) {
    if obj != 0 {
        let f: unsafe extern "system" fn(u64) -> u32 = unsafe { core::mem::transmute(slot(obj, 1)) };
        unsafe { f(obj) };
    }
}

unsafe fn release(obj: u64) {
    if obj != 0 {
        let f: unsafe extern "system" fn(u64) -> u32 = unsafe { core::mem::transmute(slot(obj, 2)) };
        unsafe { f(obj) };
    }
}

/// POINTL by value (8 bytes: in a register).
fn pointl(x: i32, y: i32) -> u64 {
    x as u32 as u64 | (y as u32 as u64) << 32
}

// -----| data: where an object of ours gets it |-----

#[derive(Clone)]
enum Source {
    /// Formats held here (files dropped from the desktop).
    Local(Vec<(u32, Vec<u8>)>),
    /// A drag another program started (its token).
    Drag(u64),
    /// The clipboard.
    Clipboard,
}

impl Source {
    /// The formats it has, then those Windows makes from them.
    fn formats(&self) -> Vec<u32> {
        let mut f: Vec<u32> = match self {
            Source::Local(l) => l.iter().map(|e| e.0).collect(),
            Source::Drag(t) => cb::kernel_formats(*t).into_iter().map(|e| e.0).collect(),
            Source::Clipboard => {
                let mut v = Vec::new();
                let mut after = 0;
                loop {
                    after = cb::EnumClipboardFormats(after);
                    if after == 0 {
                        break;
                    }
                    v.push(after);
                }
                v
            }
        };
        if !matches!(self, Source::Clipboard) {
            for extra in [CF_UNICODETEXT, cb::CF_TEXT, CF_DIB, CF_BITMAP] {
                if !f.contains(&extra) && cb::made_from(extra, &f).is_some() {
                    f.push(extra);
                }
            }
        }
        f
    }

    /// Format `f`'s bytes (not CF_BITMAP: that's a handle, `bitmap`).
    fn bytes(&self, f: u32) -> Option<Vec<u8>> {
        let direct = match self {
            Source::Local(l) => l.iter().find(|e| e.0 == f).map(|e| e.1.clone()),
            Source::Drag(t) => cb::kernel_read(*t, f),
            Source::Clipboard => {
                if cb::OpenClipboard(0) == 0 {
                    return None;
                }
                let h = cb::GetClipboardData(f);
                let b = cb::bytes_of(h);
                cb::CloseClipboard();
                return b;
            }
        };
        if direct.is_some() {
            return direct;
        }
        // Made from another it has (the clipboard makes its own).
        let have = self.formats();
        let src = cb::made_from(f, &have)?;
        if src == CF_BITMAP {
            return None;
        }
        let b = self.bytes(src)?;
        cb::convert(f, src, &b)
    }

    /// CF_BITMAP: a new bitmap from the data's DIB (the caller deletes it,
    /// so never the clipboard's own).
    fn bitmap(&self) -> u64 {
        self.bytes(CF_DIB).map_or(0, |d| cb::bitmap_of_dib(&d))
    }
}

// -----| IDataObject (ours) |-----

#[repr(C)]
struct DataObject {
    vtbl: *const DataObjectVtbl,
    refs: AtomicU32,
    src: Source,
}

#[repr(C)]
struct DataObjectVtbl {
    query_interface: unsafe extern "system" fn(*mut DataObject, *const Guid, *mut u64) -> HResult,
    add_ref: unsafe extern "system" fn(*mut DataObject) -> u32,
    release: unsafe extern "system" fn(*mut DataObject) -> u32,
    get_data: unsafe extern "system" fn(*mut DataObject, *const FormatEtc, *mut StgMedium) -> HResult,
    get_data_here: unsafe extern "system" fn(*mut DataObject, *const FormatEtc, *mut StgMedium) -> HResult,
    query_get_data: unsafe extern "system" fn(*mut DataObject, *const FormatEtc) -> HResult,
    get_canonical: unsafe extern "system" fn(*mut DataObject, *const FormatEtc, *mut FormatEtc) -> HResult,
    set_data: unsafe extern "system" fn(*mut DataObject, *const FormatEtc, *mut StgMedium, Bool) -> HResult,
    enum_format_etc: unsafe extern "system" fn(*mut DataObject, u32, *mut u64) -> HResult,
    d_advise: unsafe extern "system" fn(*mut DataObject, *const FormatEtc, u32, u64, *mut u32) -> HResult,
    d_unadvise: unsafe extern "system" fn(*mut DataObject, u32) -> HResult,
    enum_d_advise: unsafe extern "system" fn(*mut DataObject, *mut u64) -> HResult,
}

static DATA_OBJECT_VTBL: DataObjectVtbl = DataObjectVtbl {
    query_interface: do_query_interface,
    add_ref: do_add_ref,
    release: do_release,
    get_data: do_get_data,
    get_data_here: do_get_data_here,
    query_get_data: do_query_get_data,
    get_canonical: do_get_canonical,
    set_data: do_set_data,
    enum_format_etc: do_enum_format_etc,
    d_advise: do_d_advise,
    d_unadvise: do_d_unadvise,
    enum_d_advise: do_enum_d_advise,
};

fn new_data_object(src: Source) -> u64 {
    Box::into_raw(Box::new(DataObject { vtbl: &DATA_OBJECT_VTBL, refs: AtomicU32::new(1), src })) as u64
}

unsafe extern "system" fn do_query_interface(this: *mut DataObject, riid: *const Guid, out: *mut u64) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = unsafe { *riid };
    if id == IID_IUNKNOWN || id == IID_IDATAOBJECT {
        unsafe { do_add_ref(this) };
        unsafe { *out = this as u64 };
        return S_OK;
    }
    unsafe { *out = 0 };
    E_NOINTERFACE
}

unsafe extern "system" fn do_add_ref(this: *mut DataObject) -> u32 {
    unsafe { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "system" fn do_release(this: *mut DataObject) -> u32 {
    let n = unsafe { (*this).refs.fetch_sub(1, Ordering::AcqRel) } - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(this) });
    }
    n
}

/// Can it give `fe`: Ok(the medium kind), or the error.
fn check(src: &Source, fe: &FormatEtc) -> Result<u32, HResult> {
    if fe.aspect != DVASPECT_CONTENT {
        return Err(DV_E_DVASPECT);
    }
    let f = fe.cf as u32;
    if !src.formats().contains(&f) {
        return Err(DV_E_FORMATETC);
    }
    if f == CF_BITMAP {
        return if fe.tymed & TYMED_GDI != 0 { Ok(TYMED_GDI) } else { Err(DV_E_TYMED) };
    }
    if fe.tymed & TYMED_HGLOBAL != 0 { Ok(TYMED_HGLOBAL) } else { Err(DV_E_TYMED) }
}

unsafe extern "system" fn do_get_data(this: *mut DataObject, fe: *const FormatEtc, out: *mut StgMedium) -> HResult {
    if fe.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let (src, fe) = unsafe { (&(*this).src, *fe) };
    let tymed = match check(src, &fe) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let h = if tymed == TYMED_GDI {
        src.bitmap()
    } else {
        match src.bytes(fe.cf as u32) {
            Some(b) => cb::block_of(&b),
            None => return DV_E_FORMATETC,
        }
    };
    if h == 0 {
        return E_OUTOFMEMORY;
    }
    // The caller's to free (ReleaseStgMedium).
    unsafe { *out = StgMedium { tymed, data: h, unk_release: 0 } };
    S_OK
}

unsafe extern "system" fn do_get_data_here(_this: *mut DataObject, _fe: *const FormatEtc, _m: *mut StgMedium) -> HResult {
    DV_E_TYMED
}

unsafe extern "system" fn do_query_get_data(this: *mut DataObject, fe: *const FormatEtc) -> HResult {
    if fe.is_null() {
        return E_INVALIDARG;
    }
    match check(unsafe { &(*this).src }, unsafe { &*fe }) {
        Ok(_) => S_OK,
        Err(e) => e,
    }
}

unsafe extern "system" fn do_get_canonical(_this: *mut DataObject, _fe: *const FormatEtc, out: *mut FormatEtc) -> HResult {
    if !out.is_null() {
        unsafe { (*out).ptd = 0 };
    }
    DATA_S_SAMEFORMATETC
}

unsafe extern "system" fn do_set_data(_this: *mut DataObject, _fe: *const FormatEtc, _m: *mut StgMedium, _release: Bool) -> HResult {
    E_NOTIMPL
}

unsafe extern "system" fn do_enum_format_etc(this: *mut DataObject, dir: u32, out: *mut u64) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if dir != DATADIR_GET {
        unsafe { *out = 0 };
        return E_NOTIMPL;
    }
    let list: Vec<FormatEtc> = unsafe { &(*this).src }.formats().into_iter().map(|f| FormatEtc {
        cf: f as u16,
        ptd: 0,
        aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: if f == CF_BITMAP { TYMED_GDI } else { TYMED_HGLOBAL },
    }).collect();
    unsafe { *out = new_enum(list, 0) };
    S_OK
}

unsafe extern "system" fn do_d_advise(_this: *mut DataObject, _fe: *const FormatEtc, _f: u32, _sink: u64, _c: *mut u32) -> HResult {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn do_d_unadvise(_this: *mut DataObject, _c: u32) -> HResult {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn do_enum_d_advise(_this: *mut DataObject, out: *mut u64) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    OLE_E_ADVISENOTSUPPORTED
}

// -----| IEnumFORMATETC (ours) |-----

#[repr(C)]
struct EnumFormats {
    vtbl: *const EnumVtbl,
    refs: AtomicU32,
    list: Vec<FormatEtc>,
    at: usize,
}

#[repr(C)]
struct EnumVtbl {
    query_interface: unsafe extern "system" fn(*mut EnumFormats, *const Guid, *mut u64) -> HResult,
    add_ref: unsafe extern "system" fn(*mut EnumFormats) -> u32,
    release: unsafe extern "system" fn(*mut EnumFormats) -> u32,
    next: unsafe extern "system" fn(*mut EnumFormats, u32, *mut FormatEtc, *mut u32) -> HResult,
    skip: unsafe extern "system" fn(*mut EnumFormats, u32) -> HResult,
    reset: unsafe extern "system" fn(*mut EnumFormats) -> HResult,
    clone: unsafe extern "system" fn(*mut EnumFormats, *mut u64) -> HResult,
}

static ENUM_VTBL: EnumVtbl = EnumVtbl {
    query_interface: en_query_interface,
    add_ref: en_add_ref,
    release: en_release,
    next: en_next,
    skip: en_skip,
    reset: en_reset,
    clone: en_clone,
};

fn new_enum(list: Vec<FormatEtc>, at: usize) -> u64 {
    Box::into_raw(Box::new(EnumFormats { vtbl: &ENUM_VTBL, refs: AtomicU32::new(1), list, at })) as u64
}

unsafe extern "system" fn en_query_interface(this: *mut EnumFormats, riid: *const Guid, out: *mut u64) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = unsafe { *riid };
    if id == IID_IUNKNOWN || id == IID_IENUMFORMATETC {
        unsafe { en_add_ref(this) };
        unsafe { *out = this as u64 };
        return S_OK;
    }
    unsafe { *out = 0 };
    E_NOINTERFACE
}

unsafe extern "system" fn en_add_ref(this: *mut EnumFormats) -> u32 {
    unsafe { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "system" fn en_release(this: *mut EnumFormats) -> u32 {
    let n = unsafe { (*this).refs.fetch_sub(1, Ordering::AcqRel) } - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(this) });
    }
    n
}

unsafe extern "system" fn en_next(this: *mut EnumFormats, n: u32, out: *mut FormatEtc, got: *mut u32) -> HResult {
    let e = unsafe { &mut *this };
    let mut k = 0u32;
    while k < n && e.at < e.list.len() {
        unsafe { *out.add(k as usize) = e.list[e.at] };
        e.at += 1;
        k += 1;
    }
    if !got.is_null() {
        unsafe { *got = k };
    }
    if k == n { S_OK } else { S_FALSE }
}

unsafe extern "system" fn en_skip(this: *mut EnumFormats, n: u32) -> HResult {
    let e = unsafe { &mut *this };
    e.at = (e.at + n as usize).min(e.list.len());
    if e.at < e.list.len() { S_OK } else { S_FALSE }
}

unsafe extern "system" fn en_reset(this: *mut EnumFormats) -> HResult {
    unsafe { (*this).at = 0 };
    S_OK
}

unsafe extern "system" fn en_clone(this: *mut EnumFormats, out: *mut u64) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let e = unsafe { &*this };
    unsafe { *out = new_enum(e.list.clone(), e.at) };
    S_OK
}

// -----| reading another's IDataObject |-----

/// Read stream `s` from its start, whole (up to the clipboard's limit).
unsafe fn read_stream(s: u64) -> Option<Vec<u8>> {
    let seek: unsafe extern "system" fn(u64, i64, u32, *mut u64) -> HResult = unsafe { core::mem::transmute(slot(s, 5)) };
    let read: unsafe extern "system" fn(u64, *mut u8, u32, *mut u32) -> HResult = unsafe { core::mem::transmute(slot(s, 3)) };
    let mut pos = 0u64;
    unsafe { seek(s, 0, 0, &mut pos) };
    let mut out: Vec<u8> = Vec::new();
    let mut buf = alloc::vec![0u8; 64 * 1024];
    loop {
        let mut n = 0u32;
        let hr = unsafe { read(s, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        if hr < 0 {
            return None;
        }
        out.extend_from_slice(&buf[..n as usize]);
        if n == 0 || out.len() > 64 << 20 {
            break;
        }
    }
    Some(out)
}

/// One format of object `obj`, as described by `fe` (its medium the
/// object's choice among those it offers): the bytes, or a bitmap's DIB.
unsafe fn get_one(obj: u64, mut fe: FormatEtc) -> Option<(u32, Vec<u8>)> {
    let get: unsafe extern "system" fn(u64, *const FormatEtc, *mut StgMedium) -> HResult = unsafe { core::mem::transmute(slot(obj, 3)) };
    let f = fe.cf as u32;
    fe.tymed = if f == CF_BITMAP && fe.tymed & TYMED_GDI != 0 {
        TYMED_GDI
    } else if fe.tymed & TYMED_HGLOBAL != 0 {
        TYMED_HGLOBAL
    } else if fe.tymed & TYMED_ISTREAM != 0 {
        TYMED_ISTREAM
    } else {
        return None;
    };
    let mut m = StgMedium { tymed: 0, data: 0, unk_release: 0 };
    if unsafe { get(obj, &fe, &mut m) } < 0 {
        return None;
    }
    let got = match m.tymed {
        TYMED_HGLOBAL => cb::bytes_of(m.data).map(|b| (f, b)),
        TYMED_GDI if f == CF_BITMAP => cb::dib_of_bitmap(m.data).map(|d| (CF_DIB, d)),
        TYMED_ISTREAM => unsafe { read_stream(m.data) }.map(|b| (f, b)),
        _ => None,
    };
    unsafe { ReleaseStgMedium(&mut m) };
    got
}

/// Every format of `obj` that can be shared, as bytes.
pub(crate) unsafe fn read_object(obj: u64) -> Vec<(u32, Vec<u8>)> {
    let mut out: Vec<(u32, Vec<u8>)> = Vec::new();
    let push = |item: Option<(u32, Vec<u8>)>, out: &mut Vec<(u32, Vec<u8>)>| {
        if let Some(it) = item {
            if !out.iter().any(|o| o.0 == it.0) {
                out.push(it);
            }
        }
    };
    let enum_fe: unsafe extern "system" fn(u64, u32, *mut u64) -> HResult = unsafe { core::mem::transmute(slot(obj, 8)) };
    let mut en = 0u64;
    if unsafe { enum_fe(obj, DATADIR_GET, &mut en) } >= 0 && en != 0 {
        let next: unsafe extern "system" fn(u64, u32, *mut FormatEtc, *mut u32) -> HResult = unsafe { core::mem::transmute(slot(en, 3)) };
        let mut guard = 0;
        loop {
            let mut fe = FormatEtc { cf: 0, ptd: 0, aspect: 0, lindex: 0, tymed: 0 };
            let mut n = 0u32;
            if unsafe { next(en, 1, &mut fe, &mut n) } != S_OK || n == 0 {
                break;
            }
            if fe.ptd != 0 {
                unsafe { CoTaskMemFree(fe.ptd as *mut u8) };
                fe.ptd = 0;
            }
            guard += 1;
            if guard > 256 {
                break;
            }
            // Content as a whole (not one of several files' contents, nor a
            // thumbnail): what the clipboard shares.
            if fe.aspect != DVASPECT_CONTENT || fe.lindex != -1 {
                continue;
            }
            let item = unsafe { get_one(obj, fe) };
            push(item, &mut out);
        }
        unsafe { release(en) };
    } else {
        // No list: the formats programs share most, if it has them.
        for (f, t) in [(CF_UNICODETEXT, TYMED_HGLOBAL), (cb::CF_TEXT, TYMED_HGLOBAL), (CF_HDROP, TYMED_HGLOBAL), (CF_DIB, TYMED_HGLOBAL), (CF_BITMAP, TYMED_GDI)] {
            let fe = FormatEtc { cf: f as u16, ptd: 0, aspect: DVASPECT_CONTENT, lindex: -1, tymed: t };
            let item = unsafe { get_one(obj, fe) };
            push(item, &mut out);
        }
    }
    out
}

// -----| ole32's functions |-----

/// ReleaseStgMedium: free what GetData gave.
#[no_mangle]
pub unsafe extern "system" fn ReleaseStgMedium(m: *mut StgMedium) {
    if m.is_null() {
        return;
    }
    let s = unsafe { *m };
    if s.unk_release != 0 {
        // The object frees it itself.
        unsafe { release(s.unk_release) };
    } else {
        match s.tymed {
            TYMED_HGLOBAL if s.data != 0 => {
                unsafe { GlobalFree(s.data as *mut u8) };
            }
            TYMED_FILE if s.data != 0 => unsafe { CoTaskMemFree(s.data as *mut u8) },
            TYMED_ISTREAM | TYMED_ISTORAGE => unsafe { release(s.data) },
            TYMED_GDI if s.data != 0 => {
                unsafe { crate::DeleteObject(s.data) };
            }
            _ => {}
        }
    }
    unsafe { (*m).tymed = 0 };
}

/// The object last put on the clipboard (OleSetClipboard), and the
/// clipboard's sequence number then.
static CURRENT: Lock<(u64, u32)> = Lock::new((0, 0));

#[no_mangle]
pub unsafe extern "system" fn OleSetClipboard(obj: u64) -> HResult {
    let items = if obj != 0 { unsafe { read_object(obj) } } else { Vec::new() };
    if cb::OpenClipboard(0) == 0 {
        return CLIPBRD_E_CANT_OPEN;
    }
    cb::EmptyClipboard();
    for (f, b) in &items {
        let h = if *f == CF_BITMAP { cb::bitmap_of_dib(b) } else { cb::block_of(b) };
        cb::SetClipboardData(*f, h);
    }
    cb::CloseClipboard();
    let old = {
        let mut c = CURRENT.lock();
        let old = c.0;
        *c = (obj, cb::GetClipboardSequenceNumber());
        old
    };
    unsafe { add_ref(obj) };
    unsafe { release(old) };
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn OleGetClipboard(out: *mut u64) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = new_data_object(Source::Clipboard) };
    S_OK
}

/// The data is on the clipboard already (OleSetClipboard read it all): the
/// object is let go.
#[no_mangle]
pub extern "system" fn OleFlushClipboard() -> HResult {
    let old = core::mem::replace(&mut CURRENT.lock().0, 0);
    unsafe { release(old) };
    S_OK
}

#[no_mangle]
pub extern "system" fn OleIsCurrentClipboard(obj: u64) -> HResult {
    let c = *CURRENT.lock();
    if obj != 0 && c.0 == obj && c.1 == cb::GetClipboardSequenceNumber() { S_OK } else { S_FALSE }
}

// -----| drop targets |-----

/// "OleDropTargetInterface", the property Windows keeps a window's
/// IDropTarget in.
fn prop_name() -> Vec<u16> {
    "OleDropTargetInterface\0".encode_utf16().collect()
}

fn target_of(hwnd: Hwnd) -> u64 {
    let n = prop_name();
    crate::clipboard::GetPropW(hwnd, n.as_ptr() as u64)
}

#[no_mangle]
pub unsafe extern "system" fn RegisterDragDrop(hwnd: Hwnd, target: u64) -> HResult {
    if target == 0 {
        return E_INVALIDARG;
    }
    if state().get(hwnd).is_none() {
        return DRAGDROP_E_INVALIDHWND;
    }
    if target_of(hwnd) != 0 {
        return DRAGDROP_E_ALREADYREGISTERED;
    }
    unsafe { add_ref(target) };
    let n = prop_name();
    crate::clipboard::SetPropW(hwnd, n.as_ptr() as u64, target);
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn RevokeDragDrop(hwnd: Hwnd) -> HResult {
    let n = prop_name();
    let t = crate::clipboard::RemovePropW(hwnd, n.as_ptr() as u64);
    if t == 0 {
        return DRAGDROP_E_NOTREGISTERED;
    }
    unsafe { release(t) };
    S_OK
}

/// The window at screen point (x, y) in top-level window `top` that takes
/// drops (it, or the nearest of its parents with a drop target): the
/// window and its IDropTarget.
fn target_at(top: Hwnd, x: i32, y: i32) -> Option<(Hwnd, u64)> {
    let mut h = {
        let s = state();
        let root = s.get(top)?;
        let (ox, oy) = s.client_to_screen(top);
        let (rx, ry) = (x - ox, y - oy);
        if rx >= 0 && ry >= 0 && rx < root.client_w() && ry < root.client_h() {
            crate::window::child_at(&s, top, rx, ry)
        } else {
            top
        }
    };
    loop {
        let t = target_of(h);
        if t != 0 {
            return Some((h, t));
        }
        let parent = state().get(h)?.parent;
        if parent == 0 {
            return None;
        }
        h = parent;
    }
}

/// Has top-level window `top` a drop target at screen point (x, y)?
pub(crate) fn has_target_at(top: Hwnd, x: i32, y: i32) -> bool {
    target_at(top, x, y).is_some()
}

unsafe fn drag_enter(target: u64, obj: u64, keys: u32, x: i32, y: i32, effect: u32) -> u32 {
    let f: unsafe extern "system" fn(u64, u64, u32, u64, *mut u32) -> HResult = unsafe { core::mem::transmute(slot(target, 3)) };
    let mut e = effect;
    if unsafe { f(target, obj, keys, pointl(x, y), &mut e) } < 0 {
        return DROPEFFECT_NONE;
    }
    e & effect
}

unsafe fn drag_over(target: u64, keys: u32, x: i32, y: i32, effect: u32) -> u32 {
    let f: unsafe extern "system" fn(u64, u32, u64, *mut u32) -> HResult = unsafe { core::mem::transmute(slot(target, 4)) };
    let mut e = effect;
    if unsafe { f(target, keys, pointl(x, y), &mut e) } < 0 {
        return DROPEFFECT_NONE;
    }
    e & effect
}

unsafe fn drag_leave(target: u64) {
    let f: unsafe extern "system" fn(u64) -> HResult = unsafe { core::mem::transmute(slot(target, 5)) };
    unsafe { f(target) };
}

unsafe fn drop_on(target: u64, obj: u64, keys: u32, x: i32, y: i32, effect: u32) -> u32 {
    let f: unsafe extern "system" fn(u64, u64, u32, u64, *mut u32) -> HResult = unsafe { core::mem::transmute(slot(target, 6)) };
    let mut e = effect;
    if unsafe { f(target, obj, keys, pointl(x, y), &mut e) } < 0 {
        return DROPEFFECT_NONE;
    }
    e & effect
}

/// A drag over this program's windows: which target it's over, and the
/// object the targets are given.
struct Over {
    target: u64,
    obj: u64,
    effect: u32,
}

impl Over {
    /// The pointer is at (x, y) over `now` (a target, or none): the old
    /// target hears it's left, a new one that the drag entered, the same
    /// one that it moved. The effect the target gives.
    unsafe fn step(&mut self, now: Option<u64>, keys: u32, x: i32, y: i32, effects: u32) -> u32 {
        let now = now.unwrap_or(0);
        if now != self.target {
            if self.target != 0 {
                unsafe { drag_leave(self.target) };
            }
            self.target = now;
            self.effect = if now != 0 { unsafe { drag_enter(now, self.obj, keys, x, y, effects) } } else { DROPEFFECT_NONE };
        } else if now != 0 {
            self.effect = unsafe { drag_over(now, keys, x, y, effects) };
        }
        self.effect
    }

    /// Let go: the target takes it (if it would), else hears it left.
    unsafe fn drop_here(&mut self, keys: u32, x: i32, y: i32, effects: u32) -> u32 {
        let t = core::mem::replace(&mut self.target, 0);
        if t == 0 {
            return DROPEFFECT_NONE;
        }
        if self.effect == DROPEFFECT_NONE {
            unsafe { drag_leave(t) };
            return DROPEFFECT_NONE;
        }
        unsafe { drop_on(t, self.obj, keys, x, y, effects) }
    }

    unsafe fn leave(&mut self) {
        let t = core::mem::replace(&mut self.target, 0);
        if t != 0 {
            unsafe { drag_leave(t) };
        }
    }
}

/// Files the desktop dropped on top-level window `top` at screen point
/// (x, y): to the drop target there, if there is one, as an IDataObject
/// with CF_HDROP (and Explorer's other formats for files). False if no
/// target is there (WM_DROPFILES is tried then).
pub(crate) fn desktop_drop(top: Hwnd, x: i32, y: i32, files: &[u16]) -> bool {
    let Some((_, target)) = target_at(top, x, y) else { return false };
    let mut hdrop: Vec<u8> = Vec::new();
    for v in [20u32, x as u32, y as u32, 0, 1] {
        hdrop.extend_from_slice(&v.to_le_bytes());
    }
    hdrop.extend(files.iter().flat_map(|u| u.to_le_bytes()));
    let first: Vec<u16> = files.iter().copied().take_while(|&u| u != 0).chain(core::iter::once(0)).collect();
    let mut formats = alloc::vec![(CF_HDROP, hdrop)];
    formats.push((cb::register(&"FileNameW".encode_utf16().collect::<Vec<u16>>()), first.iter().flat_map(|u| u.to_le_bytes()).collect()));
    formats.push((cb::register(&"Preferred DropEffect".encode_utf16().collect::<Vec<u16>>()), DROPEFFECT_COPY.to_le_bytes().to_vec()));
    let obj = new_data_object(Source::Local(formats));
    let effects = DROPEFFECT_COPY | DROPEFFECT_LINK;
    let mut o = Over { target: 0, obj, effect: 0 };
    unsafe {
        o.step(Some(target), MK_LBUTTON, x, y, effects);
        o.drop_here(0, x, y, effects);
        release(obj);
    }
    true
}

// -----| a drag from another program (answering the kernel's questions) |-----

/// Drags from other programs over this one: (token, where it is).
static REMOTE: Lock<Vec<(u64, Over)>> = Lock::new(Vec::new());

/// The kernel asks about a drag over this program's top-level window
/// m.hwnd (nt_abi::clip::drag::VEIL_OLEDRAG): this program's drop target
/// there is told, and its effect is the answer. Windows that take only
/// WM_DROPFILES get the files that way, as Windows' shell gives them.
pub(crate) fn drag_question(m: &nt_abi::Msg) {
    use clip::drag;
    let token = m.wparam;
    let phase = m.lparam & 0xFF;
    let keys = ((m.lparam >> 8) & 0xFFFF_FFFF) as u32;
    let effects = ((m.lparam >> 40) & 0xFF) as u32;
    let (x, y) = (m.pt_x, m.pt_y);
    let mut st = {
        let mut r = REMOTE.lock();
        match r.iter().position(|e| e.0 == token) {
            Some(i) => r.remove(i).1,
            None => Over { target: 0, obj: 0, effect: 0 },
        }
    };
    let answer = match phase {
        drag::PHASE_LEAVE => {
            unsafe { st.leave() };
            DROPEFFECT_NONE
        }
        _ => {
            if st.obj == 0 {
                st.obj = new_data_object(Source::Drag(token));
            }
            let at = target_at(m.hwnd, x, y).map(|t| t.1);
            let e = unsafe { st.step(at, keys, x, y, effects) };
            let e = if at.is_none() { files_only(m.hwnd, token, x, y, effects, phase == drag::PHASE_DROP) } else { e };
            if phase == drag::PHASE_DROP {
                if at.is_some() { unsafe { st.drop_here(keys, x, y, effects) } } else { e }
            } else {
                e
            }
        }
    };
    let done = phase != drag::PHASE_OVER;
    if done {
        unsafe { release(core::mem::replace(&mut st.obj, 0)) };
    } else {
        REMOTE.lock().push((token, st));
    }
    if m.private != 0 {
        unsafe { crate::VeilUserReply(m.private, answer as i64) };
    }
}

/// No drop target at (x, y): a window there that takes WM_DROPFILES gets
/// the drag's files (on `drop`). The effect: a copy, or nothing.
fn files_only(top: Hwnd, token: u64, x: i32, y: i32, effects: u32, drop: bool) -> u32 {
    if effects & DROPEFFECT_COPY == 0 || !cb::kernel_formats(token).iter().any(|f| f.0 == CF_HDROP) {
        return DROPEFFECT_NONE;
    }
    let (ox, oy) = state().client_to_screen(top);
    let lp = (((y - oy) as u16 as u64) << 16) | (x - ox) as u16 as u64;
    let Some((win, cx, cy)) = crate::message::accepts_files(top, lp) else { return DROPEFFECT_NONE };
    if drop {
        let Some(mut b) = cb::kernel_read(token, CF_HDROP) else { return DROPEFFECT_NONE };
        if b.len() >= 20 {
            // The point, in the window's client area.
            b[4..8].copy_from_slice(&(cx as u32).to_le_bytes());
            b[8..12].copy_from_slice(&(cy as u32).to_le_bytes());
            b[12..16].copy_from_slice(&0u32.to_le_bytes());
        }
        crate::message::PostMessageW(win, 0x0233, cb::block_of(&b), 0); // WM_DROPFILES
    }
    DROPEFFECT_COPY
}

// -----| DoDragDrop |-----

fn key_down(vk: u32) -> bool {
    let mut v = [0i32; 2];
    unsafe { crate::VeilUserQuery(2 | vk << 8, &mut v) };
    v[0] != 0
}

fn keys_now() -> u32 {
    let mut k = 0;
    for (vk, mk) in [(0x01, MK_LBUTTON), (0x02, MK_RBUTTON), (0x04, MK_MBUTTON), (0x10, MK_SHIFT), (0x11, MK_CONTROL), (0x12, MK_ALT)] {
        if key_down(vk) {
            k |= mk;
        }
    }
    k
}

fn cursor() -> (i32, i32) {
    let mut v = [0i32; 2];
    unsafe { crate::VeilUserQuery(1, &mut v) };
    (v[0], v[1])
}

fn kernel_drag(r: &mut clip::Drag) -> i32 {
    unsafe { crate::clipboard::VeilDrag(r) }
}

/// The answer to question `q`, waiting up to `ms` for it; None if it hasn't
/// come.
fn wait_answer(token: u64, q: u32, ms: u32) -> Option<u32> {
    if q == 0 {
        return Some(DROPEFFECT_NONE);
    }
    let start = unsafe { GetTickCount() };
    loop {
        let mut r = clip::Drag { op: clip::drag::ANSWER, token, question: q, ..Default::default() };
        if kernel_drag(&mut r) == 0 {
            return Some(r.effect);
        }
        if unsafe { GetTickCount() }.wrapping_sub(start) >= ms {
            return None;
        }
        unsafe { Sleep(5) };
    }
}

/// DoDragDrop(data, source, effects allowed, effect out): until the mouse
/// button is let go (the source's QueryContinueDrag says), the data goes
/// where the pointer is; this program's messages are seen to meanwhile.
#[no_mangle]
pub unsafe extern "system" fn DoDragDrop(obj: u64, source: u64, ok: u32, out: *mut u32) -> HResult {
    use clip::drag;
    if obj == 0 || source == 0 || out.is_null() {
        return E_INVALIDARG;
    }
    let query: unsafe extern "system" fn(u64, Bool, u32) -> HResult = unsafe { core::mem::transmute(slot(source, 3)) };
    let feedback: unsafe extern "system" fn(u64, u32) -> HResult = unsafe { core::mem::transmute(slot(source, 4)) };
    // For other programs and the desktop: the data, published.
    let items = unsafe { read_object(obj) };
    let token = cb::publish(&items, 1);
    let mut local = Over { target: 0, obj, effect: 0 };
    let mut effect = DROPEFFECT_NONE;
    let mut last = (i32::MIN, i32::MIN, u32::MAX);
    let mut remote_q: u32 = 0;
    let result;
    loop {
        // Keep the program alive: its paint and timers (not its mouse,
        // which the drag has).
        if let Some(code) = crate::message::pump_while_dragging() {
            // The program is quitting: the drag is called off, and the
            // quit goes on to its loop.
            unsafe { local.leave() };
            if token != 0 {
                let mut r = clip::Drag { op: drag::LEAVE, token, ..Default::default() };
                kernel_drag(&mut r);
            }
            crate::message::PostQuitMessage(code);
            effect = DROPEFFECT_NONE;
            result = DRAGDROP_S_CANCEL;
            break;
        }
        let keys = keys_now();
        let escape = key_down(0x1B) as Bool;
        let hr = unsafe { query(source, escape, keys) };
        let (x, y) = cursor();
        if hr == DRAGDROP_S_CANCEL || hr < 0 {
            unsafe { local.leave() };
            if token != 0 {
                let mut r = clip::Drag { op: drag::LEAVE, token, ..Default::default() };
                kernel_drag(&mut r);
            }
            effect = DROPEFFECT_NONE;
            result = DRAGDROP_S_CANCEL;
            break;
        }
        let dropping = hr == DRAGDROP_S_DROP;
        if dropping || (x, y, keys) != last {
            last = (x, y, keys);
            let mut r = clip::Drag { op: if dropping { drag::DROP } else { drag::OVER }, token, x, y, keys, effects: ok, ..Default::default() };
            if token == 0 || kernel_drag(&mut r) != 0 {
                // Nothing published (no data that can leave): this
                // program's own windows only.
                let under = crate::window::WindowFromPoint(crate::Point { x, y });
                r.hwnd = if under != 0 { state().root(under) } else { 0 };
                r.at = if r.hwnd != 0 { drag::AT_OWN } else { drag::AT_NOTHING };
            }
            match r.at {
                drag::AT_OWN => {
                    let t = target_at(r.hwnd, x, y).map(|t| t.1);
                    effect = if dropping {
                        unsafe { local.step(t, keys, x, y, ok) };
                        unsafe { local.drop_here(keys, x, y, ok) }
                    } else {
                        unsafe { local.step(t, keys, x, y, ok) }
                    };
                }
                drag::AT_PROGRAM => {
                    unsafe { local.leave() };
                    remote_q = r.question;
                    // A drop waits for its answer; a move takes what has
                    // come (the answer to an earlier move, else the last).
                    let wait = if dropping { 5000 } else { 30 };
                    if let Some(e) = wait_answer(token, remote_q, wait) {
                        effect = e & ok;
                        remote_q = 0;
                    } else if dropping {
                        effect = DROPEFFECT_NONE;
                    }
                }
                _ => {
                    unsafe { local.leave() };
                    effect = r.effect & ok;
                }
            }
            if dropping {
                result = DRAGDROP_S_DROP;
                break;
            }
        } else if remote_q != 0 {
            if let Some(e) = wait_answer(token, remote_q, 0) {
                effect = e & ok;
                remote_q = 0;
            }
        }
        unsafe { feedback(source, effect) };
        unsafe { Sleep(10) };
    }
    if token != 0 {
        let mut r = clip::Drag { op: drag::END, token, ..Default::default() };
        kernel_drag(&mut r);
    }
    unsafe { *out = effect };
    result
}
