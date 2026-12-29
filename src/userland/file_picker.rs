//! Open, Save As and Select Folder of Windows programs (a browser's upload
//! and download), shown as the File Manager.
//!
//! comdlg32's dialog stays what it was: it decides what may be opened, asks
//! before replacing a file, and tells the program what happens. It is only
//! not on the screen (nt::user::set_off_screen). What is, is a File Manager
//! window (files_app) in its place, the dialog's *face*: the dialog says
//! what to show (VEIL_FILE_PICKER, SET), and hears what the user does there
//! (a posted message, then TAKE until there's no more).
//!
//! Both sides change things: a folder typed as a name is gone into by the
//! dialog, a folder clicked by the face. Each thing the user does has a
//! number, and SET says up to which the dialog knows: while the user is
//! ahead, what it says is out of date and only the last of it is used.
//!
//! The dialog comes on the screen itself when no face can be made: in safe
//! mode, when too many File Managers are open or the shipped script is
//! broken, and for a program that may not be given what the user chooses
//! outside its sandbox (security::token refuses it the call).
//!
//! The window is made and changed on the GUI task (`tick`), as every window
//! of native::builtin's is; the system call only notes what's asked.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use crate::gui::desktop::DESKTOP_WM;
use crate::nt::file::{out_ok, ptr_ok};
use crate::userland::apps::{FileManagerState, NameEdit, Pick, FILE_MANAGER_POOL};
use crate::userland::file_prefs;
use nt_abi::{picker, status, NtStatus};

/// The user's answer, in files_app.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Did { Ok, Cancel }

/// What the dialog wants shown.
#[derive(Clone)]
struct Wanted {
    flags: u32,
    /// The last thing the user did that it knows of.
    seq: u32,
    title: String,
    ok: String,
    label: String,
    /// A VFS path.
    folder: String,
    name: String,
    filters: Vec<(String, Vec<String>)>,
    filter: usize,
}

/// What the dialog has been told is shown.
#[derive(Default)]
struct Seen {
    folder: String,
    filter: usize,
    selected: Vec<String>,
    name: String,
}

struct Doing {
    kind: u32,
    seq: u32,
    index: u32,
    text: String,
}

struct Face {
    hwnd: u64,
    tid: u32,
    /// Its File Manager window; 0 until it's made.
    window: u32,
    wanted: Option<Wanted>,
    ok: String,
    label: String,
    seen: Seen,
    /// What the user did that the dialog hasn't taken.
    doing: VecDeque<Doing>,
    seq: u32,
    /// The dialog is asking something in a window of its own.
    busy: bool,
    /// Give the window the keyboard (that window has closed).
    focus: bool,
    /// The dialog has ended.
    gone: bool,
    /// Its window couldn't be made: the dialog is shown itself.
    plain: bool,
}

/// (After a File Manager's lock, and before the window manager's.)
static FACES: Mutex<Vec<Face>> = Mutex::new(Vec::new());
/// There's something for `tick`.
static WORK: AtomicBool = AtomicBool::new(false);

fn work() {
    WORK.store(true, Ordering::Release);
    crate::userland::apps::TERMINAL_OUTPUT.store(true, Ordering::Release);
}

// =====================================================================
// -----| the dialog's side: VEIL_FILE_PICKER |-----
// =====================================================================

/// A NUL-terminated string of the program's, `most` characters of it.
fn read_text(p: u64, most: usize) -> Option<String> {
    if p == 0 { return Some(String::new()); }
    let mut units: Vec<u16> = Vec::new();
    for i in 0..most as u64 {
        if !ptr_ok(p + i * 2, 2) { return None; }
        match unsafe { core::ptr::read_unaligned((p + i * 2) as *const u16) } {
            0 => break,
            u => units.push(u),
        }
    }
    Some(String::from_utf16_lossy(&units))
}

/// The filters: what each is called, NUL, its patterns (split by ';'), NUL,
/// and so on; as many as `n`.
fn read_filters(mut p: u64, n: u32) -> Option<Vec<(String, Vec<String>)>> {
    let mut out = Vec::new();
    for _ in 0..n.min(256) {
        let label = read_text(p, 4096)?;
        p += (label.encode_utf16().count() as u64 + 1) * 2;
        let spec = read_text(p, 4096)?;
        p += (spec.encode_utf16().count() as u64 + 1) * 2;
        // "*.*" is every file, one without a dot too.
        let patterns: Vec<String> = spec.split(';').map(|s| s.trim()).filter(|s| !s.is_empty()).map(String::from).collect();
        let all = patterns.iter().any(|s| s == "*" || s == "*.*");
        let label = if label.trim().is_empty() { spec } else { label };
        out.push((label, if all { Vec::new() } else { patterns }));
    }
    Some(out)
}

