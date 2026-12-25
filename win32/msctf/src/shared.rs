//! What several objects have: more than one interface, sinks, compartments.

use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::*;
use crate::dllrt::Lock;
use crate::S_FALSE;

const CONNECT_E_NOCONNECTION: HResult = 0x8004_0200u32 as i32;
const CONNECT_E_CANNOTCONNECT: HResult = 0x8004_0202u32 as i32;

pub const IID_SOURCE: Guid = Guid(0x4EA48A35, 0x60AE, 0x446F, [0x8F, 0xD6, 0xE6, 0xA8, 0xD8, 0x24, 0x59, 0xF7]);
pub const IID_COMPARTMENT_MGR: Guid = Guid(0x7DCF57AC, 0x18AD, 0x438B, [0x82, 0x4D, 0x97, 0x9B, 0xFF, 0xB7, 0x4B, 0x7C]);
const IID_COMPARTMENT: Guid = Guid(0xBB08F7A9, 0x607A, 0x4384, [0x86, 0x23, 0x05, 0x68, 0x92, 0xB6, 0x43, 0x71]);
const IID_COMPARTMENT_SINK: Guid = Guid(0x743ABD5F, 0xF26D, 0x48DF, [0x8C, 0xC5, 0x23, 0x84, 0x92, 0x41, 0x9B, 0x64]);

/// The interface `iid` of `made`, whose one reference is given up.
pub unsafe fn hand_over(made: *mut Head, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe {
        // Through its own QueryInterface: it may have more than one interface.
        let ask: unsafe extern "system" fn(*mut Head, *const Guid, *mut *mut Head) -> HResult = method(made as *const (), 0);
        let hr = ask(made, iid, out);
        release(made);
        hr
    }
}

/// QueryInterface of an object that has `sides` too.
pub unsafe fn query_with(this: *mut Head, iid: *const Guid, out: *mut *mut Head, sides: &[(Guid, &Side)]) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        match sides.iter().find(|(id, _)| *id == *iid) {
            Some((_, side)) => side.give(out),
            None => query(this, iid, out),
        }
    }
}

/// The body of a `Side`'s object.
pub unsafe fn whole<'a, T>(side: *mut Side) -> &'a T {
    unsafe { &(*((*side).owner as *mut Obj<T>)).body }
}

/// Asks `p` for an interface, as a reference of its own.
pub unsafe fn ask(p: *mut (), iid: &Guid) -> Option<Held> {
    if p.is_null() {
        return None;
    }
    let mut out = null_mut::<()>();
    let q: unsafe extern "system" fn(*mut (), *const Guid, *mut *mut ()) -> HResult = unsafe { method(p, 0) };
    (unsafe { q(p, iid, &mut out) } >= 0 && !out.is_null()).then(|| Held(out))
}

// -----| sinks |-----

/// The sinks a program gave, each with its cookie and what it hears.
pub struct Sinks(Lock<Vec<(u32, Guid, Held)>>);

impl Sinks {
    pub fn new() -> Sinks {
        Sinks(Lock::new(Vec::new()))
    }

    /// Keeps a sink, if it's one of the `kinds` this object tells anything.
    pub unsafe fn advise(&self, kinds: &[Guid], iid: *const Guid, sink: *mut (), cookie: *mut u32) -> HResult {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        if iid.is_null() || sink.is_null() || cookie.is_null() {
            return E_INVALIDARG;
        }
        unsafe {
            *cookie = u32::MAX;
            if !kinds.contains(&*iid) {
                say(b"[msctf] a kind of sink that isn't told anything yet was refused\n\0");
                return CONNECT_E_CANNOTCONNECT;
            }
            let Some(held) = ask(sink, &*iid) else { return CONNECT_E_CANNOTCONNECT };
            *cookie = NEXT.fetch_add(1, Ordering::Relaxed);
            self.0.lock().push((*cookie, *iid, held));
        }
        S_OK
    }

    pub fn unadvise(&self, cookie: u32) -> HResult {
        // Let go of after the lock: its Release may come back here.
        let gone = {
            let mut all = self.0.lock();
            all.iter().position(|s| s.0 == cookie).map(|i| all.remove(i))
        };
        if gone.is_some() { S_OK } else { CONNECT_E_NOCONNECTION }
    }

    /// The sinks of a kind. (They're called without the lock: they may well
    /// change the list.)
    pub fn of(&self, kind: &Guid) -> Vec<Held> {
        self.0.lock().iter().filter(|s| s.1 == *kind).map(|s| s.2.clone()).collect()
    }
}

// -----| compartments |-----

/// Named values a manager, a document or a context keeps.
pub struct Compartments(Lock<Vec<(Guid, *mut Obj<Compartment>)>>);
unsafe impl Send for Compartments {}
unsafe impl Sync for Compartments {}

impl Compartments {
    pub fn new() -> Compartments {
        Compartments(Lock::new(Vec::new()))
    }

