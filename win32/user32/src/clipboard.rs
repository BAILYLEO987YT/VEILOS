//! Names made numbers (registered window messages and clipboard formats,
//! one table from 0xC000 as on Windows), window properties, and the
//! clipboard.
//!
//! The clipboard is the kernel's (VEIL_CLIP_*, nt_abi::clip), shared with
//! every program and the desktop: at CloseClipboard a program's formats
//! that are memory (HGLOBAL; a bitmap made into CF_DIB) go to the kernel,
//! and another program reads them from there, as on Windows. The desktop's
//! text and files come as CF_UNICODETEXT and CF_HDROP. Formats Windows
//! makes from others are made here too (text in its three forms, a bitmap
//! and its DIBs). Data is a GlobalAlloc'd block, as on Windows:
//! SetClipboardData takes it over, GetClipboardData's stays the
//! clipboard's.

use alloc::vec::Vec;

use crate::dllrt::Lock;
use crate::{state, Bool, Hwnd};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilClipGet(buf: *mut u16, cap: usize, chars: *mut u32, seq: *mut u32) -> i32;
    pub(crate) fn VeilClipPublish(items: *const nt_abi::clip::Item, count: u64, to: u64, token: *mut u64) -> i32;
    pub(crate) fn VeilClipFormats(source: u64, out: *mut nt_abi::clip::Format, cap: u64, n: *mut u32) -> i32;
    pub(crate) fn VeilClipRead(req: *mut nt_abi::clip::Read) -> i32;
    pub(crate) fn VeilDrag(req: *mut nt_abi::clip::Drag) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, size: usize) -> *mut u8;
    fn GlobalFree(p: *mut u8) -> *mut u8;
    fn GlobalSize(p: *mut u8) -> usize;
    fn GlobalLock(h: *mut u8) -> *mut u8;
    fn GlobalGetAtomNameW(atom: u16, buf: *mut u16, cap: i32) -> u32;
    fn GlobalUnlock(h: *mut u8) -> Bool;
}

const GMEM_MOVEABLE: u32 = 0x2;
const GMEM_ZEROINIT: u32 = 0x40;

// -----| registered names |-----

static NAMES: Lock<Vec<Vec<u16>>> = Lock::new(Vec::new());

fn lower(s: &[u16]) -> Vec<u16> {
    s.iter().map(|&c| if (0x41..=0x5A).contains(&c) { c + 32 } else { c }).collect()
}

/// The number for `name` (0xC000 up), the same for the same name in any case.
pub fn register(name: &[u16]) -> u32 {
    if name.is_empty() {
        return 0;
    }
    let key = lower(name);
    let mut n = NAMES.lock();
    let i = match n.iter().position(|e| lower(e) == key) {
        Some(i) => i,
        None => {
            n.push(name.to_vec());
            n.len() - 1
        }
    };
    0xC000 + i as u32
}

pub(crate) fn name_of(id: u32) -> Option<Vec<u16>> {
    NAMES.lock().get(id.checked_sub(0xC000)? as usize).cloned()
}

#[no_mangle]
pub unsafe extern "system" fn RegisterWindowMessageW(name: *const u16) -> u32 {
    register(&unsafe { crate::wstr(name) })
}

#[no_mangle]
pub unsafe extern "system" fn RegisterWindowMessageA(name: *const u8) -> u32 {
    register(&unsafe { crate::from_ansi(name, -1) })
}

#[no_mangle]
pub unsafe extern "system" fn RegisterClipboardFormatW(name: *const u16) -> u32 {
    register(&unsafe { crate::wstr(name) })
}

#[no_mangle]
pub unsafe extern "system" fn RegisterClipboardFormatA(name: *const u8) -> u32 {
    register(&unsafe { crate::from_ansi(name, -1) })
}