/// VEIL_FILE_PICKER(op, dialog, arg*): `op` is one of nt_abi::picker's. The
/// dialog is the caller's own window.
pub fn call(pid: u32, op: u64, hwnd: u64, arg: u64) -> NtStatus {
    let Some((_, tid)) = crate::nt::user::owner_of(hwnd).filter(|o| o.0 == pid) else { return status::INVALID_HANDLE };
    match op {
        picker::SET => set(tid, hwnd, arg),
        picker::TAKE => take(hwnd, arg),
        picker::BUSY => {
            if let Some(f) = FACES.lock().iter_mut().find(|f| f.hwnd == hwnd) {
                f.busy = arg != 0;
                f.focus |= arg == 0;
                work();
            }
            status::SUCCESS
        }
        _ => status::INVALID_PARAMETER,
    }
}

fn set(tid: u32, hwnd: u64, arg: u64) -> NtStatus {
    use crate::gui::desktop::{DesktopPhase, DESKTOP_PHASE};
    if !ptr_ok(arg, core::mem::size_of::<picker::State>()) { return status::ACCESS_VIOLATION; }
    let s = unsafe { core::ptr::read_unaligned(arg as *const picker::State) };
    if s.size as usize != core::mem::size_of::<picker::State>() { return status::INVALID_PARAMETER; }
    let read = || Some(Wanted {
        flags: s.flags,
        seq: s.seq,
        title: read_text(s.title as u64, 256)?,
        ok: read_text(s.ok as u64, 64)?.replace('&', ""),
        label: String::from(read_text(s.label as u64, 64)?.replace('&', "").trim_end_matches(':')),
        folder: read_text(s.folder as u64, 1024)?,
        name: read_text(s.name as u64, 32768)?,
        filters: read_filters(s.filters as u64, s.filter_count)?,
        filter: s.filter as usize,
    });
    let Some(mut w) = read() else { return status::ACCESS_VIOLATION };
    // (A folder that isn't on a disk: the top.)
    let folder = crate::nt::file::vfs_path(&w.folder).unwrap_or_else(|| String::from("/"));
    w.folder = if folder.len() > 1 { String::from(folder.trim_end_matches('/')) } else { folder };
    if let Some(f) = FACES.lock().iter_mut().find(|f| f.hwnd == hwnd) {
        if f.plain { return status::NOT_SUPPORTED; }
        f.wanted = Some(w);
        work();
        return status::SUCCESS;
    }
    // A new one.
    let desktop = DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire)) == DesktopPhase::Desktop;
    if !desktop || crate::sys::recovery::safe_mode() || crate::userland::apps::free_file_manager().is_none() {
        return status::NOT_SUPPORTED;
    }
    if !crate::nt::user::set_off_screen(hwnd, true) { return status::NOT_SUPPORTED; }
    FACES.lock().push(Face {
        hwnd, tid,
        window: 0,
        ok: w.ok.clone(),
        label: w.label.clone(),
        wanted: Some(w),
        seen: Seen::default(),
        doing: VecDeque::new(),
        seq: 0,
        busy: false,
        focus: false,
        gone: false,
        plain: false,
    });
    work();
    status::SUCCESS
}

/// The next thing the user did, into the picker::Action at `arg`.
/// NO_MORE_ENTRIES: nothing; BUFFER_TOO_SMALL: `chars` says how much room
/// its text needs.
fn take(hwnd: u64, arg: u64) -> NtStatus {
    if !out_ok(arg, core::mem::size_of::<picker::Action>()) { return status::ACCESS_VIOLATION; }
    let mut a = unsafe { core::ptr::read_unaligned(arg as *const picker::Action) };
    let mut faces = FACES.lock();
    let Some(f) = faces.iter_mut().find(|f| f.hwnd == hwnd) else { return status::NO_MORE_ENTRIES };
    let Some(d) = f.doing.front() else { return status::NO_MORE_ENTRIES };
    let units: Vec<u16> = d.text.encode_utf16().chain(core::iter::once(0)).collect();
    let room = a.chars as usize;
    a.chars = units.len() as u32;
    let fits = units.len() <= room;
    if fits {
        if !out_ok(a.text as u64, units.len() * 2) { return status::ACCESS_VIOLATION; }
        for (i, u) in units.iter().enumerate() {
            unsafe { core::ptr::write_unaligned((a.text as u64 + i as u64 * 2) as *mut u16, *u) };
        }
        (a.kind, a.seq, a.index) = (d.kind, d.seq, d.index);
        f.doing.pop_front();
    }
    unsafe { core::ptr::write_unaligned(arg as *mut picker::Action, a) };
    if fits { status::SUCCESS } else { status::BUFFER_TOO_SMALL }
}

