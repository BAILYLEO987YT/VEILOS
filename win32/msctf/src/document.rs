//! ITfDocumentMgr and ITfContext: a document and its (at most two) contexts,
//! each over the text store a program gave.

use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::*;
use crate::dllrt::Lock;
use crate::manager::{self, Mgr};
use crate::shared::*;
use crate::{Bool, E_UNEXPECTED, S_FALSE};

const TF_E_STACKFULL: HResult = 0x8004_0501u32 as i32;
const TF_POPF_ALL: u32 = 1;

const IID_DOCUMENT_MGR: Guid = Guid(0xAA80E7F4, 0x2021, 0x11D2, [0x93, 0xE0, 0x00, 0x60, 0xB0, 0x67, 0xB8, 0x6E]);
const IID_CONTEXT: Guid = Guid(0xAA80E7FD, 0x2021, 0x11D2, [0x93, 0xE0, 0x00, 0x60, 0xB0, 0x67, 0xB8, 0x6E]);
const IID_CONTEXT_COMPOSITION: Guid = Guid(0xD40C8AAE, 0xAC92, 0x4FC7, [0x9A, 0x11, 0x0E, 0xE0, 0xE2, 0x3A, 0xA3, 0x9B]);
const IID_COMPOSITION_SERVICES: Guid = Guid(0x86462810, 0x593B, 0x4916, [0x97, 0x64, 0x19, 0xC0, 0x8E, 0x9C, 0xE1, 0x10]);
const IID_ENUM_COMPOSITIONS: Guid = Guid(0x5EFD22BA, 0x7838, 0x46CB, [0x88, 0xE2, 0xCA, 0xDB, 0x14, 0x12, 0x4F, 0x8F]);
const IID_TEXT_EDIT_SINK: Guid = Guid(0x8127D409, 0xCCD3, 0x4683, [0x96, 0x7A, 0xB4, 0x3D, 0x5B, 0x48, 0x2B, 0xF7]);
const IID_TEXT_STORE: Guid = Guid(0x28888FE3, 0xC2A0, 0x483A, [0xA3, 0xEA, 0x8C, 0xB1, 0xCE, 0x51, 0xFF, 0x3D]);
const IID_TEXT_STORE_SINK: Guid = Guid(0x22D44C94, 0xA419, 0x4542, [0xA2, 0x72, 0xAE, 0x26, 0x09, 0x3E, 0xCE, 0xCF]);

// -----| a document |-----

pub struct Doc {
    mgr: *mut Obj<Mgr>,
    /// Itself, for the contexts and the manager to know it by.
    me: *mut Obj<Doc>,
    /// Base first, each with a reference.
    stack: Lock<Vec<*mut Obj<Context>>>,
    compartments: Compartments,
    compartment_mgr: Side,
}

static DOC: Kind = Kind::of::<Doc, 9>(&[IID_DOCUMENT_MGR], &DOC_V);
static DOC_V: Vtbl<9> = Vtbl([
    doc_query as *const (),
    add_ref as *const (),
    release as *const (),
    create_context as *const (),
    push as *const (),
    pop as *const (),
    get_top as *const (),
    get_base as *const (),
    missing!("ITfDocumentMgr::EnumContexts"),
]);
static DOC_COMPARTMENT_MGR_V: Vtbl<6> = compartment_mgr::<Doc>();

impl Keeps for Doc {
    fn compartments(&self) -> &Compartments {
        &self.compartments
    }
}

pub unsafe fn document(mgr: *mut Obj<Mgr>) -> *mut Head {
    unsafe {
        add_ref(mgr as *mut Head);
        let d = new(&DOC, Doc { mgr, me: null_mut(), stack: Lock::new(Vec::new()), compartments: Compartments::new(), compartment_mgr: Side::new(&DOC_COMPARTMENT_MGR_V) });
        (*d).body.me = d;
        (*d).body.compartment_mgr.of(d as *mut Head);
        d as *mut Head
    }
}

