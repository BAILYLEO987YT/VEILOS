//! COM objects in Rust. An object is a `Com<T, N>`: N interface pointers
//! (one vtable each) followed by its reference count and its data. An
//! interface pointer handed to a program is the address of its vtable
//! pointer, so interface I's methods find the object I pointers further
//! down; `query_interface`, `add_ref`, `release` and `body` take I as a
//! parameter for that.

use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::{HResult, E_NOINTERFACE, E_POINTER, S_OK};

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

impl Guid {
    /// "{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}".
    pub fn text(&self) -> [u16; 38] {
        let mut out = [0u16; 38];
        let mut at = 0;
        let mut put = |c: u8| {
            out[at] = c as u16;
            at += 1;
        };
        let hex = |put: &mut dyn FnMut(u8), v: u32, digits: u32| {
            for i in (0..digits).rev() {
                put(b"0123456789abcdef"[(v >> (4 * i) & 15) as usize]);
            }
        };
        put(b'{');
        hex(&mut put, self.0, 8);
        put(b'-');
        hex(&mut put, self.1 as u32, 4);
        put(b'-');
        hex(&mut put, self.2 as u32, 4);
        put(b'-');
        for (i, b) in self.3.iter().enumerate() {
            if i == 2 {
                put(b'-');
            }
            hex(&mut put, *b as u32, 2);
        }
        put(b'}');
        out
    }
}

pub const IID_IUNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ICLASSFACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
/// Objects that may be used from any thread say so with this one.
pub const IID_IAGILEOBJECT: Guid = Guid(0x94ea2b94, 0xe9cc, 0x49e0, [0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90]);

/// An interface pointer.
pub type Ptr = *mut c_void;

/// A vtable: function pointers in the interface's order.
#[repr(C)]
pub struct Vtbl<const M: usize>(pub [*const (); M]);
unsafe impl<const M: usize> Sync for Vtbl<M> {}

impl<const M: usize> Vtbl<M> {
    pub const fn ptr(&'static self) -> *const () {
        self as *const Self as *const ()
    }
}

#[repr(C)]
pub struct Com<T: 'static, const N: usize> {
    vtbls: [*const (); N],
    refs: AtomicU32,
    /// The interfaces it answers to, and which vtable each is at. IUnknown
    /// is always the first.
    iids: &'static [(Guid, usize)],
    body: T,
}

impl<T: Send + Sync + 'static, const N: usize> Com<T, N> {
    /// A new object with one reference, as its first interface.
    pub fn create(vtbls: [*const (); N], iids: &'static [(Guid, usize)], body: T) -> Ptr {
        Box::into_raw(Box::new(Com { vtbls, refs: AtomicU32::new(1), iids, body })) as Ptr
    }
}

unsafe fn object<T: 'static, const N: usize, const I: usize>(this: Ptr) -> *mut Com<T, N> {
    unsafe { (this as *mut *const ()).sub(I) as *mut Com<T, N> }
}

/// The data behind interface I's `this`.
///
/// # Safety
/// `this` is interface I of a live `Com<T, N>`; the result is used only
/// during the call it came with.
pub unsafe fn body<'a, T: 'static, const N: usize, const I: usize>(this: Ptr) -> &'a T {
    unsafe { &(*object::<T, N, I>(this)).body }
}

/// # Safety
/// COM's: `this` is interface I of a live object, `iid` readable.
pub unsafe extern "system" fn query_interface<T: 'static, const N: usize, const I: usize>(this: Ptr, iid: *const Guid, out: *mut Ptr) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let o = unsafe { object::<T, N, I>(this) };
    let iid = unsafe { *iid };
    let at = if iid == IID_IUNKNOWN || iid == IID_IAGILEOBJECT {
        Some(0)
    } else {
        unsafe { (*o).iids }.iter().find(|e| e.0 == iid).map(|e| e.1)
    };
    unsafe {
        match at {
            Some(i) => {
                (*o).refs.fetch_add(1, Ordering::Relaxed);
                *out = (o as *mut *const ()).add(i) as Ptr;
                S_OK
            }
            None => {
                *out = core::ptr::null_mut();
                E_NOINTERFACE
            }
        }
    }
}

