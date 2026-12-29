//! IFileOperation: files moved, copied, renamed, deleted and made, as a list
//! that's carried out at once. Browsers give a finished download its name
//! with it. A sink (the program's own object) is told how each went.
//!
//! There's no progress window and no recycle bin: a delete that's to be
//! undoable is refused, not done for good. When a file is in the way and the
//! program wants it asked about, a message box asks.

use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::com::*;
use crate::dllrt::Lock;
use crate::item::{self, attributes, z, Path, FOLDER, NONE};
use crate::wstr;

const CLSID: Guid = Guid(0x3AD05575, 0x8857, 0x4850, [0x92, 0x77, 0x11, 0xB8, 0x5B, 0xDB, 0x8E, 0x09]);
const IID: Guid = Guid(0x947AAB5F, 0x0A5C, 0x4C13, [0xB4, 0xD6, 0x4B, 0xF7, 0x83, 0x6F, 0xC9, 0xF8]);
const IID_CLASS_FACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

const CLASS_E_CLASSNOTAVAILABLE: HResult = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HResult = 0x8004_0110u32 as i32;
const E_UNEXPECTED: HResult = 0x8000_FFFFu32 as i32;
const S_FALSE: HResult = 1;

// The operation flags that change what's done here (the rest are about
// windows that aren't shown).
const FOF_RENAMEONCOLLISION: u32 = 0x8;
const FOF_NOCONFIRMATION: u32 = 0x10;
const FOF_ALLOWUNDO: u32 = 0x40;
const FOFX_RECYCLEONDELETE: u32 = 0x8_0000;
const FOFX_EARLYFAILURE: u32 = 0x10_0000;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_CANCELLED: u32 = 1223;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn CopyFileW(from: *const u16, to: *const u16, fail_if_exists: i32) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disposition: u32, flags: u32, template: u64) -> u64;
    fn FindFirstFileW(pattern: *const u16, data: *mut u8) -> u64;
    fn FindNextFileW(h: u64, data: *mut u8) -> i32;
    fn FindClose(h: u64) -> i32;
    fn GetLastError() -> u32;
}

const INVALID_HANDLE: u64 = u64::MAX;

fn from_win32(e: u32) -> HResult {
    if e == 0 { E_FAIL } else { 0x8007_0000u32 as i32 | (e & 0xFFFF) as i32 }
}

/// The last error, if `ok` is FALSE.
fn did(ok: i32) -> Result<(), u32> {
    if ok != 0 { Ok(()) } else { Err(unsafe { GetLastError() }) }
}

// -----| the list |-----

#[derive(Clone)]
enum What {
    Rename,
    Move,
    Copy,
    Delete,
    New { attributes: u32, template: Path },
}

#[derive(Clone)]
struct Step {
    what: What,
    /// The item and the folder it goes to, as the program gave them.
    item: Option<Held>,
    folder: Option<Held>,
    /// Its new name; none: the one it has.
    name: Option<Path>,
    sink: Option<Held>,
}

struct State {
    steps: Vec<Step>,
    sinks: Vec<(u32, Held)>,
    next_cookie: u32,
    flags: u32,
    owner: u64,
    aborted: bool,
}
type This = *mut Obj<Lock<State>>;

static OPERATION: Kind = Kind::of::<Lock<State>, 23>(&[IID], &OPERATION_V);
static OPERATION_V: Vtbl<23> = vtbl!(
    advise,
    unadvise,
    set_flags,
    set_message,
    missing!("IFileOperation::SetProgressDialog"),
    missing!("IFileOperation::SetProperties"),
    set_owner,
    missing!("IFileOperation::ApplyPropertiesToItem"),
    missing!("IFileOperation::ApplyPropertiesToItems"),
    rename_item,
    missing!("IFileOperation::RenameItems"),
    move_item,
    missing!("IFileOperation::MoveItems"),
    copy_item,
    missing!("IFileOperation::CopyItems"),
    delete_item,
    missing!("IFileOperation::DeleteItems"),
    new_item,
    perform,
    any_aborted,
);

unsafe fn state<'a>(this: This) -> &'a Lock<State> {
    unsafe { &(*this).body }
}

unsafe fn held(p: *mut ()) -> Option<Held> {
    (!p.is_null()).then(|| unsafe { Held::new(p) })
}