#[no_mangle]
pub unsafe extern "system" fn GetClipboardFormatNameW(id: u32, out: *mut u16, cap: i32) -> i32 {
    match name_of(id) {
        Some(n) => unsafe { crate::copy_out(&n, out, cap.max(0) as usize) as i32 },
        None => 0,
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetClipboardFormatNameA(id: u32, out: *mut u8, cap: i32) -> i32 {
    match name_of(id) {
        Some(n) => unsafe { crate::copy_out(&crate::to_ansi(&n), out, cap.max(0) as usize) as i32 },
        None => 0,
    }
}

// -----| window properties |-----

/// (window, name, value); an atom name is "#atom".
static PROPS: Lock<Vec<(Hwnd, Vec<u16>, u64)>> = Lock::new(Vec::new());

fn prop_key(p: u64, wide: bool) -> Vec<u16> {
    if p >> 16 == 0 {
        // An atom (a global one, as SetProp's are): its name, so the name
        // finds it too.
        let mut buf = [0u16; 256];
        let n = unsafe { GlobalGetAtomNameW(p as u16, buf.as_mut_ptr(), 256) } as usize;
        if n > 0 {
            return lower(&buf[..n]);
        }
        return alloc::format!("#{}", p).encode_utf16().collect();
    }
    let s = if wide { unsafe { crate::wstr(p as *const u16) } } else { unsafe { crate::from_ansi(p as *const u8, -1) } };
    lower(&s)
}

fn set_prop(hwnd: Hwnd, key: Vec<u16>, v: u64) -> Bool {
    if state().get(hwnd).is_none() {
        return 0;
    }
    let mut p = PROPS.lock();
    match p.iter_mut().find(|e| e.0 == hwnd && e.1 == key) {
        Some(e) => e.2 = v,
        None => p.push((hwnd, key, v)),
    }
    1
}

fn get_prop(hwnd: Hwnd, key: &[u16]) -> u64 {
    PROPS.lock().iter().find(|e| e.0 == hwnd && e.1 == key).map_or(0, |e| e.2)
}

fn remove_prop(hwnd: Hwnd, key: &[u16]) -> u64 {
    let mut p = PROPS.lock();
    match p.iter().position(|e| e.0 == hwnd && e.1 == key) {
        Some(i) => p.remove(i).2,
        None => 0,
    }
}

#[no_mangle]
pub extern "system" fn SetPropW(hwnd: Hwnd, name: u64, v: u64) -> Bool {
    set_prop(hwnd, prop_key(name, true), v)
}

#[no_mangle]
pub extern "system" fn SetPropA(hwnd: Hwnd, name: u64, v: u64) -> Bool {
    set_prop(hwnd, prop_key(name, false), v)
}

#[no_mangle]
pub extern "system" fn GetPropW(hwnd: Hwnd, name: u64) -> u64 {
    get_prop(hwnd, &prop_key(name, true))
}

#[no_mangle]
pub extern "system" fn GetPropA(hwnd: Hwnd, name: u64) -> u64 {
    get_prop(hwnd, &prop_key(name, false))
}

#[no_mangle]
pub extern "system" fn RemovePropW(hwnd: Hwnd, name: u64) -> u64 {
    remove_prop(hwnd, &prop_key(name, true))
}

#[no_mangle]
pub extern "system" fn RemovePropA(hwnd: Hwnd, name: u64) -> u64 {
    remove_prop(hwnd, &prop_key(name, false))
}

/// A window is gone: its properties too.
pub fn window_destroyed(hwnd: Hwnd) {
    PROPS.lock().retain(|e| e.0 != hwnd);
}

// -----| the clipboard |-----

pub(crate) const CF_TEXT: u32 = 1;
pub(crate) const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_OEMTEXT: u32 = 7;
pub(crate) const CF_DIB: u32 = 8;
const CF_PALETTE: u32 = 9;
pub(crate) const CF_UNICODETEXT: u32 = 13;
const CF_ENHMETAFILE: u32 = 14;
pub(crate) const CF_HDROP: u32 = 15;
const CF_LOCALE: u32 = 16;
const CF_DIBV5: u32 = 17;
const WM_RENDERFORMAT: u32 = 0x0305;

/// Formats that aren't memory: GDI objects (shared as a DIB, the bitmap;
/// not at all, the others), and the private ones, which on Windows too
/// stay in the program.
fn is_handle(f: u32) -> bool {
    matches!(f, CF_BITMAP | CF_METAFILEPICT | CF_PALETTE | CF_ENHMETAFILE | 0x80 | 0x82 | 0x83 | 0x8E) || (0x200..=0x3FF).contains(&f)
}

fn free_block(f: u32, h: u64) {
    if h == 0 {
        return;
    }
    if matches!(f, CF_BITMAP | CF_PALETTE | 0x82) {
        unsafe { crate::DeleteObject(h) };
    } else if !is_handle(f) {
        unsafe { GlobalFree(h as *mut u8) };
    }
}

struct Clip {
    /// The window that has it open (0: open without one), and whether it
    /// is open at all.
    open: Option<Hwnd>,
    owner: Hwnd,
    /// This program's data: (format, block; 0 to be rendered on request).
    data: Vec<(u32, u64)>,
    /// Set since it was opened: for the kernel at CloseClipboard.
    dirty: bool,
    /// The kernel's sequence number this program last published at: the
    /// clipboard is this program's while it's the same.
    seq: u32,
    /// Another's data, made into blocks as asked for: (format, block), for
    /// the kernel's sequence `foreign_seq`.
    foreign: Vec<(u32, u64)>,
    foreign_seq: u32,
}

static CLIP: Lock<Clip> = Lock::new(Clip { open: None, owner: 0, data: Vec::new(), dirty: false, seq: 0, foreign: Vec::new(), foreign_seq: 0 });

fn kernel_seq() -> u32 {
    let (mut n, mut seq) = (0u32, 0u32);
    unsafe { VeilClipGet(core::ptr::null_mut(), 0, &mut n, &mut seq) };
    seq
}

/// Is the clipboard this program's (nobody copied since it did)?
fn ours(c: &Clip) -> bool {
    c.seq != 0 && c.seq == kernel_seq()
}

fn key(f: u32) -> (u32, Vec<u16>) {
    if f >= 0xC000 {
        (0, name_of(f).unwrap_or_default())
    } else {
        (f, Vec::new())
    }
}

// -----| the kernel's side |-----

/// The formats of `source` (the clipboard or a drag) as this process numbers
/// them, with their sizes.
pub(crate) fn kernel_formats(source: u64) -> Vec<(u32, u64)> {
    let mut n = 0u32;
    unsafe { VeilClipFormats(source, core::ptr::null_mut(), 0, &mut n) };
    if n == 0 {
        return Vec::new();
    }
    let mut list = alloc::vec![nt_abi::clip::Format::default(); n as usize];
    unsafe { VeilClipFormats(source, list.as_mut_ptr(), n as u64, &mut n) };
    list.truncate(n as usize);
    list.iter().map(|f| {
        let id = if f.name_len == 0 { f.format } else { register(&f.name[..f.name_len as usize]) };
        (id, f.size)
    }).filter(|f| f.0 != 0).collect()
}

/// Format `f`'s bytes from `source`.
pub(crate) fn kernel_read(source: u64, f: u32) -> Option<Vec<u8>> {
    let (format, name) = key(f);
    let mut r = nt_abi::clip::Read { source, format, name_len: name.len() as u32, name: name.as_ptr() as u64, ..Default::default() };
    if unsafe { VeilClipRead(&mut r) } != 0 {
        return None;
    }
    let mut buf = alloc::vec![0u8; r.len as usize];
    r.buf = buf.as_mut_ptr() as u64;
    r.cap = buf.len() as u64;
    if unsafe { VeilClipRead(&mut r) } != 0 {
        return None;
    }
    buf.truncate(r.len as usize);
    Some(buf)
}

/// Bytes as a moveable block (as programs GlobalLock what they get).
pub(crate) fn block_of(bytes: &[u8]) -> u64 {
    let h = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len().max(1)) };
    let p = if h.is_null() { h } else { unsafe { GlobalLock(h) } };
    if !p.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            GlobalUnlock(h);
        }
    }
    h as u64
}

