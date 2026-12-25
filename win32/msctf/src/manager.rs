//! ITfThreadMgr: a thread's clients, its documents and which has the focus.

use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::com::*;
use crate::document::{self, Doc};
use crate::dllrt::Lock;
use crate::shared::*;
use crate::{Bool, Hwnd, E_UNEXPECTED, S_FALSE};

const IID_THREAD_MGR: Guid = Guid(0xAA80E801, 0x2021, 0x11D2, [0x93, 0xE0, 0x00, 0x60, 0xB0, 0x67, 0xB8, 0x6E]);
const IID_KEY_TRACE_SINK: Guid = Guid(0x1CD4C13B, 0x1C36, 0x4191, [0xA7, 0x0A, 0x7F, 0x3E, 0x61, 0x1F, 0x36, 0x7D]);

/// A thread's manager, made when it's first asked for and gone with its last
/// reference. Documents hold it; it only knows them.
pub struct Mgr {
    tid: u32,
    active: AtomicU32,
    focus: Lock<Focus>,
    compartments: Compartments,
    sinks: Sinks,
    source: Side,
    compartment_mgr: Side,
}

struct Focus {
    /// The document that has it.
    doc: *mut Obj<Doc>,
    /// Did it come with a window, rather than by SetFocus?
    brought: bool,
    /// The window that had the keyboard then.
    window: Hwnd,
    /// The windows that bring a document with them (AssociateFocus).
    windows: Vec<(Hwnd, *mut Obj<Doc>)>,
}

impl Focus {
    fn of(&self, window: Hwnd) -> *mut Obj<Doc> {
        self.windows.iter().find(|w| w.0 == window).map_or(null_mut(), |w| w.1)
    }

    /// The document with the focus now: a window that has come to have the
    /// keyboard brings its own, and one brought goes with its window.
    fn now(&mut self) -> *mut Obj<Doc> {
        let window = unsafe { crate::GetFocus() };
        if window != self.window {
            self.window = window;
            let doc = self.of(window);
            if !doc.is_null() || self.brought {
                self.doc = doc;
                self.brought = !doc.is_null();
            }
        }
        self.doc
    }
}

/// Each thread's manager.
static ALL: Lock<Vec<(u32, Known)>> = Lock::new(Vec::new());
struct Known(*mut Obj<Mgr>);
unsafe impl Send for Known {}

static MGR: Kind = Kind::of::<Mgr, 14>(&[IID_THREAD_MGR], &MGR_V);
static MGR_V: Vtbl<14> = Vtbl([
    mgr_query as *const (),
    add_ref as *const (),
    release as *const (),
    activate as *const (),
    deactivate as *const (),
    create_document as *const (),
    missing!("ITfThreadMgr::EnumDocumentMgrs"),
    get_focus as *const (),
    set_focus as *const (),
    associate_focus as *const (),
    is_thread_focus as *const (),
    missing!("ITfThreadMgr::GetFunctionProvider"),
    missing!("ITfThreadMgr::EnumFunctionProviders"),
    missing!("ITfThreadMgr::GetGlobalCompartment"),
]);
static SOURCE_V: Vtbl<5> = side_vtbl!(advise, unadvise);
static COMPARTMENT_MGR_V: Vtbl<6> = compartment_mgr::<Mgr>();

impl Keeps for Mgr {
    fn compartments(&self) -> &Compartments {
        &self.compartments
    }
}

impl Drop for Mgr {
    fn drop(&mut self) {
        ALL.lock().retain(|m| m.0 != self.tid);
    }
}

/// The calling thread's manager if it has one, with a reference for the caller.
pub fn existing() -> *mut Head {
    let tid = unsafe { crate::GetCurrentThreadId() };
    let all = ALL.lock();
    match all.iter().find(|m| m.0 == tid) {
        Some((_, m)) => {
            unsafe { add_ref(m.0 as *mut Head) };
            m.0 as *mut Head
        }
        None => null_mut(),
    }
}

/// The calling thread's manager, with a reference for the caller.
pub fn of_thread() -> *mut Head {
    let there = existing();
    if !there.is_null() {
        return there;
    }
    let tid = unsafe { crate::GetCurrentThreadId() };
    let m = new(
        &MGR,
        Mgr {
            tid,
            active: AtomicU32::new(0),
            focus: Lock::new(Focus { doc: null_mut(), brought: false, window: 0, windows: Vec::new() }),
            compartments: Compartments::new(),
            sinks: Sinks::new(),
            source: Side::new(&SOURCE_V),
            compartment_mgr: Side::new(&COMPARTMENT_MGR_V),
        },
    );
    unsafe {
        (*m).body.source.of(m as *mut Head);
        (*m).body.compartment_mgr.of(m as *mut Head);
    }
    ALL.lock().push((tid, Known(m)));
    m as *mut Head
}

/// A document is going: nothing has it as its focus any more.
pub unsafe fn forget(m: *mut Obj<Mgr>, doc: *mut Obj<Doc>) {
    let mut f = unsafe { &(*m).body }.focus.lock();
    if f.doc == doc {
        f.doc = null_mut();
        f.brought = false;
    }
    f.windows.retain(|w| w.1 != doc);
}

