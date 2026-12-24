//! IDirectInput8 (and 1, 2, 7, which it begins as), the DLL's exports, and
//! the class factory.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::com::*;
use crate::device::{self, fill_instance, kind_of, Iface as DeviceIface, INSTANCE_SIZES};
use crate::objects::Kind;

#[repr(C)]
pub struct Iface {
    vtbl: *const *const (),
    obj: *const DirectInput,
    wide: bool,
}

struct DirectInput {
    faces: [Iface; 2],
    refs: AtomicU32,
    /// DirectInput 8, not one before it.
    v8: bool,
    /// Made by CoCreateInstance, it waits for Initialize.
    ready: AtomicBool,
}

fn object(v8: bool, ready: bool) -> *mut Iface {
    let vtbl = if v8 { VTBL8.0.as_ptr() } else { VTBL7.0.as_ptr() };
    let o = Box::into_raw(Box::new(DirectInput {
        faces: [false, true].map(|wide| Iface { vtbl, obj: core::ptr::null(), wide }),
        refs: AtomicU32::new(1),
        v8,
        ready: AtomicBool::new(ready),
    }));
    unsafe {
        (*o).faces[0].obj = o;
        (*o).faces[1].obj = o;
        &raw mut (*o).faces[0]
    }
}

fn of<'a>(this: *mut Iface) -> &'a DirectInput {
    unsafe { &*(*this).obj }
}

unsafe extern "system" fn QueryInterface(this: *mut Iface, iid: *const Guid, out: *mut *mut Iface) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let (o, iid) = (of(this), unsafe { *iid });
    let mine = if o.v8 { &IID_DI[3..] } else { &IID_DI[..3] };
    let wide = if iid == IID_IUNKNOWN || mine.iter().any(|p| p.0 == iid) {
        0
    } else if mine.iter().any(|p| p.1 == iid) {
        1
    } else {
        unsafe { *out = core::ptr::null_mut() };
        return E_NOINTERFACE;
    };
    o.refs.fetch_add(1, Ordering::AcqRel);
    unsafe { *out = &o.faces[wide] as *const Iface as *mut Iface };
    DI_OK
}

unsafe extern "system" fn AddRef(this: *mut Iface) -> u32 {
    of(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn Release(this: *mut Iface) -> u32 {
    let o = of(this);
    let n = o.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(o as *const DirectInput as *mut DirectInput) });
    }
    n
}

unsafe extern "system" fn CreateDevice(this: *mut Iface, guid: *const Guid, out: *mut *mut DeviceIface, outer: usize) -> HResult {
    if out.is_null() || guid.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    let o = of(this);
    if !o.ready.load(Ordering::Acquire) {
        return DIERR_NOTINITIALIZED;
    }
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let guid = unsafe { *guid };
    let Some(kind) = kind_of(&guid) else { return DIERR_DEVICENOTREG };
    unsafe { *out = device::create(kind, guid, o.v8, (*this).wide) };
    DI_OK
}

/// IDirectInput7's: the device with the interface asked for.
unsafe extern "system" fn CreateDeviceEx(this: *mut Iface, guid: *const Guid, iid: *const Guid, out: *mut *mut DeviceIface, outer: usize) -> HResult {
    if iid.is_null() {
        return E_POINTER;
    }
    let mut d: *mut DeviceIface = core::ptr::null_mut();
    let r = unsafe { CreateDevice(this, guid, if out.is_null() { core::ptr::null_mut() } else { &mut d }, outer) };
    if r < 0 {
        if !out.is_null() {
            unsafe { *out = core::ptr::null_mut() };
        }
        return r;
    }
    unsafe {
        let r = device::QueryInterface(d, iid, out);
        device::Release(d);
        r
    }
}

type EnumCallback = unsafe extern "system" fn(*const u8, usize) -> i32;

const DIEDFL_FORCEFEEDBACK: u32 = 0x100;
const DIEDFL_ALL: u32 = 0x1 | 0x100 | 0x1_0000 | 0x2_0000 | 0x4_0000;