pub unsafe fn ours(doc: *mut Obj<Doc>) -> bool {
    unsafe { is(doc as *const (), &DOC) }
}

impl Drop for Doc {
    fn drop(&mut self) {
        let all = core::mem::take(&mut *self.stack.lock());
        unsafe {
            for c in all.into_iter().rev() {
                leave(c);
            }
            manager::forget(self.mgr, self.me);
            release(self.mgr as *mut Head);
        }
    }
}

unsafe extern "system" fn doc_query(this: *mut Obj<Doc>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe { query_with(this as *mut Head, iid, out, &[(IID_COMPARTMENT_MGR, &(*this).body.compartment_mgr)]) }
}

/// A context over `store`, a program's ITextStoreACP (or one without text,
/// if it has none). It's used once it's pushed.
unsafe extern "system" fn create_context(_this: *mut Obj<Doc>, _client: u32, flags: u32, store: *mut (), out: *mut *mut Head, cookie: *mut u32) -> HResult {
    static COOKIES: AtomicU32 = AtomicU32::new(1);
    if out.is_null() || cookie.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *out = null_mut();
        *cookie = u32::MAX;
        if flags != 0 {
            return E_INVALIDARG;
        }
        let text = ask(store, &IID_TEXT_STORE);
        if !store.is_null() && text.is_none() {
            say(b"[msctf] a context over something that isn't an ITextStoreACP has no text\n\0");
        }
        *out = context(text) as *mut Head;
        *cookie = COOKIES.fetch_add(1, Ordering::Relaxed);
    }
    S_OK
}

unsafe extern "system" fn push(this: *mut Obj<Doc>, c: *mut Obj<Context>) -> HResult {
    unsafe {
        if !is(c as *const (), &CONTEXT) {
            return E_INVALIDARG;
        }
        {
            let mut stack = (*this).body.stack.lock();
            if stack.len() == 2 {
                return TF_E_STACKFULL;
            }
            let mut on = (*c).body.on.lock();
            if !on.is_null() {
                return E_UNEXPECTED; // on a document already
            }
            *on = this;
            add_ref(c as *mut Head);
            stack.push(c);
        }
        // The store hears where to say what changes.
        if let Some(store) = &(*c).body.store {
            const TS_AS_ALL_SINKS: u32 = 0x1F;
            let advise: unsafe extern "system" fn(*mut (), *const Guid, *mut Head, u32) -> HResult = method(store.0, 3);
            let sink = new(&STORE_SINK, ()) as *mut Head;
            if advise(store.0, &IID_TEXT_STORE_SINK, sink, TS_AS_ALL_SINKS) >= 0 {
                let old = core::mem::replace(&mut *(*c).body.told.lock(), Some(Held(sink as *mut ())));
                drop(old);
            } else {
                say(b"[msctf] a text store refused its sink\n\0");
                release(sink);
            }
        }
    }
    S_OK
}

/// A context is off its document's stack, whose reference goes.
unsafe fn leave(c: *mut Obj<Context>) {
    unsafe {
        *(*c).body.on.lock() = null_mut();
        let told = (*c).body.told.lock().take();
        if let (Some(sink), Some(store)) = (told, &(*c).body.store) {
            let unadvise: unsafe extern "system" fn(*mut (), *mut ()) -> HResult = method(store.0, 4);
            unadvise(store.0, sink.0);
        }
        release(c as *mut Head);
    }
}

/// The top context goes, but not the base; or all of them do.
unsafe extern "system" fn pop(this: *mut Obj<Doc>, flags: u32) -> HResult {
    if flags & !TF_POPF_ALL != 0 {
        return E_INVALIDARG;
    }
    unsafe {
        let gone = {
            let mut stack = (*this).body.stack.lock();
            if flags == TF_POPF_ALL {
                core::mem::take(&mut *stack)
            } else if stack.len() == 2 {
                stack.split_off(1)
            } else {
                return E_FAIL;
            }
        };
        for c in gone.into_iter().rev() {
            leave(c);
        }
    }
    S_OK
}