/// A Windows program's window has gone: if it's a dialog with a face, that
/// goes too. (nt::user, from any task.)
pub fn dialog_gone(hwnd: u64) {
    if let Some(f) = FACES.lock().iter_mut().find(|f| f.hwnd == hwnd) {
        f.gone = true;
        work();
    }
}

// =====================================================================
// -----| the GUI task's side |-----
// =====================================================================

/// Make, change and close the windows as the dialogs want. True: draw again.
pub fn tick() -> bool {
    if !WORK.swap(false, Ordering::AcqRel) { return false; }
    loop {
        // One face at a time, with none locked while its window is made.
        let next = {
            let mut faces = FACES.lock();
            if let Some(i) = faces.iter().position(|f| f.gone) {
                let f = faces.remove(i);
                drop(faces);
                if let Some(w) = crate::native::builtin::win(f.window) { w.close(); }
                continue;
            }
            faces.iter_mut().find(|f| f.window == 0 && !f.plain && f.wanted.is_some()).and_then(|f| Some((f.hwnd, f.wanted.take()?)))
        };
        let Some((hwnd, w)) = next else { break };
        match open(hwnd, &w) {
            Some(id) => {
                if let Some(f) = FACES.lock().iter_mut().find(|f| f.hwnd == hwnd) {
                    f.window = id;
                    f.seen = Seen { folder: w.folder, filter: w.filter, selected: Vec::new(), name: w.name };
                }
            }
            None => {
                // Its own window, then.
                if let Some(f) = FACES.lock().iter_mut().find(|f| f.hwnd == hwnd) { f.plain = true; }
                crate::nt::user::set_off_screen(hwnd, false);
            }
        }
    }
    let (changes, focus) = {
        let mut faces = FACES.lock();
        let mut changes = Vec::new();
        let mut focus = None;
        for f in faces.iter_mut().filter(|f| f.window != 0) {
            // What it says before it knows the last thing the user did is
            // out of date: it says it again after.
            if let Some(w) = f.wanted.take().filter(|w| w.seq == f.seq) { changes.push((f.hwnd, f.window, w)); }
            if core::mem::take(&mut f.focus) { focus = Some(f.window); }
        }
        (changes, focus)
    };
    for (hwnd, window, w) in changes { change(hwnd, window, w); }
    if let Some(id) = focus {
        let mut wm = DESKTOP_WM.lock();
        if wm.windows.iter().any(|w| w.id == id) { wm.focus(id); }
    }
    true
}

fn open(hwnd: u64, w: &Wanted) -> Option<u32> {
    let pick = Pick {
        folders: w.flags & picker::FOLDERS != 0,
        multi: w.flags & picker::MULTI != 0,
        filters: w.filters.clone(),
        filter: w.filter,
        name: name_box(&w.name, w.flags & picker::SAVE != 0),
        name_focus: true,
        opened: false,
    };
    crate::userland::files_app::open_picker(hwnd, &w.title, pick, &w.folder).map(|m| m.0)
}

/// The box with `name` in it, selected: when saving, without its extension
/// (typing another name keeps that).
fn name_box(name: &str, save: bool) -> NameEdit {
    let mut edit = NameEdit::for_anything(name);
    if save && !name.contains(['\\', '/', '"']) { edit.caret = NameEdit::new(name, false).caret; }
    edit
}

/// The dialog wants something else shown.
fn change(hwnd: u64, window: u32, w: Wanted) {
    let Some(slot) = crate::userland::apps::fm_slot_for_window(window) else { return };
    let mut fm = FILE_MANAGER_POOL[slot].lock();
    let Some(pick) = fm.pick.as_mut() else { return };
    let mut list = false;
    if pick.filters != w.filters || pick.filter != w.filter {
        pick.filters = w.filters;
        pick.filter = w.filter;
        list = true;
    }
    if pick.name.text() != w.name { pick.name = NameEdit::for_anything(&w.name); }
    if !fm.cwd.eq_ignore_ascii_case(&w.folder) {
        fm.show_folder(&w.folder);
    } else if list {
        fm.refresh();
    }
    let now = seen(&fm);
    if let Some(f) = FACES.lock().iter_mut().find(|f| f.hwnd == hwnd) { f.seen = now; }
}

