//! IFileOpenDialog and IFileSaveDialog, which programs since Vista ask for by
//! CoCreateInstance: the same dialog GetOpenFileName shows (lib.rs), set up
//! and answered through COM.
//!
//! The folder last used is kept for the process only, one for each
//! SetClientGuid. Adding places and controls of the program's own
//! (IFileDialogCustomize), property editing and item filters aren't here.

use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::com::*;
use crate::dllrt::Lock;
use crate::{wstr, z, FileDialog, Hwnd};

const CLSID_OPEN: Guid = Guid(0xDC1C5A9C, 0xE88A, 0x4DDE, [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7]);
const CLSID_SAVE: Guid = Guid(0xC0B4E2F3, 0xBA21, 0x4773, [0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B]);
const IID_CLASS_FACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_MODAL: Guid = Guid(0xB4DB1657, 0x70D7, 0x485E, [0x8E, 0x3E, 0x6F, 0xCB, 0x5A, 0x5C, 0x18, 0x02]);
const IID_DIALOG: Guid = Guid(0x42F85136, 0xDB7E, 0x439C, [0x85, 0xF1, 0xE4, 0x07, 0x5D, 0x13, 0x5F, 0xC8]);
const IID_OPEN: Guid = Guid(0xD57C7288, 0xD4AD, 0x4768, [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60]);
const IID_SAVE: Guid = Guid(0x84BCCD23, 0x5FDE, 0x4CDB, [0xAE, 0xA4, 0xAF, 0x64, 0xB8, 0x3D, 0x78, 0xAB]);
const IID_ITEM: Guid = Guid(0x43826D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);

const S_FALSE: HResult = 1;
const E_UNEXPECTED: HResult = 0x8000_FFFFu32 as i32;
const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HResult = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HResult = 0x8004_0110u32 as i32;
/// HRESULT_FROM_WIN32(ERROR_CANCELLED)
const CANCELLED: HResult = 0x8007_04C7u32 as i32;

const FOS_OVERWRITEPROMPT: u32 = 0x2;
const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_ALLOWMULTISELECT: u32 = 0x200;
const FOS_PATHMUSTEXIST: u32 = 0x800;
const FOS_FILEMUSTEXIST: u32 = 0x1000;
const FOS_NOREADONLYRETURN: u32 = 0x8000;

const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilShellItem(path: *const u16, iid: *const Guid, out: *mut *mut ()) -> HResult;
    fn VeilShellItems(n: u32, paths: *const *const u16, out: *mut *mut ()) -> HResult;
}
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemAlloc(size: usize) -> *mut u8;
    fn CoTaskMemFree(p: *mut u8);
}

// -----| the classes |-----

static FACTORY: Kind = Kind::of::<bool, 5>(&[IID_CLASS_FACTORY], &FACTORY_V);
static FACTORY_V: Vtbl<5> = vtbl!(create_instance, lock_server);

unsafe fn answer<T>(made: *mut Obj<T>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe {
        let hr = query(made as *mut Head, iid, out);
        release(made as *mut Head);
        hr
    }
}

unsafe extern "system" fn create_instance(this: *mut Obj<bool>, outer: usize, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = null_mut() };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    unsafe {
        let save = (*this).body;
        answer(new(if save { &SAVE } else { &OPEN }, Lock::new(State::new(save))), iid, out)
    }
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
        let save = match *clsid {
            CLSID_OPEN => false,
            CLSID_SAVE => true,
            _ => return CLASS_E_CLASSNOTAVAILABLE,
        };
        answer(new(&FACTORY, save), iid, out)
    }
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HResult {
    S_FALSE
}

// -----| the dialog object |-----

type Text = Vec<u16>;