unsafe extern "system" fn advise(this: This, sink: *mut (), cookie: *mut u32) -> HResult {
    if sink.is_null() || cookie.is_null() {
        return E_POINTER;
    }
    unsafe {
        let mut s = state(this).lock();
        s.next_cookie += 1;
        *cookie = s.next_cookie;
        let entry = (s.next_cookie, Held::new(sink));
        s.sinks.push(entry);
    }
    S_OK
}
unsafe extern "system" fn unadvise(this: This, cookie: u32) -> HResult {
    let gone = {
        let mut s = unsafe { state(this).lock() };
        let Some(i) = s.sinks.iter().position(|(c, _)| *c == cookie) else { return E_INVALIDARG };
        s.sinks.remove(i)
    };
    drop(gone); // calls into the program
    S_OK
}
unsafe extern "system" fn set_flags(this: This, flags: u32) -> HResult {
    unsafe { state(this).lock().flags = flags };
    S_OK
}
/// The progress window's text; there is no such window.
unsafe extern "system" fn set_message(_this: This, _text: *const u16) -> HResult {
    S_OK
}
unsafe extern "system" fn set_owner(this: This, window: u64) -> HResult {
    unsafe { state(this).lock().owner = window };
    S_OK
}

unsafe fn text(p: *const u16) -> Option<Path> {
    if p.is_null() { None } else { Some(unsafe { wstr(p) }).filter(|s| !s.is_empty()) }
}

unsafe fn add(this: This, what: What, item: *mut (), folder: *mut (), name: Option<Path>, sink: *mut ()) -> HResult {
    unsafe {
        let step = Step { what, item: held(item), folder: held(folder), name, sink: held(sink) };
        state(this).lock().steps.push(step);
    }
    S_OK
}

unsafe extern "system" fn rename_item(this: This, item: *mut (), name: *const u16, sink: *mut ()) -> HResult {
    let name = unsafe { text(name) };
    if item.is_null() || name.is_none() {
        return E_INVALIDARG;
    }
    unsafe { add(this, What::Rename, item, null_mut(), name, sink) }
}
unsafe extern "system" fn move_item(this: This, item: *mut (), folder: *mut (), name: *const u16, sink: *mut ()) -> HResult {
    if item.is_null() || folder.is_null() {
        return E_INVALIDARG;
    }
    unsafe { add(this, What::Move, item, folder, text(name), sink) }
}
unsafe extern "system" fn copy_item(this: This, item: *mut (), folder: *mut (), name: *const u16, sink: *mut ()) -> HResult {
    if item.is_null() || folder.is_null() {
        return E_INVALIDARG;
    }
    unsafe { add(this, What::Copy, item, folder, text(name), sink) }
}
unsafe extern "system" fn delete_item(this: This, item: *mut (), sink: *mut ()) -> HResult {
    if item.is_null() {
        return E_INVALIDARG;
    }
    unsafe { add(this, What::Delete, item, null_mut(), None, sink) }
}
unsafe extern "system" fn new_item(this: This, folder: *mut (), attributes: u32, name: *const u16, template: *const u16, sink: *mut ()) -> HResult {
    let name = unsafe { text(name) };
    if folder.is_null() || name.is_none() {
        return E_INVALIDARG;
    }
    unsafe { add(this, What::New { attributes, template: text(template).unwrap_or_default() }, null_mut(), folder, name, sink) }
}
unsafe extern "system" fn any_aborted(this: This, out: *mut i32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = state(this).lock().aborted as i32 };
    S_OK
}

// -----| carrying it out |-----

/// An item's path (IShellItem::GetDisplayName, SIGDN_FILESYSPATH).
unsafe fn path_of(item: &Option<Held>) -> Result<Path, HResult> {
    type Name = unsafe extern "system" fn(*mut (), u32, *mut *mut u16) -> HResult;
    let Some(item) = item else { return Ok(Path::new()) };
    unsafe {
        let mut text = null_mut();
        let hr = method::<Name>(item.0, 5)(item.0, 0x8005_8000, &mut text);
        if hr < 0 {
            return Err(hr);
        }
        let p = wstr(text);
        crate::CoTaskMemFree(text as *mut u8);
        Ok(p)
    }
}