/// # Safety
/// COM's.
pub unsafe extern "system" fn add_ref<T: 'static, const N: usize, const I: usize>(this: Ptr) -> u32 {
    unsafe { (*object::<T, N, I>(this)).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

/// # Safety
/// COM's.
pub unsafe extern "system" fn release<T: 'static, const N: usize, const I: usize>(this: Ptr) -> u32 {
    let o = unsafe { object::<T, N, I>(this) };
    let n = unsafe { (*o).refs.fetch_sub(1, Ordering::AcqRel) } - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(o) });
    }
    n
}

/// Hand a new object (one reference, ours) out as `iid`, or drop it.
///
/// # Safety
/// `obj` is a live object's interface; `iid` and `out` are the program's.
pub unsafe fn hand_out(obj: Ptr, iid: *const Guid, out: *mut Ptr) -> HResult {
    unsafe {
        let qi: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> HResult = core::mem::transmute(slot(obj, 0));
        let r = qi(obj, iid, out);
        Unknown::release_raw(obj);
        r
    }
}

// -----| the program's own objects |-----

/// Method `i` of an object.
///
/// # Safety
/// `obj` is a live COM object with that many methods.
pub unsafe fn slot(obj: Ptr, i: usize) -> *const () {
    unsafe { *(*(obj as *const *const *const ())).add(i) }
}

/// A counted reference to one of the program's objects (a callback).
pub struct Unknown(Ptr);

// A callback registered with us is called from our threads, as on Windows.
unsafe impl Send for Unknown {}
unsafe impl Sync for Unknown {}

impl Unknown {
    /// # Safety
    /// `p` is a live COM object.
    pub unsafe fn new(p: Ptr) -> Self {
        unsafe {
            let f: unsafe extern "system" fn(Ptr) -> u32 = core::mem::transmute(slot(p, 1));
            f(p);
        }
        Unknown(p)
    }
    pub fn ptr(&self) -> Ptr {
        self.0
    }
    /// # Safety
    /// `p` is a live COM object and a reference to it is ours to give up.
    pub unsafe fn release_raw(p: Ptr) {
        unsafe {
            let f: unsafe extern "system" fn(Ptr) -> u32 = core::mem::transmute(slot(p, 2));
            f(p);
        }
    }
}

impl Clone for Unknown {
    fn clone(&self) -> Self {
        unsafe { Unknown::new(self.0) }
    }
}

impl Drop for Unknown {
    fn drop(&mut self) {
        unsafe { Unknown::release_raw(self.0) };
    }
}

// -----| class factories |-----

/// What a class factory makes: (iid, out) to the new object.
pub type Make = unsafe fn(*const Guid, *mut Ptr) -> HResult;

struct Factory(Make);

unsafe extern "system" fn create_instance(this: Ptr, outer: Ptr, iid: *const Guid, out: *mut Ptr) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    if !outer.is_null() {
        return crate::CLASS_E_NOAGGREGATION;
    }
    unsafe { (body::<Factory, 1, 0>(this).0)(iid, out) }
}

/// The DLLs with these classes stay loaded once used (DllCanUnloadNow
/// answers S_FALSE), so a lock on the server changes nothing.
unsafe extern "system" fn lock_server(_this: Ptr, _lock: i32) -> HResult {
    S_OK
}

static FACTORY: Vtbl<5> = Vtbl([
    query_interface::<Factory, 1, 0> as *const (),
    add_ref::<Factory, 1, 0> as *const (),
    release::<Factory, 1, 0> as *const (),
    create_instance as *const (),
    lock_server as *const (),
]);

/// DllGetClassObject's answer for a class made by `make`.
///
/// # Safety
/// `iid` and `out` are the program's.
pub unsafe fn class_object(make: Make, iid: *const Guid, out: *mut Ptr) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let f = Com::create([FACTORY.ptr()], &[(IID_ICLASSFACTORY, 0)], Factory(make));
    unsafe { hand_out(f, iid, out) }
}