pub struct State {
    save: bool,
    options: u32,
    /// (description, patterns), and the chosen one from 1.
    types: Vec<(Text, Text)>,
    index: u32,
    title: Text,
    ok: Text,
    label: Text,
    ext: Text,
    /// Where it opens: SetFolder's, else the last used, else SetDefaultFolder's.
    folder: Text,
    default_folder: Text,
    id: Guid,
    name: Text,
    results: Vec<Text>,
    /// What's selected in the list while it's shown.
    selected: Vec<Text>,
    /// The dialog's window while it's shown.
    window: Hwnd,
    /// What Close was called with.
    closed: Option<HResult>,
    /// IFileDialogEvents, by their cookies.
    events: Vec<(u32, Held)>,
    next_cookie: u32,
}

impl State {
    fn new(save: bool) -> State {
        State {
            save,
            options: FOS_PATHMUSTEXIST | if save { FOS_OVERWRITEPROMPT | FOS_NOREADONLYRETURN } else { FOS_FILEMUSTEXIST },
            types: Vec::new(),
            index: 1,
            title: Vec::new(),
            ok: Vec::new(),
            label: Vec::new(),
            ext: Vec::new(),
            folder: Vec::new(),
            default_folder: Vec::new(),
            id: Guid(0, 0, 0, [0; 8]),
            name: Vec::new(),
            results: Vec::new(),
            selected: Vec::new(),
            window: 0,
            closed: None,
            events: Vec::new(),
            next_cookie: 1,
        }
    }
}

pub type Dialog = Obj<Lock<State>>;
type This = *mut Dialog;

static OPEN: Kind = Kind::of::<Lock<State>, 29>(&[IID_MODAL, IID_DIALOG, IID_OPEN], &OPEN_V);
static SAVE: Kind = Kind::of::<Lock<State>, 32>(&[IID_MODAL, IID_DIALOG, IID_SAVE], &SAVE_V);

macro_rules! file_dialog_vtbl {
    ($($more:expr),*) => {
        vtbl!(
            show, set_types, set_type_index, get_type_index, advise, unadvise, set_options, get_options, set_default_folder,
            set_folder, get_folder, get_selection, set_name, get_name, set_title, set_ok, set_label, get_result,
            missing!("IFileDialog::AddPlace"), set_extension, close, set_guid, clear_data, missing!("IFileDialog::SetFilter"),
            $($more),*
        )
    };
}
static OPEN_V: Vtbl<29> = file_dialog_vtbl!(get_results, get_selected);
static SAVE_V: Vtbl<32> = file_dialog_vtbl!(
    set_save_as,
    missing!("IFileSaveDialog::SetProperties"),
    missing!("IFileSaveDialog::SetCollectedProperties"),
    missing!("IFileSaveDialog::GetProperties"),
    missing!("IFileSaveDialog::ApplyProperties")
);

/// Does something with the dialog's settings.
unsafe fn with<R>(this: This, f: impl FnOnce(&mut State) -> R) -> R {
    let lock = unsafe { &(*this).body };
    f(&mut lock.lock())
}

/// Shows it, until it's answered, cancelled or closed.
unsafe extern "system" fn show(this: This, owner: Hwnd) -> HResult {
    let made = unsafe {
        with(this, |s| {
            if s.window != 0 {
                return None;
            }
            s.results.clear();
            s.closed = None;
            let last = crate::last_folder(&s.id);
            let folder = [&s.folder, &last, &s.default_folder].into_iter().find(|f| !f.is_empty()).cloned();
            // A name with a folder says where, too.
            let at = crate::name_start(&s.name);
            Some(FileDialog {
                save: s.save,
                owner,
                title: s.title.clone(),
                ok: s.ok.clone(),
                label: s.label.clone(),
                filters: s.types.clone(),
                filter_index: s.index as usize,
                flags: s.options,
                folders: s.options & FOS_PICKFOLDERS != 0,
                multi: !s.save && s.options & FOS_ALLOWMULTISELECT != 0,
                def_ext: s.ext.clone(),
                folder: crate::full_path(&if at > 0 { s.name[..at].to_vec() } else { folder.unwrap_or_else(crate::current_folder) }),
                initial_name: s.name[at..].to_vec(),
                results: Vec::new(),
                com: this,
                face: false,
                face_seq: 0,
            })
        })
    };
    let Some(mut fd) = made else { return E_UNEXPECTED };
    // The program may let go of it in a handler.
    unsafe { add_ref(this as *mut Head) };
    let done = crate::run_file_dialog(&mut fd);
    let hr = unsafe {
        with(this, |s| {
            s.window = 0;
            s.index = fd.filter_index as u32;
            match s.closed.take() {
                Some(hr) => hr,
                None if done => {
                    crate::set_last_folder(&s.id, &fd.folder);
                    s.results = fd.results;
                    S_OK
                }
                None => CANCELLED,
            }
        })
    };
    unsafe { release(this as *mut Head) };
    hr
}