unsafe fn give_context(c: Option<&*mut Obj<Context>>, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *out = c.map_or(null_mut(), |c| *c as *mut Head);
        if !(*out).is_null() {
            add_ref(*out);
        }
    }
    S_OK
}
unsafe extern "system" fn get_top(this: *mut Obj<Doc>, out: *mut *mut Head) -> HResult {
    unsafe { give_context((*this).body.stack.lock().last(), out) }
}
unsafe extern "system" fn get_base(this: *mut Obj<Doc>, out: *mut *mut Head) -> HResult {
    unsafe { give_context((*this).body.stack.lock().first(), out) }
}

// -----| a context |-----

pub struct Context {
    store: Option<Held>,
    /// The sink the store has, while the context is on a document.
    told: Lock<Option<Held>>,
    /// That document, which holds this.
    on: Lock<*mut Obj<Doc>>,
    compartments: Compartments,
    sinks: Sinks,
    source: Side,
    compartment_mgr: Side,
    compositions: Side,
}

static CONTEXT: Kind = Kind::of::<Context, 18>(&[IID_CONTEXT], &CONTEXT_V);
static CONTEXT_V: Vtbl<18> = Vtbl([
    context_query as *const (),
    add_ref as *const (),
    release as *const (),
    missing!("ITfContext::RequestEditSession"),
    in_write_session as *const (),
    missing!("ITfContext::GetSelection"),
    missing!("ITfContext::SetSelection"),
    missing!("ITfContext::GetStart"),
    missing!("ITfContext::GetEnd"),
    missing!("ITfContext::GetActiveView"),
    missing!("ITfContext::EnumViews"),
    get_status as *const (),
    missing!("ITfContext::GetProperty"),
    missing!("ITfContext::GetAppProperty"),
    missing!("ITfContext::TrackProperties"),
    missing!("ITfContext::EnumProperties"),
    get_document as *const (),
    missing!("ITfContext::CreateRangeBackup"),
]);
static CONTEXT_SOURCE_V: Vtbl<5> = side_vtbl!(context_advise, context_unadvise);
static CONTEXT_COMPARTMENT_MGR_V: Vtbl<6> = compartment_mgr::<Context>();
static COMPOSITIONS_V: Vtbl<8> = side_vtbl!(
    missing!("ITfContextComposition::StartComposition"),
    enum_compositions,
    find_composition,
    missing!("ITfContextComposition::TakeOwnership"),
    terminate_composition,
);

impl Keeps for Context {
    fn compartments(&self) -> &Compartments {
        &self.compartments
    }
}

fn context(store: Option<Held>) -> *mut Obj<Context> {
    let c = new(
        &CONTEXT,
        Context {
            store,
            told: Lock::new(None),
            on: Lock::new(null_mut()),
            compartments: Compartments::new(),
            sinks: Sinks::new(),
            source: Side::new(&CONTEXT_SOURCE_V),
            compartment_mgr: Side::new(&CONTEXT_COMPARTMENT_MGR_V),
            compositions: Side::new(&COMPOSITIONS_V),
        },
    );
    unsafe {
        let body = &mut (*c).body;
        body.source.of(c as *mut Head);
        body.compartment_mgr.of(c as *mut Head);
        body.compositions.of(c as *mut Head);
    }
    c
}

unsafe extern "system" fn context_query(this: *mut Obj<Context>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe {
        let c = &(*this).body;
        let sides = [(IID_SOURCE, &c.source), (IID_COMPARTMENT_MGR, &c.compartment_mgr), (IID_CONTEXT_COMPOSITION, &c.compositions), (IID_COMPOSITION_SERVICES, &c.compositions)];
        query_with(this as *mut Head, iid, out, &sides)
    }
}