unsafe extern "system" fn EnumDevices(this: *mut Iface, class: u32, f: Option<EnumCallback>, arg: usize, flags: u32) -> HResult {
    let o = of(this);
    let Some(f) = f else { return DIERR_INVALIDPARAM };
    // A class (DI8DEVCLASS_*, or before 8 a DIDEVTYPE_*) or, in 8, a type.
    let known = if o.v8 { class <= 4 || (0x11..=0x1C).contains(&class) } else { class & 0xFF <= 4 };
    if !known || flags & !DIEDFL_ALL != 0 {
        return DIERR_INVALIDPARAM;
    }
    if !o.ready.load(Ordering::Acquire) {
        return DIERR_NOTINITIALIZED;
    }
    let wide = unsafe { (*this).wide };
    for kind in [Kind::Mouse, Kind::Keyboard] {
        let wanted = match (class & 0xFF, o.v8) {
            (0, _) => true,
            // DI8DEVCLASS_POINTER, DI8DEVTYPE_MOUSE; DIDEVTYPE_MOUSE.
            (2 | 0x12, true) | (2, false) => kind == Kind::Mouse,
            (3 | 0x13, true) | (3, false) => kind == Kind::Keyboard,
            _ => false,
        };
        // Neither has force feedback.
        if !wanted || flags & DIEDFL_FORCEFEEDBACK != 0 {
            continue;
        }
        let size = INSTANCE_SIZES[wide as usize][1];
        let mut b = [0u64; 138];
        let p = b.as_mut_ptr() as *mut u8;
        unsafe {
            fill_instance(p, size, kind, kind.guid(), o.v8, wide);
            if f(p, arg) == 0 {
                break;
            }
        }
    }
    DI_OK
}

unsafe extern "system" fn GetDeviceStatus(this: *mut Iface, guid: *const Guid) -> HResult {
    if guid.is_null() {
        return E_POINTER;
    }
    if !of(this).ready.load(Ordering::Acquire) {
        return DIERR_NOTINITIALIZED;
    }
    // DI_NOTATTACHED for any other.
    if kind_of(unsafe { &*guid }).is_some() { DI_OK } else { DI_NOEFFECT }
}

/// There's no control panel for game controllers, no action maps.
unsafe extern "system" fn unsupported() -> HResult {
    DIERR_UNSUPPORTED
}

unsafe extern "system" fn FindDevice(_this: *mut Iface, _class: *const Guid, _name: *const u8, out: *mut Guid) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    // By a HID's device path; none has one here.
    unsafe { *out = GUID_NULL };
    DIERR_DEVICENOTREG
}

unsafe extern "system" fn Initialize(this: *mut Iface, inst: usize, version: u32) -> HResult {
    let o = of(this);
    let r = check_version(inst, version, o.v8);
    if r >= 0 {
        o.ready.store(true, Ordering::Release);
    }
    r
}

/// The DirectInput version a program was built for.
fn check_version(inst: usize, version: u32, v8: bool) -> HResult {
    if inst == 0 {
        return DIERR_INVALIDPARAM;
    }
    match (version, v8) {
        (0, _) => DIERR_NOTINITIALIZED,
        (0x0800, true) => DI_OK,
        (..0x0800, true) => DIERR_BETADIRECTINPUTVERSION,
        (0x0300 | 0x0500 | 0x050A | 0x05B2 | 0x0602 | 0x061A | 0x0700, false) => DI_OK,
        (..0x0700, false) => DIERR_BETADIRECTINPUTVERSION,
        _ => DIERR_OLDDIRECTINPUTVERSION,
    }
}

