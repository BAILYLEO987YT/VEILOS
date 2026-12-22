//! COM objects: a vtable, a reference count and a body. `Kind` says which
//! interfaces an object answers to; each interface here extends the one
//! before it, so one vtable serves them all.
//!
//! A method VEILOS doesn't have is a `missing!`: it says its name in the
//! debug output and fails with E_NOTIMPL.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicU32, Ordering};

pub type HResult = i32;
pub const S_OK: HResult = 0;
pub const E_NOTIMPL: HResult = 0x8000_4001u32 as i32;
pub const E_NOINTERFACE: HResult = 0x8000_4002u32 as i32;
pub const E_POINTER: HResult = 0x8000_4003u32 as i32;
pub const E_FAIL: HResult = 0x8000_4005u32 as i32;
pub const E_INVALIDARG: HResult = 0x8007_0057u32 as i32;
pub const E_NOT_SUFFICIENT_BUFFER: HResult = 0x8007_007Au32 as i32;
pub const DWRITE_E_FILEFORMAT: HResult = 0x8898_5000u32 as i32;
pub const DWRITE_E_NOFONT: HResult = 0x8898_5002u32 as i32;
pub const DWRITE_E_FILENOTFOUND: HResult = 0x8898_5003u32 as i32;
pub const DWRITE_E_ALREADYREGISTERED: HResult = 0x8898_5006u32 as i32;
pub const DWRITE_E_NOCOLOR: HResult = 0x8898_500Cu32 as i32;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

pub const IUNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

/// A vtable: function pointers in the interface's order.
#[repr(transparent)]
pub struct Vtbl<const N: usize>(pub [*const (); N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

pub struct Kind {
    pub iids: &'static [Guid],
    pub vtbl: *const *const (),
    drop: unsafe fn(*mut Head),
}
unsafe impl Sync for Kind {}

#[repr(C)]
pub struct Head {
    vtbl: *const *const (),
    kind: &'static Kind,
    refs: AtomicU32,
}

#[repr(C)]
pub struct Obj<T> {
    head: Head,
    pub body: T,
}

impl Kind {
    pub const fn of<T, const N: usize>(iids: &'static [Guid], vtbl: &'static Vtbl<N>) -> Kind {
        Kind { iids, vtbl: &raw const vtbl.0 as *const *const (), drop: drop_box::<T> }
    }
}

unsafe fn drop_box<T>(p: *mut Head) {
    drop(unsafe { Box::from_raw(p as *mut Obj<T>) });
}

/// A new object with one reference, the caller's.
pub fn new<T>(kind: &'static Kind, body: T) -> *mut Obj<T> {
    Box::into_raw(Box::new(Obj { head: Head { vtbl: kind.vtbl, kind, refs: AtomicU32::new(1) }, body }))
}

/// `*out` is the new object.
pub unsafe fn give<T>(out: *mut *mut Obj<T>, kind: &'static Kind, body: T) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = new(kind, body) };
    S_OK
}

/// Is `p` one of ours of this kind? (Programs make their own of some.)
pub unsafe fn is(p: *const (), kind: &'static Kind) -> bool {
    !p.is_null() && unsafe { *(p as *const *const *const ()) } == kind.vtbl
}

pub unsafe extern "system" fn query(this: *mut Head, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        if *iid == IUNKNOWN || (*this).kind.iids.contains(&*iid) {
            add_ref(this);
            *out = this;
            S_OK
        } else {
            *out = core::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

pub unsafe extern "system" fn add_ref(this: *mut Head) -> u32 {
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

pub unsafe extern "system" fn release(this: *mut Head) -> u32 {
    unsafe {
        let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            ((*this).kind.drop)(this);
        }
        left
    }
}

/// Method `index` of any COM object, as a function of type `F`.
pub unsafe fn method<F: Copy>(p: *const (), index: usize) -> F {
    unsafe {
        let f = *(*(p as *const *const *const ())).add(index);
        core::mem::transmute_copy(&f)
    }
}

/// An object made by the program (or us), held with a reference.
pub struct Held(pub *mut ());
unsafe impl Send for Held {}
unsafe impl Sync for Held {}

impl Held {
    pub unsafe fn new(p: *mut ()) -> Held {
        unsafe { method::<unsafe extern "system" fn(*mut ()) -> u32>(p, 1)(p) };
        Held(p)
    }
    /// One more reference, for the caller.
    pub fn give(&self) -> *mut () {
        unsafe { method::<unsafe extern "system" fn(*mut ()) -> u32>(self.0, 1)(self.0) };
        self.0
    }
}

impl Clone for Held {
    fn clone(&self) -> Self {
        Held(self.give())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        unsafe { method::<unsafe extern "system" fn(*mut ()) -> u32>(self.0, 2)(self.0) };
    }
}

pub fn say(text: &'static [u8]) {
    unsafe { crate::OutputDebugStringA(text.as_ptr()) };
}

macro_rules! missing {
    ($name:literal) => {{
        unsafe extern "system" fn missing() -> i32 {
            $crate::com::say(concat!("[DWRITE] ", $name, " isn't implemented yet\n\0").as_bytes());
            $crate::com::E_NOTIMPL
        }
        missing as *const ()
    }};
}
pub(crate) use missing;

/// A vtable that starts with IUnknown's three.
macro_rules! vtbl {
    ($($f:expr),* $(,)?) => {
        $crate::com::Vtbl([$crate::com::query as *const (), $crate::com::add_ref as *const (), $crate::com::release as *const (), $($f as *const ()),*])
    };
}
pub(crate) use vtbl;