// -----| what the shown dialog tells its object |-----

pub enum Event {
    Ok,
    /// Going into this folder; refused if not S_OK.
    Changing(Text),
    Changed,
    Selection,
    Type,
}

/// Bring the object up to date with what's on show, then tell the program's
/// handlers. False if one refused.
pub unsafe fn event(fd: &FileDialog, window: Hwnd, name: Text, selected: Vec<Text>, what: Event) -> bool {
    let this = fd.com;
    if this.is_null() {
        return true;
    }
    let events = unsafe {
        with(this, |s| {
            s.window = window;
            s.folder = fd.folder.clone();
            s.index = fd.filter_index as u32;
            s.name = name;
            s.selected = selected;
            if let Event::Ok = what {
                s.results = fd.results.clone();
            }
            s.events.iter().map(|e| e.1.clone()).collect::<Vec<Held>>()
        })
    };
    type Told = unsafe extern "system" fn(*mut (), This) -> HResult;
    type Asked = unsafe extern "system" fn(*mut (), This, *mut ()) -> HResult;
    for e in events {
        let hr = unsafe {
            match &what {
                Event::Ok => method::<Told>(e.0, 3)(e.0, this),
                Event::Changing(to) => {
                    let mut item = null_mut();
                    if VeilShellItem(z(to).as_ptr(), &IID_ITEM, &mut item) < 0 {
                        continue;
                    }
                    let hr = method::<Asked>(e.0, 4)(e.0, this, item);
                    drop_item(item);
                    if hr == E_NOTIMPL { S_OK } else { hr }
                }
                Event::Changed => method::<Told>(e.0, 5)(e.0, this),
                Event::Selection => method::<Told>(e.0, 6)(e.0, this),
                Event::Type => method::<Told>(e.0, 8)(e.0, this),
            }
        };
        let may_refuse = matches!(what, Event::Ok | Event::Changing(_));
        if may_refuse && hr != S_OK && !(hr == E_NOTIMPL && matches!(what, Event::Ok)) {
            return false;
        }
    }
    true
}

unsafe fn drop_item(p: *mut ()) {
    unsafe { method::<unsafe extern "system" fn(*mut ()) -> u32>(p, 2)(p) };
}

// -----| settings |-----