struct Vtbl<const N: usize>([*const (); N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

static VTBL8: Vtbl<11> = Vtbl([
    QueryInterface as *const (),
    AddRef as *const (),
    Release as *const (),
    CreateDevice as *const (),
    EnumDevices as *const (),
    GetDeviceStatus as *const (),
    unsupported as *const (), // RunControlPanel
    Initialize as *const (),
    FindDevice as *const (),
    unsupported as *const (), // EnumDevicesBySemantics
    unsupported as *const (), // ConfigureDevices
]);

static VTBL7: Vtbl<11> = Vtbl([
    QueryInterface as *const (),
    AddRef as *const (),
    Release as *const (),
    CreateDevice as *const (),
    EnumDevices as *const (),
    GetDeviceStatus as *const (),
    unsupported as *const (), // RunControlPanel
    Initialize as *const (),
    FindDevice as *const (),
    CreateDeviceEx as *const (),
    unsupported as *const (), // (IDirectInput7 ends above)
]);

// -----| exports |-----

/// A new object's interface `iid`, or why not.
unsafe fn make(v8: bool, ready: bool, iid: *const Guid, out: *mut *mut Iface) -> HResult {
    let o = object(v8, ready);
    unsafe {
        let r = QueryInterface(o, iid, out);
        Release(o);
        r
    }
}

unsafe fn create(inst: usize, version: u32, v8: bool, iid: *const Guid, out: *mut *mut Iface, outer: usize) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let r = check_version(inst, version, v8);
    if r < 0 {
        return r;
    }
    unsafe { make(v8, true, iid, out) }
}

#[no_mangle]
pub unsafe extern "system" fn DirectInput8Create(inst: usize, version: u32, iid: *const Guid, out: *mut *mut Iface, outer: usize) -> HResult {
    unsafe { create(inst, version, true, iid, out, outer) }
}

/// dinput.dll's exports, forwarded here.
#[no_mangle]
pub unsafe extern "system" fn DirectInputCreateA(inst: usize, version: u32, out: *mut *mut Iface, outer: usize) -> HResult {
    unsafe { create(inst, version, false, &IID_DI[0].0, out, outer) }
}

#[no_mangle]
pub unsafe extern "system" fn DirectInputCreateW(inst: usize, version: u32, out: *mut *mut Iface, outer: usize) -> HResult {
    unsafe { create(inst, version, false, &IID_DI[0].1, out, outer) }
}

#[no_mangle]
pub unsafe extern "system" fn DirectInputCreateEx(inst: usize, version: u32, iid: *const Guid, out: *mut *mut Iface, outer: usize) -> HResult {
    unsafe { create(inst, version, false, iid, out, outer) }
}

// -----| the class factory (CoCreateInstance) |-----

#[repr(C)]
pub struct Factory {
    vtbl: *const *const (),
    v8: bool,
}

unsafe impl Sync for Factory {}

static FACTORY_VTBL: Vtbl<5> = Vtbl([
    Factory_QueryInterface as *const (),
    Factory_AddRef as *const (),
    Factory_AddRef as *const (), // Release: they are static
    Factory_CreateInstance as *const (),
    Factory_LockServer as *const (),
]);

static FACTORIES: [Factory; 2] = [Factory { vtbl: FACTORY_VTBL.0.as_ptr(), v8: false }, Factory { vtbl: FACTORY_VTBL.0.as_ptr(), v8: true }];

unsafe extern "system" fn Factory_QueryInterface(this: *const Factory, iid: *const Guid, out: *mut *const Factory) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let ok = matches!(unsafe { *iid }, i if i == IID_IUNKNOWN || i == IID_ICLASSFACTORY);
    unsafe { *out = if ok { this } else { core::ptr::null() } };
    if ok { DI_OK } else { E_NOINTERFACE }
}

unsafe extern "system" fn Factory_AddRef(_this: *const Factory) -> u32 {
    1
}

unsafe extern "system" fn Factory_CreateInstance(this: *const Factory, outer: usize, iid: *const Guid, out: *mut *mut Iface) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    unsafe { make((*this).v8, false, iid, out) }
}

unsafe extern "system" fn Factory_LockServer(_this: *const Factory, _lock: i32) -> HResult {
    DI_OK
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut *const Factory) -> HResult {
    if clsid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null() };
    let f = match unsafe { *clsid } {
        c if c == CLSID_DIRECTINPUT => &FACTORIES[0],
        c if c == CLSID_DIRECTINPUT8 => &FACTORIES[1],
        _ => return CLASS_E_CLASSNOTAVAILABLE,
    };
    unsafe { Factory_QueryInterface(f, iid, out) }
}

/// Its thread and objects may be about: it stays.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HResult {
    DI_NOEFFECT
}