/// A block's bytes.
pub(crate) fn bytes_of(h: u64) -> Option<Vec<u8>> {
    if h == 0 {
        return None;
    }
    let n = unsafe { GlobalSize(h as *mut u8) };
    let p = unsafe { GlobalLock(h as *mut u8) };
    if p.is_null() {
        return None;
    }
    let v = unsafe { core::slice::from_raw_parts(p, n) }.to_vec();
    unsafe { GlobalUnlock(h as *mut u8) };
    Some(v)
}

/// What a format's data is to share: memory as its bytes, a bitmap as
/// CF_DIB's. None: not shared.
fn shared(f: u32, h: u64) -> Option<(u32, Vec<u8>)> {
    if f == CF_BITMAP {
        return dib_of_bitmap(h).map(|d| (CF_DIB, d));
    }
    if is_handle(f) || f == CF_LOCALE {
        return None;
    }
    bytes_of(h).map(|b| (f, b))
}

/// Give the kernel this program's formats (asking the owner to render
/// those it put off), as a copy for everyone (`to` 0) or a drag (1).
/// The drag's token, or 0.
pub(crate) fn publish(items: &[(u32, Vec<u8>)], to: u64) -> u64 {
    let names: Vec<Vec<u16>> = items.iter().map(|(f, _)| key(*f).1).collect();
    let list: Vec<nt_abi::clip::Item> = items.iter().zip(names.iter()).map(|((f, d), n)| nt_abi::clip::Item {
        format: key(*f).0,
        name_len: n.len() as u32,
        name: n.as_ptr() as u64,
        data: d.as_ptr() as u64,
        len: d.len() as u64,
    }).collect();
    // None: for the clipboard, that's it emptied (only private formats, or
    // nothing), as others then see it on Windows.
    let mut token = 0u64;
    unsafe { VeilClipPublish(list.as_ptr(), list.len() as u64, to, &mut token) };
    token
}