fn join(folder: &[u16], name: &[u16]) -> Path {
    let mut p = folder.to_vec();
    if p.last() != Some(&(b'\\' as u16)) {
        p.push(b'\\' as u16);
    }
    p.extend_from_slice(name);
    p
}

/// "name (2).ext" and on: the first that's free.
fn free_name(path: &[u16]) -> Path {
    let name = item::name_start(path);
    let dot = path[name..].iter().rposition(|&c| c == b'.' as u16).filter(|&i| i > 0).map_or(path.len(), |i| name + i);
    let mut n = 2u32;
    loop {
        let mut p = path[..dot].to_vec();
        p.extend(alloc::format!(" ({n})").encode_utf16());
        p.extend_from_slice(&path[dot..]);
        if attributes(&p) == NONE {
            return p;
        }
        n += 1;
    }
}

/// What's in a folder: names and whether each is a folder itself.
fn contents(folder: &[u16]) -> Result<Vec<(Path, bool)>, u32> {
    // WIN32_FIND_DATAW: the attributes first, the name at 44.
    #[repr(C, align(8))]
    struct Data([u8; 592]);
    let mut data = Data([0; 592]);
    let at = data.0.as_mut_ptr();
    let mut list = Vec::new();
    unsafe {
        let h = FindFirstFileW(z(&join(folder, &[b'*' as u16])).as_ptr(), at);
        if h == INVALID_HANDLE {
            return Err(GetLastError());
        }
        loop {
            let name = wstr(at.add(44) as *const u16);
            if name != [b'.' as u16] && name != [b'.' as u16; 2] {
                list.push((name, *(at as *const u32) & FOLDER != 0));
            }
            if FindNextFileW(h, at) == 0 {
                break;
            }
        }
        FindClose(h);
    }
    Ok(list)
}

fn delete(path: &[u16], folder: bool) -> Result<(), u32> {
    if !folder {
        return did(unsafe { DeleteFileW(z(path).as_ptr()) });
    }
    for (name, folder) in contents(path)? {
        delete(&join(path, &name), folder)?;
    }
    did(unsafe { RemoveDirectoryW(z(path).as_ptr()) })
}

fn copy(from: &[u16], to: &[u16], folder: bool) -> Result<(), u32> {
    if !folder {
        return did(unsafe { CopyFileW(z(from).as_ptr(), z(to).as_ptr(), 0) });
    }
    did(unsafe { crate::CreateDirectoryW(z(to).as_ptr(), 0) })?;
    for (name, folder) in contents(from)? {
        copy(&join(from, &name), &join(to, &name), folder)?;
    }
    Ok(())
}

/// A file may be in the way of `to`: where it goes instead, or that it isn't
/// to go. A folder is never replaced or merged into.
fn make_way(to: Path, moves_folder: bool, flags: u32, owner: u64) -> Result<Path, u32> {
    let there = attributes(&to);
    if there == NONE {
        return Ok(to);
    }
    if flags & FOF_RENAMEONCOLLISION != 0 {
        return Ok(free_name(&to));
    }
    if moves_folder || there & FOLDER != 0 {
        return Err(ERROR_ALREADY_EXISTS);
    }
    if flags & FOF_NOCONFIRMATION == 0 {
        let mut say: Path = to[item::name_start(&to)..].to_vec();
        say.extend(" already exists. Replace it?\0".encode_utf16());
        // MB_YESNO | MB_ICONWARNING; IDYES
        if unsafe { crate::MessageBoxW(owner, say.as_ptr(), crate::wide("Replace file").as_ptr(), 0x34) } != 6 {
            return Err(ERROR_CANCELLED);
        }
    }
    Ok(to)
}

