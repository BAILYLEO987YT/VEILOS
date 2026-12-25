// =====================================================================
// -----| The clipboard's formats and drag-and-drop between programs |-----
// =====================================================================
//
// VEIL_CLIP_PUBLISH / FORMATS / READ carry Windows clipboard formats as
// bytes (nt_abi::clip). A program's copy becomes an entry of the kernel's
// clipboard (gui::clipboard), so every program, and the desktop, gets it;
// what the desktop copies is offered in Windows' formats. A drag a program
// starts (DoDragDrop) publishes its data the same way, under a token, and
// VEIL_DRAG walks it over the screen: another program's window is asked
// (a question its user32 answers with its IDropTarget's effect, as OLE
// would across processes), the desktop and File Manager folders take
// files (copied there).

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use nt_abi::clip::{self, drag};
use nt_abi::{status, NtStatus};
use spin::Mutex;

use crate::gui::clipboard::{self as cb, FormatKey, CLIPBOARD};
use crate::nt::file::{out_ok, ptr_ok};

/// The most formats one publish carries.
const MAX_ITEMS: u64 = 64;

/// A drag's data, while it lasts.
struct DragData {
    token: u64,
    pid: u32,
    formats: Vec<(FormatKey, Vec<u8>)>,
    /// The program it was last over (its top-level window), to tell it
    /// when the pointer leaves.
    over: Option<u32>,
    /// The processes it has been over: they may read it (its target reads
    /// it to answer), as may its own.
    readers: Vec<u32>,
}

static DRAGS: Mutex<Vec<DragData>> = Mutex::new(Vec::new());
static NEXT_DRAG: AtomicU64 = AtomicU64::new(1);

fn units(p: u64, n: usize) -> Option<Vec<u16>> {
    if n == 0 {
        return Some(Vec::new());
    }
    if !ptr_ok(p, n * 2) {
        return None;
    }
    Some(unsafe { crate::arch::usercopy::list(p, n) })
}

fn key_of(format: u32, name: u64, name_len: u32) -> Option<FormatKey> {
    if name_len == 0 {
        return (format != 0).then_some(FormatKey::Std(format));
    }
    let u = units(name, (name_len as usize).min(clip::NAME_MAX))?;
    Some(FormatKey::Named(String::from_utf16_lossy(&u)))
}

/// VEIL_CLIP_PUBLISH(items, count, to, token_out).
pub fn publish(pid: u32, items: u64, count: u64, to: u64, token_out: u64) -> NtStatus {
    // None, to the clipboard: emptied (a program's EmptyClipboard with
    // nothing shared after it).
    if count > MAX_ITEMS || (count == 0 && to != 0) || (count > 0 && !ptr_ok(items, count as usize * core::mem::size_of::<clip::Item>())) {
        return status::INVALID_PARAMETER;
    }
    let list = if count == 0 {
        Vec::new()
    } else {
        unsafe { crate::arch::usercopy::list::<clip::Item>(items, count as usize) }
    };
    let mut formats: Vec<(FormatKey, Vec<u8>)> = Vec::new();
    let mut total = 0usize;
    for it in list {
        let Some(key) = key_of(it.format, it.name, it.name_len) else { return status::INVALID_PARAMETER };
        let len = it.len as usize;
        total += len;
        if total > cb::FORMATS_MAX {
            return status::NO_MEMORY;
        }
        if len > 0 && !ptr_ok(it.data, len) {
            return status::ACCESS_VIOLATION;
        }
        let data = if len == 0 { Vec::new() } else { unsafe { core::slice::from_raw_parts(it.data as *const u8, len) }.to_vec() };
        formats.retain(|f| f.0 != key);
        formats.push((key, data));
    }
    match to {
        0 => {
            CLIPBOARD.lock().copy_formats(formats, pid, true);
            status::SUCCESS
        }
        1 => {
            if !out_ok(token_out, 8) {
                return status::ACCESS_VIOLATION;
            }
            let token = NEXT_DRAG.fetch_add(1, Ordering::Relaxed);
            let mut d = DRAGS.lock();
            // A process has one drag at a time: an earlier one it never
            // ended is over.
            d.retain(|x| x.pid != pid);
            d.push(DragData { token, pid, formats, over: None, readers: Vec::new() });
            unsafe { (token_out as *mut u64).write_unaligned(token) };
            status::SUCCESS
        }
        _ => status::INVALID_PARAMETER,
    }
}

