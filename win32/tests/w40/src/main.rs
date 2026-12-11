//! W40: the clipboard between programs and the desktop, and OLE's clipboard
//! and drag-and-drop. One program, by its first argument (run from cmd):
//!
//!   copy      text, a registered format and a 2x2 picture on the clipboard,
//!             then exit (the data stays, as on Windows)
//!   paste     every format there, then the text, the registered format, the
//!             picture as CF_DIB and as a bitmap, files (CF_HDROP) and
//!             "Preferred DropEffect"
//!   olepaste  the same through OleGetClipboard's IDataObject
//!   target    a window that takes OLE drops (RegisterDragDrop) and says
//!             what came
//!   source    a window that drags text and C:\README.md when clicked
//!             (DoDragDrop), and says how it ended
//!
//! Runs on Windows too, where it says the same.

#![no_std]
#![no_main]

extern crate alloc;

#[path = "../../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> u64;
    fn WriteFile(h: u64, buf: *const u8, len: u32, written: *mut u32, ov: usize) -> i32;
    fn GetModuleHandleW(name: *const u16) -> u64;
    fn ExitProcess(code: u32) -> !;
    fn GetCommandLineW() -> *const u16;
    fn GlobalAlloc(flags: u32, size: usize) -> u64;
    fn GlobalLock(h: u64) -> *mut u8;
    fn GlobalUnlock(h: u64) -> i32;
    fn GlobalSize(h: u64) -> usize;
}

#[repr(C)]
struct WndClassW {
    style: u32,
    proc_: usize,
    cls_extra: i32,
    wnd_extra: i32,
    instance: u64,
    icon: u64,
    cursor: u64,
    background: u64,
    menu: *const u16,
    class: *const u16,
}

#[repr(C)]
struct Msg {
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: i64,
    time: u32,
    pt: [i32; 2],
    private: u32,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassW(c: *const WndClassW) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
        parent: u64, menu: u64, inst: u64, param: usize) -> u64;
    fn ShowWindow(h: u64, cmd: i32) -> i32;
    fn GetMessageW(m: *mut Msg, h: u64, min: u32, max: u32) -> i32;
    fn TranslateMessage(m: *const Msg) -> i32;
    fn DispatchMessageW(m: *const Msg) -> i64;
    fn DefWindowProcW(h: u64, m: u32, w: u64, l: i64) -> i64;
    fn PostQuitMessage(code: i32);
    fn OpenClipboard(h: u64) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(f: u32, h: u64) -> u64;
    fn GetClipboardData(f: u32) -> u64;
    fn EnumClipboardFormats(f: u32) -> u32;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
    fn GetClipboardFormatNameW(f: u32, out: *mut u16, cap: i32) -> i32;
    fn IsClipboardFormatAvailable(f: u32) -> i32;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetObjectW(h: u64, size: i32, out: *mut u8) -> i32;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn DragQueryFileW(h: u64, i: u32, out: *mut u16, cap: u32) -> u32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn OleInitialize(r: usize) -> i32;
    fn OleGetClipboard(out: *mut u64) -> i32;
    fn RegisterDragDrop(h: u64, t: u64) -> i32;
    fn DoDragDrop(obj: u64, src: u64, ok: u32, effect: *mut u32) -> i32;
    fn ReleaseStgMedium(m: *mut StgMedium);
}

const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const GMEM_MOVEABLE: u32 = 2;

fn say(s: &str) {
    let mut n = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), s.as_ptr(), s.len() as u32, &mut n, 0);
        WriteFile(GetStdHandle(-11i32 as u32), b"\r\n".as_ptr(), 2, &mut n, 0);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

fn block(b: &[u8]) -> u64 {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, b.len());
        let p = GlobalLock(h);
        core::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
        GlobalUnlock(h);
        h
    }
}

fn bytes(h: u64) -> Vec<u8> {
    if h == 0 {
        return Vec::new();
    }
    unsafe {
        let n = GlobalSize(h);
        let p = GlobalLock(h);
        let v = core::slice::from_raw_parts(p, n).to_vec();
        GlobalUnlock(h);
        v
    }
}

fn utf16_text(b: &[u8]) -> String {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&x| x != 0).collect();
    String::from_utf16_lossy(&u)
}