/// There are no edit sessions, so none is writing.
unsafe extern "system" fn in_write_session(_this: *mut (), _client: u32, out: *mut Bool) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    S_OK
}

/// The store's own flags (TS_STATUS and TF_STATUS are laid out alike).
unsafe extern "system" fn get_status(this: *mut Obj<Context>, out: *mut [u32; 2]) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *out = [0; 2];
        match &(*this).body.store {
            Some(store) => method::<unsafe extern "system" fn(*mut (), *mut [u32; 2]) -> HResult>(store.0, 6)(store.0, out),
            None => S_OK,
        }
    }
}

/// S_FALSE when it's on none.
unsafe extern "system" fn get_document(this: *mut Obj<Context>, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let on = (*this).body.on.lock();
        *out = *on as *mut Head;
        if on.is_null() {
            return S_FALSE;
        }
        add_ref(*out);
    }
    S_OK
}

/// Edit sinks hear what text services change, and there are none that do.
unsafe extern "system" fn context_advise(this: *mut Side, iid: *const Guid, sink: *mut (), cookie: *mut u32) -> HResult {
    unsafe { whole::<Context>(this).sinks.advise(&[IID_TEXT_EDIT_SINK], iid, sink, cookie) }
}
unsafe extern "system" fn context_unadvise(this: *mut Side, cookie: u32) -> HResult {
    unsafe { whole::<Context>(this).sinks.unadvise(cookie) }
}

// -----| compositions: none |-----

static NO_COMPOSITIONS: Kind = Kind::of::<(), 7>(&[IID_ENUM_COMPOSITIONS], &NO_COMPOSITIONS_V);
static NO_COMPOSITIONS_V: Vtbl<7> = vtbl!(none_clone, none_next, none_reset, none_skip);

unsafe fn no_compositions(out: *mut *mut Obj<()>) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { give(out, &NO_COMPOSITIONS, ()) }
}
unsafe extern "system" fn none_clone(_this: *mut (), out: *mut *mut Obj<()>) -> HResult {
    unsafe { no_compositions(out) }
}
unsafe extern "system" fn none_next(_this: *mut (), n: u32, _out: *mut *mut (), got: *mut u32) -> HResult {
    if !got.is_null() {
        unsafe { *got = 0 };
    }
    if n == 0 { S_OK } else { S_FALSE }
}
unsafe extern "system" fn none_reset(_this: *mut ()) -> HResult {
    S_OK
}
unsafe extern "system" fn none_skip(_this: *mut (), n: u32) -> HResult {
    if n == 0 { S_OK } else { S_FALSE }
}

unsafe extern "system" fn enum_compositions(_this: *mut Side, out: *mut *mut Obj<()>) -> HResult {
    unsafe { no_compositions(out) }
}
unsafe extern "system" fn find_composition(_this: *mut Side, _cookie: u32, _range: *mut (), out: *mut *mut Obj<()>) -> HResult {
    unsafe { no_compositions(out) }
}
/// All of them (no name given) are none, and done with; nothing else can be
/// one of ours.
unsafe extern "system" fn terminate_composition(_this: *mut Side, which: *mut ()) -> HResult {
    if which.is_null() { S_OK } else { E_INVALIDARG }
}

// -----| what a store tells |-----

/// ITextStoreACPSink. What a store says of its text concerns text services,
/// so there's nobody to pass it on to.
static STORE_SINK: Kind = Kind::of::<(), 11>(&[IID_TEXT_STORE_SINK], &STORE_SINK_V);
static STORE_SINK_V: Vtbl<11> = vtbl!(heard, heard, heard, heard, heard, lock_granted, heard, heard);

unsafe extern "system" fn heard() -> HResult {
    S_OK
}
/// No lock is ever asked for.
unsafe extern "system" fn lock_granted(_this: *mut (), _flags: u32) -> HResult {
    E_UNEXPECTED
}