unsafe extern "system" fn set_types(this: This, n: u32, types: *const [*const u16; 2]) -> HResult {
    if types.is_null() || n == 0 {
        return E_INVALIDARG;
    }
    let list = unsafe { core::slice::from_raw_parts(types, n as usize) };
    let list: Vec<(Text, Text)> = list.iter().map(|t| unsafe { (wstr(t[0]), wstr(t[1])) }).collect();
    unsafe {
        with(this, |s| {
            // Once only, as Windows.
            if !s.types.is_empty() {
                return E_UNEXPECTED;
            }
            s.types = list;
            S_OK
        })
    }
}
unsafe extern "system" fn set_type_index(this: This, i: u32) -> HResult {
    unsafe {
        with(this, |s| {
            if s.window != 0 {
                return E_UNEXPECTED;
            }
            s.index = i.clamp(1, s.types.len().max(1) as u32);
            S_OK
        })
    }
}
unsafe extern "system" fn get_type_index(this: This, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = with(this, |s| s.index) };
    S_OK
}
unsafe extern "system" fn advise(this: This, events: *mut (), cookie: *mut u32) -> HResult {
    if events.is_null() || cookie.is_null() {
        return E_POINTER;
    }
    unsafe {
        let held = Held::new(events);
        *cookie = with(this, |s| {
            let c = s.next_cookie;
            s.next_cookie += 1;
            s.events.push((c, held));
            c
        });
    }
    S_OK
}
unsafe extern "system" fn unadvise(this: This, cookie: u32) -> HResult {
    let gone = unsafe { with(this, |s| s.events.iter().position(|e| e.0 == cookie).map(|i| s.events.remove(i))) };
    if gone.is_some() { S_OK } else { E_INVALIDARG }
}
unsafe extern "system" fn set_options(this: This, options: u32) -> HResult {
    unsafe { with(this, |s| s.options = options) };
    S_OK
}
unsafe extern "system" fn get_options(this: This, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = with(this, |s| s.options) };
    S_OK
}