    unsafe fn get(&self, id: *const Guid, out: *mut *mut Head) -> HResult {
        if id.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        unsafe {
            let mut all = self.0.lock();
            let there = match all.iter().find(|c| c.0 == *id) {
                Some(c) => c.1,
                None => {
                    let c = compartment(*id);
                    all.push((*id, c));
                    c
                }
            };
            add_ref(there as *mut Head);
            *out = there as *mut Head;
        }
        S_OK
    }

    unsafe fn clear(&self, id: *const Guid) -> HResult {
        if id.is_null() {
            return E_INVALIDARG;
        }
        let gone = {
            let mut all = self.0.lock();
            all.iter().position(|c| c.0 == unsafe { *id }).map(|i| all.remove(i))
        };
        if let Some((_, c)) = gone {
            unsafe { release(c as *mut Head) };
        }
        S_OK
    }
}

impl Drop for Compartments {
    fn drop(&mut self) {
        for (_, c) in core::mem::take(&mut *self.0.lock()) {
            unsafe { release(c as *mut Head) };
        }
    }
}

/// An object that keeps compartments, for the interface below.
pub trait Keeps {
    fn compartments(&self) -> &Compartments;
}

/// ITfCompartmentMgr of a `T`.
pub const fn compartment_mgr<T: Keeps>() -> Vtbl<6> {
    side_vtbl!(get_compartment::<T>, clear_compartment::<T>, missing!("ITfCompartmentMgr::EnumCompartments"))
}
unsafe extern "system" fn get_compartment<T: Keeps>(this: *mut Side, id: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe { whole::<T>(this).compartments().get(id, out) }
}
unsafe extern "system" fn clear_compartment<T: Keeps>(this: *mut Side, _client: u32, id: *const Guid) -> HResult {
    unsafe { whole::<T>(this).compartments().clear(id) }
}

const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_UNKNOWN: u16 = 13;

/// A VARIANT, empty at first.
#[repr(C, align(8))]
struct Variant([u8; 24]);

pub struct Compartment {
    id: Guid,
    value: Lock<Variant>,
    sinks: Sinks,
    source: Side,
}

impl Drop for Compartment {
    fn drop(&mut self) {
        unsafe { crate::VariantClear(self.value.lock().0.as_mut_ptr()) };
    }
}

static COMPARTMENT: Kind = Kind::of::<Compartment, 5>(&[IID_COMPARTMENT], &COMPARTMENT_V);
static COMPARTMENT_V: Vtbl<5> = Vtbl([compartment_query as *const (), add_ref as *const (), release as *const (), set_value as *const (), get_value as *const ()]);
static COMPARTMENT_SOURCE_V: Vtbl<5> = side_vtbl!(compartment_advise, compartment_unadvise);

fn compartment(id: Guid) -> *mut Obj<Compartment> {
    let c = new(&COMPARTMENT, Compartment { id, value: Lock::new(Variant([0; 24])), sinks: Sinks::new(), source: Side::new(&COMPARTMENT_SOURCE_V) });
    unsafe { (*c).body.source.of(c as *mut Head) };
    c
}

unsafe extern "system" fn compartment_query(this: *mut Obj<Compartment>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe { query_with(this as *mut Head, iid, out, &[(IID_SOURCE, &(*this).body.source)]) }
}

unsafe extern "system" fn set_value(this: *mut Obj<Compartment>, _client: u32, value: *const u8) -> HResult {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let c = unsafe { &(*this).body };
    unsafe {
        if !matches!(*(value as *const u16), VT_I4 | VT_BSTR | VT_UNKNOWN) {
            return E_INVALIDARG;
        }
        let mut fresh = Variant([0; 24]);
        let hr = crate::VariantCopy(fresh.0.as_mut_ptr(), value);
        if hr < 0 {
            return hr;
        }
        // The old one goes after the lock: an object's Release may come back.
        let mut old = core::mem::replace(&mut *c.value.lock(), fresh);
        crate::VariantClear(old.0.as_mut_ptr());
        for sink in c.sinks.of(&IID_COMPARTMENT_SINK) {
            let on_change: unsafe extern "system" fn(*mut (), *const Guid) -> HResult = method(sink.0, 3);
            on_change(sink.0, &c.id);
        }
    }
    S_OK
}

/// S_FALSE, and an empty value, when none was set.
unsafe extern "system" fn get_value(this: *mut Obj<Compartment>, out: *mut u8) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        core::ptr::write_bytes(out, 0, 24);
        let value = (*this).body.value.lock();
        if *(value.0.as_ptr() as *const u16) == 0 {
            return S_FALSE;
        }
        crate::VariantCopy(out, value.0.as_ptr())
    }
}

unsafe extern "system" fn compartment_advise(this: *mut Side, iid: *const Guid, sink: *mut (), cookie: *mut u32) -> HResult {
    unsafe { whole::<Compartment>(this).sinks.advise(&[IID_COMPARTMENT_SINK], iid, sink, cookie) }
}
unsafe extern "system" fn compartment_unadvise(this: *mut Side, cookie: u32) -> HResult {
    unsafe { whole::<Compartment>(this).sinks.unadvise(cookie) }
}