// -----| formats made from others |-----

fn rd32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

/// Where a packed DIB's pixels start: after its header, masks (BI_BITFIELDS
/// with a BITMAPINFOHEADER) and colour table.
fn dib_bits_at(d: &[u8]) -> usize {
    let size = rd32(d, 0) as usize;
    let bpp = d.get(14..16).map_or(0, |x| u16::from_le_bytes([x[0], x[1]])) as u32;
    let compression = rd32(d, 16);
    let used = rd32(d, 32);
    let colours = if used != 0 { used } else if bpp <= 8 { 1 << bpp } else { 0 } as u32;
    let masks = if compression == 3 && size == 40 { 12 } else { 0 };
    size + masks + colours as usize * 4
}

/// A bitmap as a packed DIB, 32 bits a pixel, bottom-up.
pub(crate) fn dib_of_bitmap(hbm: u64) -> Option<Vec<u8>> {
    let mut bm = [0u8; 32];
    if unsafe { crate::GetObjectW(hbm, 32, bm.as_mut_ptr()) } == 0 {
        return None;
    }
    let (w, h) = (rd32(&bm, 4) as i32, rd32(&bm, 8) as i32);
    if w <= 0 || h <= 0 {
        return None;
    }
    let size = (w * h * 4) as usize;
    let mut out = alloc::vec![0u8; 40 + size];
    for (o, v) in [(0usize, 40u32), (4, w as u32), (8, h as u32), (16, 0), (20, size as u32)] {
        out[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    out[12..14].copy_from_slice(&1u16.to_le_bytes());
    out[14..16].copy_from_slice(&32u16.to_le_bytes());
    let (head, bits) = out.split_at_mut(40);
    let mut bmi = [0u8; 52];
    bmi[..40].copy_from_slice(head);
    let n = unsafe { crate::GetDIBits(0, hbm, 0, h as u32, bits.as_mut_ptr(), bmi.as_mut_ptr(), 0) };
    (n > 0).then_some(out)
}

/// A packed DIB as a bitmap.
pub(crate) fn bitmap_of_dib(d: &[u8]) -> u64 {
    let at = dib_bits_at(d);
    if d.len() < 40 || at > d.len() {
        return 0;
    }
    // CBM_INIT, DIB_RGB_COLORS.
    unsafe { crate::CreateDIBitmap(0, d.as_ptr(), 4, d.as_ptr().add(at), d.as_ptr(), 0) }
}

/// CF_DIB as CF_DIBV5 (a BITMAPV5HEADER, sRGB), or back.
fn dib_v5(d: &[u8], to_v5: bool) -> Option<Vec<u8>> {
    let size = rd32(d, 0) as usize;
    if d.len() < size || size < 40 {
        return None;
    }
    let compression = rd32(d, 16);
    let mut out: Vec<u8> = Vec::new();
    if to_v5 {
        let mut h = alloc::vec![0u8; 124];
        h[..40].copy_from_slice(&d[..40]);
        h[0..4].copy_from_slice(&124u32.to_le_bytes());
        let mut rest = &d[size..];
        if compression == 3 && size == 40 && rest.len() >= 12 {
            // The masks move into the header.
            h[40..52].copy_from_slice(&rest[..12]);
            rest = &rest[12..];
        }
        h[56..60].copy_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB
        h[108..112].copy_from_slice(&4u32.to_le_bytes()); // LCS_GM_IMAGES
        out.extend_from_slice(&h);
        out.extend_from_slice(rest);
    } else {
        let mut h = d[..40].to_vec();
        h[0..4].copy_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&h);
        if compression == 3 && size >= 52 {
            out.extend_from_slice(&d[40..52]);
        }
        out.extend_from_slice(&d[size..]);
    }
    Some(out)
}

fn text_units(f: u32, b: &[u8]) -> Vec<u16> {
    if f == CF_UNICODETEXT {
        b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect()
    } else {
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        let mut v = b[..n].to_vec();
        v.push(0);
        unsafe { crate::from_ansi(v.as_ptr(), -1) }
    }
}

fn text_bytes(f: u32, text: &[u16]) -> Vec<u8> {
    let mut b: Vec<u8> = if f == CF_UNICODETEXT { text.iter().flat_map(|c| c.to_le_bytes()).collect() } else { crate::to_ansi(text) };
    b.extend_from_slice(if f == CF_UNICODETEXT { &[0, 0] } else { &[0] });
    b
}

/// What Windows makes `want` from, among `have`.
pub(crate) fn made_from(want: u32, have: &[u32]) -> Option<u32> {
    let from: &[u32] = match want {
        CF_UNICODETEXT => &[CF_TEXT, CF_OEMTEXT],
        CF_TEXT | CF_OEMTEXT => &[CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT],
        CF_DIB => &[CF_BITMAP, CF_DIBV5],
        CF_DIBV5 => &[CF_DIB, CF_BITMAP],
        CF_BITMAP => &[CF_DIB, CF_DIBV5],
        _ => &[],
    };
    from.iter().copied().find(|f| *f != want && have.contains(f))
}

/// `want`'s bytes made from `src`'s (`b`): text in another form, a DIB
/// as the other kind. Not a bitmap (a handle: `bitmap_of_dib`).
pub(crate) fn convert(want: u32, src: u32, b: &[u8]) -> Option<Vec<u8>> {
    match (want, src) {
        (CF_DIB, CF_DIBV5) => dib_v5(b, false),
        (CF_DIBV5, CF_DIB) => dib_v5(b, true),
        (CF_UNICODETEXT | CF_TEXT | CF_OEMTEXT, CF_UNICODETEXT | CF_TEXT | CF_OEMTEXT) => Some(text_bytes(want, &text_units(src, b))),
        _ => None,
    }
}

/// `want`'s block made from `src`'s (as `get` gives it).
fn make(want: u32, src: u32, get: &dyn Fn(u32) -> u64) -> u64 {
    let h = get(src);
    if h == 0 {
        return 0;
    }
    match (want, src) {
        (CF_BITMAP, _) => {
            let Some(mut d) = bytes_of(h) else { return 0 };
            if src == CF_DIBV5 {
                match dib_v5(&d, false) { Some(x) => d = x, None => return 0 }
            }
            bitmap_of_dib(&d)
        }
        (CF_DIB, CF_BITMAP) => dib_of_bitmap(h).map_or(0, |d| block_of(&d)),
        (CF_DIB, CF_DIBV5) => bytes_of(h).and_then(|d| dib_v5(&d, false)).map_or(0, |d| block_of(&d)),
        (CF_DIBV5, CF_DIB) => bytes_of(h).and_then(|d| dib_v5(&d, true)).map_or(0, |d| block_of(&d)),
        (CF_DIBV5, CF_BITMAP) => dib_of_bitmap(h).and_then(|d| dib_v5(&d, true)).map_or(0, |d| block_of(&d)),
        _ => bytes_of(h).map_or(0, |b| block_of(&text_bytes(want, &text_units(src, &b)))),
    }
}

/// The formats there are: this program's while the clipboard is its own,
/// else the kernel's; then those Windows makes from them.
fn formats() -> Vec<u32> {
    let mut f: Vec<u32> = {
        let c = CLIP.lock();
        if ours(&c) { c.data.iter().map(|e| e.0).collect() } else { Vec::new() }
    };
    if f.is_empty() && !ours(&CLIP.lock()) {
        f = kernel_formats(nt_abi::clip::CLIPBOARD).into_iter().map(|e| e.0).collect();
    }
    for extra in [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT, CF_DIB, CF_BITMAP, CF_DIBV5] {
        if !f.contains(&extra) && made_from(extra, &f).is_some() {
            f.push(extra);
        }
    }
    if [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT].iter().any(|t| f.contains(t)) && !f.contains(&CF_LOCALE) {
        f.push(CF_LOCALE);
    }
    f
}

// -----| the API |-----

#[no_mangle]
pub extern "system" fn OpenClipboard(hwnd: Hwnd) -> Bool {
    // A sandbox that may not look at it would find it empty and fill a copy
    // nobody else sees. (So for a job that keeps only reading from it, too.)
    let mut n = 0u32;
    if unsafe { VeilClipFormats(nt_abi::clip::CLIPBOARD, core::ptr::null_mut(), 0, &mut n) } == nt_abi::status::ACCESS_DENIED {
        crate::set_error(5);
        return 0;
    }
    let mut c = CLIP.lock();
    if c.open.is_some() {
        crate::set_error(5);
        return 0;
    }
    c.open = Some(hwnd);
    1
}

#[no_mangle]
pub extern "system" fn CloseClipboard() -> Bool {
    let (dirty, owner, pending) = {
        let c = CLIP.lock();
        if c.open.is_none() {
            return 0;
        }
        (c.dirty, c.owner, c.data.iter().filter(|e| e.1 == 0).map(|e| e.0).collect::<Vec<u32>>())
    };
    if dirty {
        // Formats put off (SetClipboardData with no data): the owner makes
        // them now, while the clipboard is still open, as Windows asks with
        // WM_RENDERFORMAT when one is wanted.
        for f in pending {
            if owner != 0 {
                crate::message::send(owner, WM_RENDERFORMAT, f as u64, 0);
            }
        }
        let items: Vec<(u32, Vec<u8>)> = {
            let c = CLIP.lock();
            c.data.clone()
        }.into_iter().filter_map(|(f, h)| shared(f, h)).collect();
        // A bitmap became CF_DIB: one DIB.
        let mut uniq: Vec<(u32, Vec<u8>)> = Vec::new();
        for it in items {
            if !uniq.iter().any(|u| u.0 == it.0) {
                uniq.push(it);
            }
        }
        publish(&uniq, 0);
        let seq = kernel_seq();
        let mut c = CLIP.lock();
        c.seq = seq;
        c.dirty = false;
    }
    CLIP.lock().open = None;
    1
}

#[no_mangle]
pub extern "system" fn EmptyClipboard() -> Bool {
    let (old, foreign) = {
        let mut c = CLIP.lock();
        let Some(w) = c.open else {
            crate::set_error(1418); // ERROR_CLIPBOARD_NOT_OPEN
            return 0;
        };
        c.owner = w;
        c.dirty = true;
        (core::mem::take(&mut c.data), core::mem::take(&mut c.foreign))
    };
    for (f, h) in old.into_iter().chain(foreign) {
        free_block(f, h);
    }
    1
}

#[no_mangle]
pub extern "system" fn SetClipboardData(format: u32, data: u64) -> u64 {
    let mut c = CLIP.lock();
    if c.open.is_none() {
        crate::set_error(1418);
        return 0;
    }
    let old = match c.data.iter_mut().find(|e| e.0 == format) {
        Some(e) => core::mem::replace(&mut e.1, data),
        None => {
            c.data.push((format, data));
            0
        }
    };
    c.dirty = true;
    drop(c);
    if old != data {
        free_block(format, old);
    }
    // NULL: put off until asked for (its handle is NULL too, as on Windows).
    data
}

/// Another's format `f` as a block of this program's (made once for each
/// copy, and kept with it).
fn foreign_block(f: u32) -> u64 {
    let seq = kernel_seq();
    let stale = {
        let mut c = CLIP.lock();
        if c.foreign_seq != seq {
            c.foreign_seq = seq;
            core::mem::take(&mut c.foreign)
        } else {
            if let Some(e) = c.foreign.iter().find(|e| e.0 == f) {
                return e.1;
            }
            Vec::new()
        }
    };
    for (sf, h) in stale {
        free_block(sf, h);
    }
    let h = match kernel_read(nt_abi::clip::CLIPBOARD, f) {
        Some(b) => block_of(&b),
        None => {
            let have: Vec<u32> = kernel_formats(nt_abi::clip::CLIPBOARD).into_iter().map(|e| e.0).collect();
            match made_from(f, &have) {
                Some(src) => make(f, src, &foreign_block),
                None => 0,
            }
        }
    };
    if h != 0 {
        CLIP.lock().foreign.push((f, h));
    }
    h
}

/// This program's format `f` (made from another of its own if it hasn't
/// it, and kept with them).
fn own_block(f: u32) -> u64 {
    let have: Vec<u32> = {
        let c = CLIP.lock();
        if let Some(e) = c.data.iter().find(|e| e.0 == f) {
            return e.1;
        }
        c.data.iter().map(|e| e.0).collect()
    };
    let Some(src) = made_from(f, &have) else { return 0 };
    let h = make(f, src, &|x| CLIP.lock().data.iter().find(|e| e.0 == x).map_or(0, |e| e.1));
    if h != 0 {
        CLIP.lock().data.push((f, h));
    }
    h
}

#[no_mangle]
pub extern "system" fn GetClipboardData(format: u32) -> u64 {
    if CLIP.lock().open.is_none() {
        crate::set_error(1418);
        return 0;
    }
    let mine = ours(&CLIP.lock());
    if format == CF_LOCALE {
        // English (United States): the keyboard's language says nothing
        // else here. Kept with the rest, as a format made from the text.
        if !formats().contains(&CF_LOCALE) {
            return 0;
        }
        let mut c = CLIP.lock();
        let list = if mine { &mut c.data } else { &mut c.foreign };
        if let Some(e) = list.iter().find(|e| e.0 == CF_LOCALE) {
            return e.1;
        }
        let h = block_of(&0x0409u32.to_le_bytes());
        list.push((CF_LOCALE, h));
        return h;
    }
    if mine { own_block(format) } else { foreign_block(format) }
}

#[no_mangle]
pub extern "system" fn IsClipboardFormatAvailable(format: u32) -> Bool {
    formats().contains(&format) as Bool
}

#[no_mangle]
pub extern "system" fn EnumClipboardFormats(after: u32) -> u32 {
    let f = formats();
    if after == 0 {
        return f.first().copied().unwrap_or(0);
    }
    f.iter().position(|&x| x == after).and_then(|i| f.get(i + 1)).copied().unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn CountClipboardFormats() -> i32 {
    formats().len() as i32
}

#[no_mangle]
pub unsafe extern "system" fn GetPriorityClipboardFormat(list: *const u32, n: i32) -> i32 {
    let f = formats();
    if f.is_empty() {
        return 0;
    }
    for i in 0..n.max(0) as usize {
        let x = unsafe { *list.add(i) };
        if f.contains(&x) {
            return x as i32;
        }
    }
    -1
}

#[no_mangle]
pub unsafe extern "system" fn GetUpdatedClipboardFormats(out: *mut u32, cap: u32, n: *mut u32) -> Bool {
    let f = formats();
    if !n.is_null() {
        unsafe { *n = f.len() as u32 };
    }
    if (cap as usize) < f.len() {
        crate::set_error(122); // ERROR_INSUFFICIENT_BUFFER
        return 0;
    }
    for (i, x) in f.iter().enumerate() {
        unsafe { *out.add(i) = *x };
    }
    1
}

#[no_mangle]
pub extern "system" fn GetClipboardOwner() -> Hwnd {
    let c = CLIP.lock();
    if ours(&c) { c.owner } else { 0 }
}

#[no_mangle]
pub extern "system" fn GetOpenClipboardWindow() -> Hwnd {
    CLIP.lock().open.unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn GetClipboardSequenceNumber() -> u32 {
    kernel_seq()
}

/// Clipboard change notifications don't come yet.
#[no_mangle]
pub extern "system" fn AddClipboardFormatListener(_hwnd: Hwnd) -> Bool {
    1
}

#[no_mangle]
pub extern "system" fn RemoveClipboardFormatListener(_hwnd: Hwnd) -> Bool {
    1
}

#[no_mangle]
pub extern "system" fn SetClipboardViewer(_hwnd: Hwnd) -> Hwnd {
    0
}

#[no_mangle]
pub extern "system" fn ChangeClipboardChain(_remove: Hwnd, _next: Hwnd) -> Bool {
    1
}

/// The clipboard's text, for the edit control's paste.
pub fn paste_text() -> Vec<u16> {
    if OpenClipboard(0) == 0 {
        return Vec::new();
    }
    let h = GetClipboardData(CF_UNICODETEXT);
    let t = bytes_of(h).map(|b| text_units(CF_UNICODETEXT, &b)).unwrap_or_default();
    CloseClipboard();
    t
}

/// Put text on the clipboard, for the edit control's copy.
pub fn copy_text(owner: Hwnd, text: &[u16]) {
    if OpenClipboard(owner) == 0 {
        return;
    }
    EmptyClipboard();
    SetClipboardData(CF_UNICODETEXT, block_of(&text_bytes(CF_UNICODETEXT, text)));
    CloseClipboard();
}