fn rd32(b: &[u8], o: usize) -> u32 {
    if b.len() < o + 4 { 0 } else { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }
}

fn format_name(f: u32) -> String {
    match f {
        1 => String::from("CF_TEXT"),
        2 => String::from("CF_BITMAP"),
        7 => String::from("CF_OEMTEXT"),
        8 => String::from("CF_DIB"),
        13 => String::from("CF_UNICODETEXT"),
        15 => String::from("CF_HDROP"),
        16 => String::from("CF_LOCALE"),
        17 => String::from("CF_DIBV5"),
        f if f >= 0xC000 => {
            let mut buf = [0u16; 128];
            let n = unsafe { GetClipboardFormatNameW(f, buf.as_mut_ptr(), 128) };
            format!("\"{}\"", String::from_utf16_lossy(&buf[..n.max(0) as usize]))
        }
        f => format!("#{}", f),
    }
}

/// A 2x2 picture: red, green / blue, white (top row first on the screen),
/// as a bottom-up 32-bit DIB.
fn picture() -> Vec<u8> {
    let mut d = Vec::new();
    for v in [40u32, 2, 2] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&32u16.to_le_bytes());
    for v in [0u32, 16, 0, 0, 0, 0] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    // Bottom row first: blue, white; then red, green.
    for px in [0x0000_00FFu32, 0x00FF_FFFF, 0x00FF_0000, 0x0000_FF00] {
        d.extend_from_slice(&px.to_le_bytes());
    }
    d
}

fn copy() {
    unsafe {
        if OpenClipboard(0) == 0 {
            say("copy: OpenClipboard failed");
            return;
        }
        EmptyClipboard();
        let text: Vec<u8> = "VEILOS clipboard test \u{2713}".encode_utf16().chain(core::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect();
        SetClipboardData(CF_UNICODETEXT, block(&text));
        let mine = RegisterClipboardFormatW(wide("VeilTestFormat").as_ptr());
        SetClipboardData(mine, block(&[1, 2, 3, 4, 5]));
        SetClipboardData(CF_DIB, block(&picture()));
        CloseClipboard();
    }
    say("copy: text, \"VeilTestFormat\" and a 2x2 picture copied");
}

fn paste() {
    unsafe {
        if OpenClipboard(0) == 0 {
            say("paste: OpenClipboard failed");
            return;
        }
        let mut list = Vec::new();
        let mut f = 0;
        loop {
            f = EnumClipboardFormats(f);
            if f == 0 {
                break;
            }
            list.push(format_name(f));
        }
        say(&format!("paste: formats: {}", list.join(", ")));
        if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
            say(&format!("paste: text: {}", utf16_text(&bytes(GetClipboardData(CF_UNICODETEXT)))));
            let ansi = bytes(GetClipboardData(CF_TEXT));
            let n = ansi.iter().position(|&c| c == 0).unwrap_or(ansi.len());
            say(&format!("paste: CF_TEXT has {} bytes", n));
        }
        let mine = RegisterClipboardFormatW(wide("VeilTestFormat").as_ptr());
        if IsClipboardFormatAvailable(mine) != 0 {
            let b = bytes(GetClipboardData(mine));
            say(&format!("paste: VeilTestFormat: {:?}", &b[..b.len().min(5)]));
        }
        if IsClipboardFormatAvailable(CF_DIB) != 0 {
            let d = bytes(GetClipboardData(CF_DIB));
            let px = rd32(&d, rd32(&d, 0) as usize + if rd32(&d, 16) == 3 && rd32(&d, 0) == 40 { 12 } else { 0 });
            say(&format!("paste: CF_DIB {} x {}, {} bits, first pixel {:06X}", rd32(&d, 4) as i32, rd32(&d, 8) as i32, u16::from_le_bytes([d[14], d[15]]), px & 0xFF_FFFF));
            let hbm = GetClipboardData(CF_BITMAP);
            let mut bm = [0u8; 32];
            if hbm != 0 && GetObjectW(hbm, 32, bm.as_mut_ptr()) != 0 {
                say(&format!("paste: CF_BITMAP {} x {}", rd32(&bm, 4), rd32(&bm, 8)));
            } else {
                say("paste: no CF_BITMAP");
            }
        }
        if IsClipboardFormatAvailable(CF_HDROP) != 0 {
            let h = GetClipboardData(CF_HDROP);
            let n = DragQueryFileW(h, 0xFFFF_FFFF, core::ptr::null_mut(), 0);
            for i in 0..n {
                let mut buf = [0u16; 260];
                let len = DragQueryFileW(h, i, buf.as_mut_ptr(), 260);
                say(&format!("paste: file {}", String::from_utf16_lossy(&buf[..len as usize])));
            }
            let effect = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
            let e = bytes(GetClipboardData(effect));
            if e.len() >= 4 {
                say(&format!("paste: Preferred DropEffect {}", rd32(&e, 0)));
            }
        }
        CloseClipboard();
    }
}