unsafe extern "system" fn mgr_query(this: *mut Obj<Mgr>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe { query_with(this as *mut Head, iid, out, &[(IID_SOURCE, &(*this).body.source), (IID_COMPARTMENT_MGR, &(*this).body.compartment_mgr)]) }
}

/// A new client of the thread's manager.
unsafe extern "system" fn activate(this: *mut Obj<Mgr>, client: *mut u32) -> HResult {
    static CLIENTS: AtomicU32 = AtomicU32::new(1);
    if client.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        (*this).body.active.fetch_add(1, Ordering::Relaxed);
        *client = CLIENTS.fetch_add(1, Ordering::Relaxed);
    }
    S_OK
}

unsafe extern "system" fn deactivate(this: *mut Obj<Mgr>) -> HResult {
    let m = unsafe { &(*this).body };
    match m.active.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)) {
        Err(_) => E_UNEXPECTED,
        Ok(was) => {
            // The last one: nothing has the focus.
            if was == 1 {
                let mut f = m.focus.lock();
                f.doc = null_mut();
                f.brought = false;
                f.windows.clear();
            }
            S_OK
        }
    }
}

unsafe extern "system" fn create_document(this: *mut Obj<Mgr>, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = document::document(this) };
    S_OK
}

/// The document with the focus. S_FALSE when there's none.
unsafe extern "system" fn get_focus(this: *mut Obj<Mgr>, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        // The lock is held until the document has its reference.
        let mut f = (*this).body.focus.lock();
        let doc = f.now();
        *out = doc as *mut Head;
        if doc.is_null() {
            return S_FALSE;
        }
        add_ref(doc as *mut Head);
    }
    S_OK
}

unsafe extern "system" fn set_focus(this: *mut Obj<Mgr>, doc: *mut Obj<Doc>) -> HResult {
    unsafe {
        if !doc.is_null() && !document::ours(doc) {
            return E_INVALIDARG;
        }
        let mut f = (*this).body.focus.lock();
        f.now();
        f.doc = doc;
        f.brought = false;
    }
    S_OK
}

/// When `window` has the keyboard, `doc` has the focus; none, to undo that.
/// `*before` is what it had, with a reference.
unsafe extern "system" fn associate_focus(this: *mut Obj<Mgr>, window: Hwnd, doc: *mut Obj<Doc>, before: *mut *mut Head) -> HResult {
    if before.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *before = null_mut();
        if window == 0 || !doc.is_null() && !document::ours(doc) {
            return E_INVALIDARG;
        }
        let mut f = (*this).body.focus.lock();
        if let Some(i) = f.windows.iter().position(|w| w.0 == window) {
            let old = f.windows.swap_remove(i).1 as *mut Head;
            add_ref(old);
            *before = old;
        }
        if !doc.is_null() {
            f.windows.push((window, doc));
        }
        // At once, if it has it now.
        f.now();
        if f.window == window {
            f.doc = doc;
            f.brought = !doc.is_null();
        }
    }
    S_OK
}

unsafe extern "system" fn is_thread_focus(this: *mut Obj<Mgr>, out: *mut Bool) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let front = crate::GetForegroundWindow();
        *out = (front != 0 && crate::GetWindowThreadProcessId(front, null_mut()) == (*this).body.tid) as Bool;
    }
    S_OK
}

unsafe extern "system" fn advise(this: *mut Side, iid: *const Guid, sink: *mut (), cookie: *mut u32) -> HResult {
    let hr = unsafe { whole::<Mgr>(this).sinks.advise(&[IID_KEY_TRACE_SINK], iid, sink, cookie) };
    if hr >= 0 {
        listen();
    }
    hr
}
unsafe extern "system" fn unadvise(this: *mut Side, cookie: u32) -> HResult {
    unsafe { whole::<Mgr>(this).sinks.unadvise(cookie) }
}

// -----| keys |-----

/// From now on user32 says which keys a thread took from its queue.
pub fn listen() {
    static LISTENING: AtomicBool = AtomicBool::new(false);
    if !LISTENING.swap(true, Ordering::Relaxed) {
        // user32 keeps the address, so this DLL stays.
        let name: Vec<u16> = "msctf.dll\0".encode_utf16().collect();
        unsafe {
            crate::LoadLibraryW(name.as_ptr());
            crate::VeilTextKeys(key);
        }
    }
}

/// A key message was taken from the calling thread's queue.
unsafe extern "system" fn key(message: u32, wp: u64, lp: i64) {
    const WM_KEYDOWN: u32 = 0x100;
    const WM_KEYUP: u32 = 0x101;
    crate::profiles::language_now();
    let at = match message {
        WM_KEYDOWN => 3,
        WM_KEYUP => 4,
        _ => return,
    };
    let m = existing();
    if m.is_null() {
        return;
    }
    unsafe {
        for sink in (*(m as *mut Obj<Mgr>)).body.sinks.of(&IID_KEY_TRACE_SINK) {
            let on_key: unsafe extern "system" fn(*mut (), u64, i64) -> HResult = method(sink.0, at);
            on_key(sink.0, wp, lp);
        }
        release(m);
    }
}