/// The names selected of what can be chosen: files, or folders if that is
/// what's wanted.
fn chosen(fm: &FileManagerState, folders: bool) -> Vec<String> {
    (0..fm.entries.len())
        .filter(|&i| fm.is_selected(i) && fm.entries[i].name != ".." && fm.entries[i].is_dir == folders)
        .map(|i| fm.entries[i].name.clone())
        .collect()
}

fn seen(fm: &FileManagerState) -> Seen {
    let Some(pick) = fm.pick.as_ref() else { return Seen::default() };
    Seen { folder: fm.cwd.clone(), filter: pick.filter, selected: chosen(fm, pick.folders), name: pick.name.text() }
}

/// `"a" "b"`, as a name box has several names.
fn quoted(names: &[String]) -> String {
    let mut out = String::new();
    for n in names {
        if !out.is_empty() { out.push(' '); }
        out.push('"');
        out.push_str(n);
        out.push('"');
    }
    out
}

impl Face {
    /// The user did this: the dialog is told to take it.
    fn tell(&mut self, kind: u32, index: usize, text: String) {
        self.seq = self.seq.wrapping_add(1);
        // Typing: only the last of it matters.
        if self.doing.back().is_some_and(|d| d.kind == kind && kind == picker::NAME) { self.doing.pop_back(); }
        self.doing.push_back(Doing { kind, seq: self.seq, index: index as u32, text });
        crate::nt::user::post_to(self.tid, self.hwnd, picker::MESSAGE, 0, 0);
    }
}

/// Something may have changed in the window with `fm`: tell its dialog. A
/// new selection goes in the name box.
pub fn note(hwnd: u64, fm: &mut FileManagerState) {
    let mut faces = FACES.lock();
    let Some(f) = faces.iter_mut().find(|f| f.hwnd == hwnd && f.window == fm.window_id) else { return };
    let Some(pick) = fm.pick.as_ref() else { return };
    let (folders, multi) = (pick.folders, pick.multi);
    // One is chosen unless the program takes more.
    let mut selected = chosen(fm, folders);
    if !multi && selected.len() > 1 {
        let one = fm.selected.filter(|&i| fm.is_selected(i));
        fm.multi_selected.clear();
        fm.selected = one;
        selected = chosen(fm, folders);
    }
    if !fm.in_bin() && fm.cwd != f.seen.folder {
        f.seen.folder = fm.cwd.clone();
        // (The list there has nothing selected.)
        f.seen.selected.clear();
        f.tell(picker::FOLDER, 0, file_prefs::windows_path(&fm.cwd));
    }
    let Some(pick) = fm.pick.as_mut() else { return };
    if pick.filter != f.seen.filter {
        f.seen.filter = pick.filter;
        f.tell(picker::TYPE, pick.filter, String::new());
    }
    if selected != f.seen.selected {
        if !selected.is_empty() {
            let text = if selected.len() == 1 { selected[0].clone() } else { quoted(&selected) };
            pick.name = NameEdit::for_anything(&text);
            f.seen.name = text;
            f.tell(picker::SELECT, 0, quoted(&selected));
        }
        f.seen.selected = selected;
    }
    let name = pick.name.text();
    if name != f.seen.name {
        f.seen.name = name.clone();
        f.tell(picker::NAME, 0, name);
    }
}

/// The answer, from the window with `fm`.
pub fn answer(hwnd: u64, fm: &mut FileManagerState, did: Did) {
    if did == Did::Ok && (busy(hwnd) || fm.in_bin()) { return; }
    note(hwnd, fm);
    let mut faces = FACES.lock();
    let Some(f) = faces.iter_mut().find(|f| f.hwnd == hwnd) else { return };
    match did {
        Did::Ok => f.tell(picker::OK, 0, fm.pick.as_ref().map_or(String::new(), |k| k.name.text())),
        Did::Cancel => f.tell(picker::CANCEL, 0, String::new()),
    }
}

/// The dialog is asking something: no answer is taken until that's done.
pub fn busy(hwnd: u64) -> bool {
    FACES.lock().iter().any(|f| f.hwnd == hwnd && f.busy)
}

/// What's on the button that chooses, and before the name.
pub fn labels(hwnd: u64) -> (String, String) {
    FACES.lock().iter().find(|f| f.hwnd == hwnd).map_or((String::new(), String::new()), |f| (f.ok.clone(), f.label.clone()))
}