/// The formats of `source`: the clipboard's latest entry this process may
/// read, or a drag's.
fn formats_of(pid: u32, source: u64) -> Vec<(FormatKey, Vec<u8>)> {
    if source == clip::CLIPBOARD {
        let mut c = CLIPBOARD.lock();
        match c.latest_for_pid(pid) {
            Some(i) => c.formats_at(i),
            None => Vec::new(),
        }
    } else {
        DRAGS.lock().iter().find(|d| d.token == source && (d.pid == pid || d.readers.contains(&pid)))
            .map(|d| d.formats.clone()).unwrap_or_default()
    }
}

/// The formats of `source` and their sizes, not read out.
fn list_of(pid: u32, source: u64) -> Vec<(FormatKey, usize)> {
    if source == clip::CLIPBOARD {
        let mut c = CLIPBOARD.lock();
        match c.latest_for_pid(pid) {
            Some(i) => c.format_list_at(i),
            None => Vec::new(),
        }
    } else {
        DRAGS.lock().iter().find(|d| d.token == source && (d.pid == pid || d.readers.contains(&pid)))
            .map(|d| d.formats.iter().map(|(k, v)| (k.clone(), v.len())).collect()).unwrap_or_default()
    }
}

/// VEIL_CLIP_FORMATS(source, out, cap, n_out).
pub fn formats(pid: u32, source: u64, out: u64, cap: u64, n_out: u64) -> NtStatus {
    let f = list_of(pid, source);
    if out_ok(n_out, 4) {
        unsafe { (n_out as *mut u32).write_unaligned(f.len() as u32) };
    }
    let n = f.len().min(cap as usize);
    if n == 0 {
        return status::SUCCESS;
    }
    if !out_ok(out, n * core::mem::size_of::<clip::Format>()) {
        return status::ACCESS_VIOLATION;
    }
    for (i, (k, size)) in f.iter().take(n).enumerate() {
        let mut e = clip::Format { size: *size as u64, ..Default::default() };
        match k {
            FormatKey::Std(n) => e.format = *n,
            FormatKey::Named(name) => {
                let u: Vec<u16> = name.encode_utf16().take(clip::NAME_MAX).collect();
                e.name[..u.len()].copy_from_slice(&u);
                e.name_len = u.len() as u32;
            }
        }
        unsafe { (out as *mut clip::Format).add(i).write_unaligned(e) };
    }
    status::SUCCESS
}

/// VEIL_CLIP_READ(req).
pub fn read(pid: u32, req: u64) -> NtStatus {
    if !out_ok(req, core::mem::size_of::<clip::Read>()) {
        return status::ACCESS_VIOLATION;
    }
    let mut r = unsafe { (req as *const clip::Read).read_unaligned() };
    let Some(key) = key_of(r.format, r.name, r.name_len) else { return status::INVALID_PARAMETER };
    let found = if r.source == clip::CLIPBOARD {
        let mut c = CLIPBOARD.lock();
        c.latest_for_pid(pid).and_then(|i| c.format_at(i, &key))
    } else {
        formats_of(pid, r.source).into_iter().find(|e| e.0 == key).map(|e| e.1)
    };
    let Some(data) = found else { return status::OBJECT_NAME_NOT_FOUND };
    r.len = data.len() as u64;
    let n = data.len().min(r.cap as usize);
    if n > 0 {
        if !out_ok(r.buf, n) {
            return status::ACCESS_VIOLATION;
        }
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), r.buf as *mut u8, n) };
    }
    unsafe { (req as *mut clip::Read).write_unaligned(r) };
    status::SUCCESS
}

/// The files a drag carries (CF_HDROP), as VEILOS paths.
fn drag_files(token: u64) -> Vec<String> {
    DRAGS.lock().iter().find(|d| d.token == token)
        .and_then(|d| d.formats.iter().find(|f| f.0 == FormatKey::Std(cb::CF_HDROP)).map(|f| cb::hdrop_paths(&f.1)))
        .unwrap_or_default()
}

const DROPEFFECT_NONE: u32 = 0;
const DROPEFFECT_COPY: u32 = 1;

/// Tell the program the drag was over that it's gone from it.
fn leave(token: u64, hwnd: u32) {
    let lp = drag::PHASE_LEAVE;
    if let Some(q) = crate::nt::user::ask(hwnd, drag::VEIL_OLEDRAG, token, lp) {
        // Nobody waits for this answer.
        crate::nt::user::forget(q);
    }
}