/// Do a step: the path of what it made or moved (none for a delete).
fn carry_out(step: &Step, from: &[u16], folder: &[u16], flags: u32, owner: u64) -> Result<Option<Path>, u32> {
    if let What::New { attributes: a, template } = &step.what {
        if !template.is_empty() {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let to = join(folder, step.name.as_deref().unwrap_or_default());
        let is_folder = a & FOLDER != 0;
        let to = make_way(to, is_folder, flags, owner)?;
        if is_folder {
            did(unsafe { crate::CreateDirectoryW(z(&to).as_ptr(), 0) })?;
        } else {
            // GENERIC_WRITE, CREATE_ALWAYS
            let h = unsafe { CreateFileW(z(&to).as_ptr(), 0x4000_0000, 0, 0, 2, a & 0xFFFF, 0) };
            if h == INVALID_HANDLE {
                return Err(unsafe { GetLastError() });
            }
            unsafe { crate::CloseHandle(h) };
        }
        return Ok(Some(to));
    }
    let kind = attributes(from);
    if kind == NONE {
        return Err(unsafe { GetLastError() });
    }
    let is_folder = kind & FOLDER != 0;
    let start = item::name_start(from);
    if start == 0 || start == from.len() {
        return Err(ERROR_ACCESS_DENIED); // a drive
    }
    if let What::Delete = step.what {
        if flags & (FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE) != 0 {
            say(b"[shell32] IFileOperation: there's no recycle bin, so nothing was deleted\n\0");
            return Err(ERROR_NOT_SUPPORTED);
        }
        return delete(from, is_folder).map(|()| None);
    }
    let folder = if let What::Rename = step.what { &from[..start - 1] } else { folder };
    let to = join(folder, step.name.as_deref().unwrap_or(&from[start..]));
    let same = unsafe { item::same_path(from, &to) };
    // Into itself: there'd be no end to it.
    if is_folder && to.len() > from.len() && to[from.len()] == b'\\' as u16 && unsafe { item::same_path(from, &to[..from.len()]) } {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if let What::Copy = step.what {
        let to = if same { free_name(&to) } else { make_way(to, is_folder, flags, owner)? };
        copy(from, &to, is_folder)?;
        return Ok(Some(to));
    }
    // (Only the case of its name may change.)
    let to = if same { to } else { make_way(to, is_folder, flags, owner)? };
    // MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED
    did(unsafe { MoveFileExW(z(from).as_ptr(), z(&to).as_ptr(), 3) })?;
    Ok(Some(to))
}

/// Tell a sink a step is about to be done. Its failure stops the step.
unsafe fn before(sink: &Held, step: &Step, name: *const u16) -> HResult {
    type Three = unsafe extern "system" fn(*mut (), u32, *mut (), *const u16) -> HResult;
    type Four = unsafe extern "system" fn(*mut (), u32, *mut (), *mut (), *const u16) -> HResult;
    type Two = unsafe extern "system" fn(*mut (), u32, *mut ()) -> HResult;
    let (s, p) = (sink.0, |h: &Option<Held>| h.as_ref().map_or(null_mut(), |h| h.0));
    unsafe {
        match step.what {
            What::Rename => method::<Three>(s, 5)(s, 0, p(&step.item), name),
            What::Move => method::<Four>(s, 7)(s, 0, p(&step.item), p(&step.folder), name),
            What::Copy => method::<Four>(s, 9)(s, 0, p(&step.item), p(&step.folder), name),
            What::Delete => method::<Two>(s, 11)(s, 0, p(&step.item)),
            What::New { .. } => method::<Three>(s, 13)(s, 0, p(&step.folder), name),
        }
    }
}

/// Tell a sink how a step went, and what's there now.
unsafe fn after(sink: &Held, step: &Step, name: *const u16, hr: HResult, made: *mut ()) -> HResult {
    type Renamed = unsafe extern "system" fn(*mut (), u32, *mut (), *const u16, HResult, *mut ()) -> HResult;
    type Moved = unsafe extern "system" fn(*mut (), u32, *mut (), *mut (), *const u16, HResult, *mut ()) -> HResult;
    type Deleted = unsafe extern "system" fn(*mut (), u32, *mut (), HResult, *mut ()) -> HResult;
    type Made = unsafe extern "system" fn(*mut (), u32, *mut (), *const u16, *const u16, u32, HResult, *mut ()) -> HResult;
    let (s, p) = (sink.0, |h: &Option<Held>| h.as_ref().map_or(null_mut(), |h| h.0));
    unsafe {
        match &step.what {
            What::Rename => method::<Renamed>(s, 6)(s, 0, p(&step.item), name, hr, made),
            What::Move => method::<Moved>(s, 8)(s, 0, p(&step.item), p(&step.folder), name, hr, made),
            What::Copy => method::<Moved>(s, 10)(s, 0, p(&step.item), p(&step.folder), name, hr, made),
            What::Delete => method::<Deleted>(s, 12)(s, 0, p(&step.item), hr, made),
            What::New { attributes, template } => method::<Made>(s, 14)(s, 0, p(&step.folder), name, z(template).as_ptr(), *attributes, hr, made),
        }
    }
}

unsafe extern "system" fn perform(this: This) -> HResult {
    type Plain = unsafe extern "system" fn(*mut ()) -> HResult;
    type Finish = unsafe extern "system" fn(*mut (), HResult) -> HResult;
    // Nothing is locked while the program's sinks are called.
    let (steps, advised, flags, owner) = {
        let mut s = unsafe { state(this).lock() };
        s.aborted = false;
        let sinks: Vec<Held> = s.sinks.iter().map(|(_, h)| h.clone()).collect();
        (core::mem::take(&mut s.steps), sinks, s.flags, s.owner)
    };
    if steps.is_empty() {
        return E_UNEXPECTED;
    }
    for s in &advised {
        unsafe { method::<Plain>(s.0, 3)(s.0) };
    }
    // The first that failed, if any.
    let mut result = S_OK;
    for step in &steps {
        let name = step.name.as_deref().map(z);
        let name = name.as_ref().map_or(core::ptr::null(), |n| n.as_ptr());
        let sinks = || step.sink.iter().chain(&advised);
        let mut hr = S_OK;
        for s in sinks() {
            if hr >= 0 {
                hr = unsafe { before(s, step, name) };
            }
        }
        let mut made = None;
        if hr >= 0 {
            let done = unsafe { path_of(&step.item).and_then(|i| Ok((i, path_of(&step.folder)?))) };
            hr = match done.and_then(|(from, folder)| carry_out(step, &from, &folder, flags, owner).map_err(from_win32)) {
                Ok(p) => {
                    made = p;
                    S_OK
                }
                Err(e) => e,
            };
        }
        let made = made.map_or(null_mut(), |p| item::of_path(p));
        for s in sinks() {
            unsafe { after(s, step, name, hr, made as *mut ()) };
        }
        if !made.is_null() {
            unsafe { release(made) };
        }
        if hr < 0 {
            unsafe { state(this).lock().aborted = true };
            if result == S_OK {
                result = hr;
            }
            if flags & FOFX_EARLYFAILURE != 0 {
                break;
            }
        }
    }
    for s in &advised {
        unsafe { method::<Finish>(s.0, 4)(s.0, result) };
    }
    result
}

// -----| the class |-----

/// Whether it makes shortcuts, not file operations.
static FACTORY: Kind = Kind::of::<bool, 5>(&[IID_CLASS_FACTORY], &FACTORY_V);
static FACTORY_V: Vtbl<5> = vtbl!(create_instance, lock_server);

unsafe extern "system" fn create_instance(this: *mut Obj<bool>, outer: usize, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = null_mut() };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    if unsafe { (*this).body } {
        let made = crate::shortcut::make();
        return unsafe {
            let hr = method::<unsafe extern "system" fn(*mut Head, *const Guid, *mut *mut Head) -> HResult>(made as *const (), 0)(made, iid, out);
            release(made);
            hr
        };
    }
    // Windows starts with FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR.
    let state = State { steps: Vec::new(), sinks: Vec::new(), next_cookie: 0, flags: FOF_ALLOWUNDO | 0x200, owner: 0, aborted: false };
    unsafe { item::answer(new(&OPERATION, Lock::new(state)), iid, out) }
}
unsafe extern "system" fn lock_server(_this: *mut (), _lock: i32) -> HResult {
    // The DLL is never unloaded.
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() || clsid.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        let shortcut = *clsid == crate::shortcut::CLSID;
        if *clsid != CLSID && !shortcut {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        item::answer(new(&FACTORY, shortcut), iid, out)
    }
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HResult {
    S_FALSE
}

// -----| SHFileOperation |-----

/// SHFILEOPSTRUCTW: a window, what to do (FO_MOVE 1, COPY 2, DELETE 3, RENAME
/// 4), the paths and where they go (lists: a NUL after each, one more after the
/// last; a `*` in the last name is all that match), flags, and whether anything
/// was left undone. 0, or an error's number.
#[no_mangle]
pub unsafe extern "system" fn SHFileOperationW(op: *mut u8) -> i32 {
    const FOF_MULTIDESTFILES: u32 = 1;
    const FOF_SILENT: u32 = 4;
    const FOF_NOCONFIRMMKDIR: u32 = 0x200;
    const FOF_NOERRORUI: u32 = 0x400;
    const DE_INVALIDFILES: i32 = 0x7C;
    if op.is_null() {
        return ERROR_INVALID_PARAMETER as i32;
    }
    let list = |mut p: *const u16| -> Vec<Path> {
        let mut out = Vec::new();
        while !p.is_null() {
            let s = unsafe { wstr(p) };
            if s.is_empty() {
                break;
            }
            p = unsafe { p.add(s.len() + 1) };
            out.push(item::full(&s));
        }
        out
    };
    unsafe {
        let at = |o: usize| (op.add(o) as *const u64).read_unaligned();
        let owner = at(0);
        let what = (op.add(8) as *const u32).read_unaligned();
        let flags = (op.add(32) as *const u16).read_unaligned() as u32;
        let (from, to) = (list(at(16) as *const u16), list(at(24) as *const u16));
        let _ = (FOF_SILENT, FOF_NOCONFIRMMKDIR);
        if from.is_empty() || !(1..=4).contains(&what) || what != 3 && to.is_empty() {
            return DE_INVALIDFILES;
        }
        let mut undone = false;
        let mut error = 0;
        for (i, path) in from.iter().enumerate() {
            let start = item::name_start(path);
            let several = path[start..].iter().any(|&c| c == b'*' as u16 || c == b'?' as u16);
            let found: Vec<Path> = if several {
                match matching(&path[..start], &path[start..]) {
                    Ok(names) => names.into_iter().map(|n| join(&path[..start], &n)).collect(),
                    Err(_) => Vec::new(),
                }
            } else {
                alloc::vec![path.clone()]
            };
            for path in found {
                let name = item::name_start(&path);
                // To a folder that's there (or for more than one thing), into
                // it; else under that very name.
                let target = to.get(if flags & FOF_MULTIDESTFILES != 0 { i } else { 0 }).cloned().unwrap_or_default();
                let into = what != 4 && flags & FOF_MULTIDESTFILES == 0 && (several || from.len() > 1 || attributes(&target) != NONE && attributes(&target) & FOLDER != 0);
                let (folder, name) = if into { (target, path[name..].to_vec()) } else { let n = item::name_start(&target).min(target.len()); (target[..n.saturating_sub(1)].to_vec(), target[n..].to_vec()) };
                if matches!(what, 1 | 2) && attributes(&folder) == NONE {
                    crate::SHCreateDirectoryExW(0, z(&folder).as_ptr(), 0);
                }
                let what = match what {
                    1 | 4 => What::Move,
                    2 => What::Copy,
                    _ => What::Delete,
                };
                let step = Step { what, item: None, folder: None, name: Some(name), sink: None };
                match carry_out(&step, &path, &folder, flags, owner) {
                    Ok(_) => {}
                    Err(e) => {
                        undone = true;
                        error = if e == ERROR_CANCELLED { error } else { e as i32 };
                    }
                }
            }
        }
        (op.add(36) as *mut i32).write_unaligned(undone as i32);
        if error != 0 && flags & FOF_NOERRORUI == 0 {
            let text = alloc::format!("Some of the files couldn't be moved, copied or deleted (error {error}).");
            crate::MessageBoxW(owner, crate::wide(&text).as_ptr(), crate::wide("Files").as_ptr(), 0x10);
        }
        error
    }
}

/// The names in a folder that match a pattern.
fn matching(folder: &[u16], pattern: &[u16]) -> Result<Vec<Path>, u32> {
    fn fits(name: &[u16], pattern: &[u16]) -> bool {
        match pattern.split_first() {
            None => name.is_empty(),
            Some((&p, rest)) if p == b'*' as u16 => (0..=name.len()).any(|i| fits(&name[i..], rest)),
            Some((&p, rest)) => name.split_first().is_some_and(|(&n, more)| {
                let low = |c: u16| if (65..=90).contains(&c) { c + 32 } else { c };
                (p == b'?' as u16 || low(p) == low(n)) && fits(more, rest)
            }),
        }
    }
    let every: Path = "*.*".encode_utf16().collect();
    Ok(contents(folder)?.into_iter().map(|c| c.0).filter(|n| pattern == every || fits(n, pattern)).collect())
}