// -----| COM, the little the test needs |-----

#[repr(C)]
#[derive(Clone, Copy)]
struct FormatEtc {
    cf: u16,
    ptd: u64,
    aspect: u32,
    lindex: i32,
    tymed: u32,
}

#[repr(C)]
struct StgMedium {
    tymed: u32,
    data: u64,
    unk: u64,
}

unsafe fn slot(obj: u64, i: usize) -> usize {
    unsafe { *(*(obj as *const *const usize)).add(i) }
}

/// GetData(format) on IDataObject `obj`, as HGLOBAL bytes.
unsafe fn get_data(obj: u64, f: u32) -> Option<Vec<u8>> {
    let get: unsafe extern "system" fn(u64, *const FormatEtc, *mut StgMedium) -> i32 = unsafe { core::mem::transmute(slot(obj, 3)) };
    let fe = FormatEtc { cf: f as u16, ptd: 0, aspect: 1, lindex: -1, tymed: 1 };
    let mut m = StgMedium { tymed: 0, data: 0, unk: 0 };
    if unsafe { get(obj, &fe, &mut m) } < 0 {
        return None;
    }
    let b = bytes(m.data);
    unsafe { ReleaseStgMedium(&mut m) };
    Some(b)
}

unsafe fn describe(obj: u64, who: &str) {
    // EnumFormatEtc
    let en_f: unsafe extern "system" fn(u64, u32, *mut u64) -> i32 = unsafe { core::mem::transmute(slot(obj, 8)) };
    let mut en = 0u64;
    let mut names = Vec::new();
    if unsafe { en_f(obj, 1, &mut en) } >= 0 && en != 0 {
        let next: unsafe extern "system" fn(u64, u32, *mut FormatEtc, *mut u32) -> i32 = unsafe { core::mem::transmute(slot(en, 3)) };
        loop {
            let mut fe = FormatEtc { cf: 0, ptd: 0, aspect: 0, lindex: 0, tymed: 0 };
            let mut n = 0u32;
            if unsafe { next(en, 1, &mut fe, &mut n) } != 0 || n == 0 {
                break;
            }
            names.push(format_name(fe.cf as u32));
        }
        let rel: unsafe extern "system" fn(u64) -> u32 = unsafe { core::mem::transmute(slot(en, 2)) };
        unsafe { rel(en) };
    }
    say(&format!("{}: formats: {}", who, names.join(", ")));
    if let Some(t) = unsafe { get_data(obj, CF_UNICODETEXT) } {
        say(&format!("{}: text: {}", who, utf16_text(&t)));
    }
    if let Some(h) = unsafe { get_data(obj, CF_HDROP) } {
        // DROPFILES: the wide paths after the header.
        let at = rd32(&h, 0) as usize;
        let paths: Vec<String> = utf16_list(&h[at.min(h.len())..]);
        say(&format!("{}: files: {}", who, paths.join(", ")));
    }
    if let Some(d) = unsafe { get_data(obj, CF_DIB) } {
        say(&format!("{}: picture {} x {}", who, rd32(&d, 4) as i32, rd32(&d, 8) as i32));
    }
}