/// A shell item's path.
unsafe fn path_of(item: *mut ()) -> Result<Text, HResult> {
    type Name = unsafe extern "system" fn(*mut (), u32, *mut *mut u16) -> HResult;
    if item.is_null() {
        return Err(E_POINTER);
    }
    let mut p = null_mut();
    unsafe {
        let hr = method::<Name>(item, 5)(item, SIGDN_FILESYSPATH, &mut p);
        if hr < 0 {
            return Err(hr);
        }
        let s = wstr(p);
        CoTaskMemFree(p as *mut u8);
        Ok(s)
    }
}
unsafe extern "system" fn set_default_folder(this: This, item: *mut ()) -> HResult {
    match unsafe { path_of(item) } {
        Ok(p) => unsafe {
            with(this, |s| s.default_folder = p);
            S_OK
        },
        Err(hr) => hr,
    }
}
unsafe extern "system" fn set_folder(this: This, item: *mut ()) -> HResult {
    match unsafe { path_of(item) } {
        Ok(p) => {
            let window = unsafe {
                with(this, |s| {
                    s.folder = p.clone();
                    s.window
                })
            };
            if window != 0 {
                crate::go_to(window, p);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `*out` is a path's shell item.
unsafe fn item_out(path: Option<Text>, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        match path {
            Some(p) => VeilShellItem(z(&p).as_ptr(), &IID_ITEM, out as *mut *mut ()),
            None => E_UNEXPECTED,
        }
    }
}
unsafe extern "system" fn get_folder(this: This, out: *mut *mut Head) -> HResult {
    let p = unsafe {
        with(this, |s| {
            let last = crate::last_folder(&s.id);
            let p = [&s.folder, &last, &s.default_folder].into_iter().find(|f| !f.is_empty()).cloned();
            p
        })
    };
    unsafe { item_out(Some(p.unwrap_or_else(crate::current_folder)), out) }
}
unsafe extern "system" fn get_selection(this: This, out: *mut *mut Head) -> HResult {
    let p = unsafe { with(this, |s| s.selected.first().cloned()) };
    match p {
        None if !out.is_null() => {
            unsafe { *out = null_mut() };
            E_FAIL
        }
        p => unsafe { item_out(p, out) },
    }
}

unsafe fn set(this: This, text: *const u16, f: impl FnOnce(&mut State, Text)) -> HResult {
    if text.is_null() {
        return E_INVALIDARG;
    }
    let t = unsafe { wstr(text) };
    unsafe { with(this, |s| f(s, t)) };
    S_OK
}
unsafe extern "system" fn set_name(this: This, text: *const u16) -> HResult {
    unsafe {
        let hr = set(this, text, |s, t| s.name = t);
        let window = with(this, |s| s.window);
        if hr == S_OK && window != 0 {
            crate::set_text(window, crate::ID_NAME, &wstr(text));
            crate::face::changed(window);
        }
        hr
    }
}
unsafe extern "system" fn get_name(this: This, out: *mut *mut u16) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        let window = with(this, |s| s.window);
        let s = if window != 0 { crate::dlg_text(window, crate::ID_NAME) } else { with(this, |s| s.name.clone()) };
        if s.is_empty() {
            return E_FAIL;
        }
        let p = CoTaskMemAlloc((s.len() + 1) * 2) as *mut u16;
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        core::ptr::copy_nonoverlapping(z(&s).as_ptr(), p, s.len() + 1);
        *out = p;
    }
    S_OK
}
unsafe extern "system" fn set_title(this: This, text: *const u16) -> HResult {
    unsafe { set(this, text, |s, t| s.title = t) }
}
unsafe extern "system" fn set_ok(this: This, text: *const u16) -> HResult {
    unsafe { set(this, text, |s, t| s.ok = t) }
}
unsafe extern "system" fn set_label(this: This, text: *const u16) -> HResult {
    unsafe { set(this, text, |s, t| s.label = t) }
}
unsafe extern "system" fn set_extension(this: This, text: *const u16) -> HResult {
    unsafe {
        let hr = set(this, text, |s, t| s.ext = t);
        let window = with(this, |s| s.window);
        if hr == S_OK && window != 0 {
            crate::set_extension(window, wstr(text));
        }
        hr
    }
}
/// Ends a dialog that's shown; Show returns `hr`.
unsafe extern "system" fn close(this: This, hr: HResult) -> HResult {
    let window = unsafe {
        with(this, |s| {
            if s.window != 0 {
                s.closed = Some(hr);
            }
            s.window
        })
    };
    if window == 0 {
        return E_UNEXPECTED;
    }
    unsafe { crate::EndDialog(window, 0) };
    S_OK
}
unsafe extern "system" fn set_guid(this: This, id: *const Guid) -> HResult {
    if id.is_null() {
        return E_POINTER;
    }
    let id = unsafe { *id };
    unsafe { with(this, |s| s.id = id) };
    S_OK
}
unsafe extern "system" fn clear_data(this: This) -> HResult {
    let id = unsafe { with(this, |s| s.id) };
    crate::set_last_folder(&id, &[]);
    S_OK
}

// -----| answers |-----

unsafe extern "system" fn get_result(this: This, out: *mut *mut Head) -> HResult {
    // One only: with several, GetResults.
    let p = unsafe { with(this, |s| if s.results.len() == 1 { Some(s.results[0].clone()) } else { None }) };
    unsafe { item_out(p, out) }
}

unsafe fn items_out(list: Vec<Text>, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        if list.is_empty() {
            return E_UNEXPECTED;
        }
        let list: Vec<Text> = list.iter().map(|p| z(p)).collect();
        let paths: Vec<*const u16> = list.iter().map(|p| p.as_ptr()).collect();
        VeilShellItems(paths.len() as u32, paths.as_ptr(), out as *mut *mut ())
    }
}
unsafe extern "system" fn get_results(this: This, out: *mut *mut Head) -> HResult {
    unsafe { items_out(with(this, |s| s.results.clone()), out) }
}
unsafe extern "system" fn get_selected(this: This, out: *mut *mut Head) -> HResult {
    unsafe { items_out(with(this, |s| s.selected.clone()), out) }
}
/// Save over this one: its folder and its name to begin with.
unsafe extern "system" fn set_save_as(this: This, item: *mut ()) -> HResult {
    match unsafe { path_of(item) } {
        Ok(p) => unsafe {
            with(this, |s| {
                s.folder = Vec::new();
                s.name = p;
            });
            S_OK
        },
        Err(hr) => hr,
    }
}