/// VEIL_DRAG(req).
pub fn drag(pid: u32, req: u64) -> NtStatus {
    if !out_ok(req, core::mem::size_of::<clip::Drag>()) {
        return status::ACCESS_VIOLATION;
    }
    let mut r = unsafe { (req as *const clip::Drag).read_unaligned() };
    let mine = DRAGS.lock().iter().any(|d| d.token == r.token && d.pid == pid);
    let result = match r.op {
        drag::ANSWER => match crate::nt::user::answer(r.question) {
            Some(a) => {
                crate::nt::user::forget(r.question);
                r.effect = a as u32;
                status::SUCCESS
            }
            None if crate::nt::user::question_pending(r.question) => status::PENDING,
            // The window went: nothing.
            None => {
                r.effect = DROPEFFECT_NONE;
                status::SUCCESS
            }
        },
        _ if !mine => status::INVALID_PARAMETER,
        drag::AT | drag::OVER | drag::DROP => {
            let files = drag_files(r.token);
            // What's there: a program's window (this one's own, or
            // another's), the desktop or a folder, or nothing.
            let (kind, vid) = crate::gui::desktop::program_drag_at(&files, r.x, r.y);
            let program = vid.and_then(crate::nt::user::window_of);
            let at = match (kind, program) {
                (drag::AT_PROGRAM, Some((_, p))) if p == pid => drag::AT_OWN,
                (drag::AT_PROGRAM, Some(_)) => drag::AT_PROGRAM,
                (drag::AT_PROGRAM, None) => drag::AT_NOTHING,
                (k, _) => k,
            };
            r.at = at;
            r.hwnd = if at == drag::AT_OWN { program.map_or(0, |w| w.0 as u64) } else { 0 };
            r.question = 0;
            r.effect = DROPEFFECT_NONE;
            // The program it's over now (another's), and the one it was
            // over before.
            let now_over = if at == drag::AT_PROGRAM { program.map(|w| w.0) } else { None };
            if r.op != drag::AT {
                let before = {
                    let mut d = DRAGS.lock();
                    let e = d.iter_mut().find(|d| d.token == r.token).unwrap();
                    core::mem::replace(&mut e.over, now_over)
                };
                if let Some(b) = before.filter(|b| Some(*b) != now_over) {
                    leave(r.token, b);
                }
                let phase = if r.op == drag::DROP { drag::PHASE_DROP } else { drag::PHASE_OVER };
                match at {
                    drag::AT_PROGRAM => {
                        if let Some((hwnd, target)) = program {
                            if let Some(e) = DRAGS.lock().iter_mut().find(|d| d.token == r.token) {
                                if !e.readers.contains(&target) {
                                    e.readers.push(target);
                                }
                            }
                            let lp = phase | (r.keys as u64) << 8 | (r.effects as u64) << 40;
                            r.question = crate::nt::user::ask_at(hwnd, drag::VEIL_OLEDRAG, r.token, lp, r.x, r.y).unwrap_or(0);
                        }
                    }
                    // Files go into the folder there, copied (the program
                    // keeps its own).
                    drag::AT_DESKTOP if r.effects & DROPEFFECT_COPY != 0 && !files.is_empty() => {
                        r.effect = DROPEFFECT_COPY;
                        if r.op == drag::DROP {
                            crate::gui::desktop::program_drop(files, r.x, r.y);
                        }
                    }
                    _ => {}
                }
                if r.op == drag::DROP {
                    // Dropped: the next target, if any, is a new drag.
                    if let Some(e) = DRAGS.lock().iter_mut().find(|d| d.token == r.token) {
                        e.over = None;
                    }
                }
            }
            status::SUCCESS
        }
        drag::LEAVE => {
            let before = DRAGS.lock().iter_mut().find(|d| d.token == r.token).and_then(|e| e.over.take());
            if let Some(b) = before {
                leave(r.token, b);
            }
            status::SUCCESS
        }
        drag::END => {
            let before = {
                let mut d = DRAGS.lock();
                let over = d.iter().find(|d| d.token == r.token).and_then(|e| e.over);
                d.retain(|d| d.token != r.token);
                over
            };
            if let Some(b) = before {
                leave(r.token, b);
            }
            status::SUCCESS
        }
        _ => status::INVALID_PARAMETER,
    };
    unsafe { (req as *mut clip::Drag).write_unaligned(r) };
    result
}

/// A process ended: its drag is over.
pub fn process_gone(pid: u32) {
    DRAGS.lock().retain(|d| d.pid != pid);
}