fn utf16_list(b: &[u8]) -> Vec<String> {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    u.split(|&x| x == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

fn olepaste() {
    let mut obj = 0u64;
    let hr = unsafe { OleGetClipboard(&mut obj) };
    if hr < 0 || obj == 0 {
        say(&format!("olepaste: OleGetClipboard failed {:08X}", hr));
        return;
    }
    unsafe { describe(obj, "olepaste") };
    let rel: unsafe extern "system" fn(u64) -> u32 = unsafe { core::mem::transmute(slot(obj, 2)) };
    unsafe { rel(obj) };
}

// A drop target that says what came.

#[repr(C)]
struct Target {
    vtbl: *const [usize; 7],
}

static ENTERS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn t_qi(this: u64, _iid: *const u8, out: *mut u64) -> i32 {
    unsafe { *out = this };
    0
}
unsafe extern "system" fn t_ref(_this: u64) -> u32 {
    1
}
unsafe extern "system" fn t_enter(_this: u64, obj: u64, keys: u32, pt: u64, effect: *mut u32) -> i32 {
    let n = ENTERS.fetch_add(1, Ordering::Relaxed) + 1;
    say(&format!("target: drag entered ({}), keys {:X}, at {}, {}, allowed {}", n, keys, pt as u32 as i32, (pt >> 32) as i32, unsafe { *effect }));
    let _ = obj;
    unsafe { *effect &= 1 };
    0
}
unsafe extern "system" fn t_over(_this: u64, _keys: u32, _pt: u64, effect: *mut u32) -> i32 {
    unsafe { *effect &= 1 };
    0
}
unsafe extern "system" fn t_leave(_this: u64) -> i32 {
    say("target: drag left");
    0
}
unsafe extern "system" fn t_drop(_this: u64, obj: u64, _keys: u32, pt: u64, effect: *mut u32) -> i32 {
    say(&format!("target: dropped at {}, {}", pt as u32 as i32, (pt >> 32) as i32));
    unsafe { describe(obj, "target") };
    unsafe { *effect &= 1 };
    0
}

fn target_vtbl() -> *const [usize; 7] {
    static mut V: [usize; 7] = [0; 7];
    unsafe {
        let v = &raw mut V;
        (*v) = [t_qi as *const () as usize, t_ref as *const () as usize, t_ref as *const () as usize, t_enter as *const () as usize, t_over as *const () as usize, t_leave as *const () as usize, t_drop as *const () as usize];
        v as *const [usize; 7]
    }
}

// A data object (text and a file) and a drop source, for `source`.

#[repr(C)]
struct Obj {
    vtbl: *const [usize; 12],
}

unsafe extern "system" fn o_get(_this: u64, fe: *const FormatEtc, m: *mut StgMedium) -> i32 {
    let f = unsafe { (*fe).cf } as u32;
    let data: Vec<u8> = match f {
        CF_UNICODETEXT => "Dragged from clipole".encode_utf16().chain(core::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect(),
        CF_HDROP => {
            let mut d = Vec::new();
            for v in [20u32, 0, 0, 0, 1] {
                d.extend_from_slice(&v.to_le_bytes());
            }
            d.extend("C:\\README.md".encode_utf16().chain([0, 0]).flat_map(|u| u.to_le_bytes()));
            d
        }
        _ => return 0x8004_0064u32 as i32, // DV_E_FORMATETC
    };
    unsafe { *m = StgMedium { tymed: 1, data: block(&data), unk: 0 } };
    0
}
unsafe extern "system" fn o_query(_this: u64, fe: *const FormatEtc) -> i32 {
    match unsafe { (*fe).cf } as u32 {
        CF_UNICODETEXT | CF_HDROP => 0,
        _ => 0x8004_0064u32 as i32,
    }
}
unsafe extern "system" fn o_notimpl(_this: u64) -> i32 {
    0x8000_4001u32 as i32 // E_NOTIMPL: no EnumFormatEtc either (the other side asks for what it wants)
}

fn obj_vtbl() -> *const [usize; 12] {
    static mut V: [usize; 12] = [0; 12];
    unsafe {
        let v = &raw mut V;
        (*v) = [t_qi as *const () as usize, t_ref as *const () as usize, t_ref as *const () as usize, o_get as *const () as usize, o_notimpl as *const () as usize, o_query as *const () as usize,
            o_notimpl as *const () as usize, o_notimpl as *const () as usize, o_notimpl as *const () as usize, o_notimpl as *const () as usize, o_notimpl as *const () as usize, o_notimpl as *const () as usize];
        v as *const [usize; 12]
    }
}

unsafe extern "system" fn s_continue(_this: u64, escape: i32, keys: u32) -> i32 {
    if escape != 0 {
        0x0004_0101 // DRAGDROP_S_CANCEL
    } else if keys & 1 == 0 {
        0x0004_0100 // DRAGDROP_S_DROP
    } else {
        0
    }
}
unsafe extern "system" fn s_feedback(_this: u64, _effect: u32) -> i32 {
    0x0004_0102 // DRAGDROP_S_USEDEFAULTCURSORS
}

fn source_vtbl() -> *const [usize; 5] {
    static mut V: [usize; 5] = [0; 5];
    unsafe {
        let v = &raw mut V;
        (*v) = [t_qi as *const () as usize, t_ref as *const () as usize, t_ref as *const () as usize, s_continue as *const () as usize, s_feedback as *const () as usize];
        v as *const [usize; 5]
    }
}

unsafe extern "system" fn proc_(h: u64, m: u32, w: u64, l: i64) -> i64 {
    const WM_DESTROY: u32 = 0x0002;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_DROPFILES: u32 = 0x0233;
    match m {
        WM_LBUTTONDOWN if MODE.load(Ordering::Relaxed) == 1 => {
            say("source: dragging text and C:\\README.md");
            let obj = Obj { vtbl: obj_vtbl() };
            let src = Target { vtbl: source_vtbl() as *const [usize; 7] };
            let mut effect = 0u32;
            let hr = unsafe { DoDragDrop(&obj as *const Obj as u64, &src as *const Target as u64, 1 | 4, &mut effect) };
            say(&format!("source: DoDragDrop {:08X}, effect {}", hr, effect));
            0
        }
        WM_DROPFILES => {
            say("target: WM_DROPFILES");
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}

/// 0 target, 1 source.
static MODE: AtomicU32 = AtomicU32::new(0);

fn window(title: &str, x: i32) -> u64 {
    let inst = unsafe { GetModuleHandleW(core::ptr::null()) };
    let class = wide("ClipOleClass");
    let t = wide(title);
    let wc = WndClassW {
        style: 0, proc_: proc_ as *const () as usize, cls_extra: 0, wnd_extra: 0, instance: inst, icon: 0, cursor: 0,
        background: 6, menu: core::ptr::null(), class: class.as_ptr(),
    };
    unsafe { RegisterClassW(&wc) };
    let h = unsafe { CreateWindowExW(0, class.as_ptr(), t.as_ptr(), 0x00CF_0000, x, 120, 320, 220, 0, 0, inst, 0) };
    unsafe { ShowWindow(h, 1) };
    h
}

fn run() {
    let mut m = Msg { hwnd: 0, message: 0, wparam: 0, lparam: 0, time: 0, pt: [0, 0], private: 0 };
    while unsafe { GetMessageW(&mut m, 0, 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

fn mode() -> String {
    let cl = unsafe { GetCommandLineW() };
    let mut v = Vec::new();
    let mut i = 0;
    loop {
        let c = unsafe { *cl.add(i) };
        if c == 0 {
            break;
        }
        v.push(c);
        i += 1;
    }
    let s = String::from_utf16_lossy(&v);
    // After the program's name (quoted or not).
    let rest = if let Some(r) = s.strip_prefix('"') {
        r.split_once('"').map_or("", |x| x.1)
    } else {
        s.split_once(' ').map_or("", |x| x.1)
    };
    String::from(rest.trim()).to_ascii_lowercase()
}

#[no_mangle]
pub extern "system" fn start() -> ! {
    unsafe { OleInitialize(0) };
    match mode().as_str() {
        "copy" => copy(),
        "paste" => paste(),
        "olepaste" => olepaste(),
        "target" => {
            let h = window("Drop target", 560);
            let t = alloc::boxed::Box::leak(alloc::boxed::Box::new(Target { vtbl: target_vtbl() }));
            let hr = unsafe { RegisterDragDrop(h, t as *mut Target as u64) };
            say(&format!("target: window up, RegisterDragDrop {:08X}", hr));
            run();
        }
        "source" => {
            MODE.store(1, Ordering::Relaxed);
            window("Drag source (click)", 140);
            say("source: window up; press in it and drag");
            run();
        }
        _ => say("clipole copy | paste | olepaste | target | source"),
    }
    unsafe { ExitProcess(0) }
}
