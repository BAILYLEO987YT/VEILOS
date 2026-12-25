//! The class factory, the device enumerator and the one endpoint.

use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::com::*;
use crate::dllrt::Lock;
use crate::{client, session, wide_str, Bool, E_NOTFOUND, E_OUTOFMEMORY, S_FALSE};

const CLSID_ENUMERATOR: Guid = Guid(0xBCDE0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const IID_CLASS_FACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ENUMERATOR: Guid = Guid(0xA95664D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const IID_COLLECTION: Guid = Guid(0x0BD7A1BE, 0x7A1A, 0x44DB, [0x83, 0x97, 0xCC, 0x53, 0x92, 0x38, 0x7B, 0x5E]);
const IID_DEVICE: Guid = Guid(0xD666063F, 0x1587, 0x4E43, [0x81, 0xF1, 0xB9, 0x48, 0xE8, 0x07, 0x36, 0x3F]);
const IID_ENDPOINT: Guid = Guid(0x1BE09788, 0x6894, 0x4089, [0x85, 0x86, 0x9A, 0x2A, 0x6C, 0x26, 0x5A, 0xC5]);
const IID_PROPERTY_STORE: Guid = Guid(0x886D8EEB, 0x8CF2, 0x4446, [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99]);

const CLASS_E_CLASSNOTAVAILABLE: HResult = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HResult = 0x8004_0110u32 as i32;
const STG_E_ACCESSDENIED: HResult = 0x8003_0005u32 as i32;

/// The endpoint's name for good, in Windows' form.
const ID: &str = "{0.0.0.00000000}.{6d8f3f0a-5c1e-4b7e-9a52-5645494c4f53}";
const ENDPOINT_GUID: &str = "{6D8F3F0A-5C1E-4B7E-9A52-5645494C4F53}";
const NAME: &str = "Speakers (VEILOS Audio)";

const RENDER: u32 = 0;
const CAPTURE: u32 = 1;
const ACTIVE: u32 = 1;
const NOT_PRESENT: u32 = 4;

/// Has the machine something to play on just now?
pub fn present() -> bool {
    let mut d = [0u32; 2];
    unsafe { crate::VeilSound(4, d.as_mut_ptr() as u64, 0, 0) >= 0 && d[0] != 0 }
}

// -----| the class |-----

static FACTORY: Kind = Kind::of::<(), 5>(&[IID_CLASS_FACTORY], &FACTORY_V);
static FACTORY_V: Vtbl<5> = vtbl!(create_instance, lock_server);

unsafe extern "system" fn create_instance(_this: *mut (), outer: usize, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = null_mut() };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    unsafe { answer(new(&ENUMERATOR, ()) as *mut Head, iid, out) }
}
unsafe extern "system" fn lock_server(_this: *mut (), _lock: Bool) -> HResult {
    // The DLL is never unloaded.
    S_OK
}

/// The interface `iid` of a new object, or nothing of it.
pub unsafe fn answer(made: *mut Head, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe {
        let hr = query(made, iid, out);
        release(made);
        hr
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() || clsid.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        if *clsid != CLSID_ENUMERATOR {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        answer(new(&FACTORY, ()) as *mut Head, iid, out)
    }
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HResult {
    S_FALSE
}

// -----| IMMDeviceEnumerator |-----

static ENUMERATOR: Kind = Kind::of::<(), 8>(&[IID_ENUMERATOR], &ENUMERATOR_V);
static ENUMERATOR_V: Vtbl<8> = vtbl!(enum_endpoints, default_endpoint, get_device, register, unregister);

unsafe extern "system" fn enum_endpoints(_this: *mut (), flow: u32, states: u32, out: *mut *mut Obj<bool>) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    if flow > 2 || states == 0 || states & !0xF != 0 {
        return E_INVALIDARG;
    }
    let there = flow != CAPTURE && states & ACTIVE != 0 && present();
    unsafe { give(out, &COLLECTION, there) }
}

unsafe extern "system" fn default_endpoint(_this: *mut (), flow: u32, role: u32, out: *mut *mut Obj<Device>) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = null_mut() };
    if flow > CAPTURE || role > 2 {
        return E_INVALIDARG;
    }
    if flow == CAPTURE || !present() {
        return E_NOTFOUND;
    }
    unsafe { *out = device() };
    S_OK
}

unsafe extern "system" fn get_device(_this: *mut (), id: *const u16, out: *mut *mut Obj<Device>) -> HResult {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        if !wide_str(id).eq_ignore_ascii_case(ID) {
            return E_NOTFOUND;
        }
        *out = device();
    }
    S_OK
}

static COLLECTION: Kind = Kind::of::<bool, 5>(&[IID_COLLECTION], &COLLECTION_V);
static COLLECTION_V: Vtbl<5> = vtbl!(collection_count, collection_item);

unsafe extern "system" fn collection_count(this: *mut Obj<bool>, n: *mut u32) -> HResult {
    if n.is_null() {
        return E_POINTER;
    }
    unsafe { *n = (*this).body as u32 };
    S_OK
}
unsafe extern "system" fn collection_item(this: *mut Obj<bool>, i: u32, out: *mut *mut Obj<Device>) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        if i >= (*this).body as u32 {
            return E_INVALIDARG;
        }
        *out = device();
    }
    S_OK
}

// -----| telling of changes |-----

/// Those to tell when the endpoint comes or goes (Bluetooth headphones on a
/// machine with no sound card of its own).
static CLIENTS: Lock<Vec<Held>> = Lock::new(Vec::new());

unsafe extern "system" fn register(_this: *mut (), client: *mut ()) -> HResult {
    if client.is_null() {
        return E_POINTER;
    }
    let held = unsafe { Held::new(client) };
    CLIENTS.lock().push(held);
    watch()
}
unsafe extern "system" fn unregister(_this: *mut (), client: *mut ()) -> HResult {
    if client.is_null() {
        return E_POINTER;
    }
    let gone = {
        let mut list = CLIENTS.lock();
        list.iter().position(|c| c.0 == client).map(|i| list.remove(i))
    };
    // Released with the lock let go: it may be the last reference.
    if gone.is_some() { S_OK } else { E_NOTFOUND }
}

static WATCHING: Lock<bool> = Lock::new(false);

/// Have a thread looking for the endpoint coming and going, while anyone
/// wants to know.
pub fn watch() -> HResult {
    let mut on = WATCHING.lock();
    if !*on {
        let h = unsafe { crate::CreateThread(0, 0, watcher, present() as usize, 0, null_mut()) };
        if h == 0 {
            return E_OUTOFMEMORY;
        }
        unsafe { crate::CloseHandle(h) };
        *on = true;
    }
    S_OK
}

unsafe extern "system" fn watcher(was: usize) -> u32 {
    let mut was = was != 0;
    let id: Vec<u16> = ID.encode_utf16().chain([0]).collect();
    loop {
        unsafe { crate::Sleep(1000) };
        {
            let mut on = WATCHING.lock();
            if CLIENTS.lock().is_empty() && !session::watched() {
                *on = false;
                return 0;
            }
        }
        let now = present();
        if now == was {
            continue;
        }
        was = now;
        let clients = CLIENTS.lock().clone();
        for c in clients {
            type State = unsafe extern "system" fn(*mut (), *const u16, u32) -> HResult;
            type Default = unsafe extern "system" fn(*mut (), u32, u32, *const u16) -> HResult;
            unsafe {
                method::<State>(c.0, 3)(c.0, id.as_ptr(), if now { ACTIVE } else { NOT_PRESENT });
                for role in 0..3 {
                    method::<Default>(c.0, 6)(c.0, RENDER, role, if now { id.as_ptr() } else { core::ptr::null() });
                }
            }
        }
        if !now {
            session::device_gone();
        }
    }
}

// -----| IMMDevice and IMMEndpoint |-----

pub struct Device {
    endpoint: Side,
}

static DEVICE: Kind = Kind::of::<Device, 7>(&[IID_DEVICE], &DEVICE_V);
static DEVICE_V: Vtbl<7> = Vtbl([
    device_query as *const (),
    add_ref as *const (),
    release as *const (),
    activate as *const (),
    open_properties as *const (),
    get_id as *const (),
    get_state as *const (),
]);
static ENDPOINT_V: Vtbl<4> = side_vtbl!(get_flow);

fn device() -> *mut Obj<Device> {
    let d = new(&DEVICE, Device { endpoint: Side::new(&ENDPOINT_V) });
    unsafe { (*d).body.endpoint.of(d as *mut Head) };
    d
}

unsafe extern "system" fn device_query(this: *mut Obj<Device>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe {
        if !iid.is_null() && !out.is_null() && *iid == IID_ENDPOINT {
            return (*this).body.endpoint.give(out);
        }
        query(this as *mut Head, iid, out)
    }
}

unsafe extern "system" fn activate(_this: *mut (), iid: *const Guid, _ctx: u32, _params: *const u8, out: *mut *mut Head) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        if !present() {
            return client::AUDCLNT_E_DEVICE_INVALIDATED;
        }
        if client::IIDS.contains(&*iid) {
            return answer(client::new_client() as *mut Head, iid, out);
        }
        if session::MANAGER_IIDS.contains(&*iid) {
            return answer(session::new_manager() as *mut Head, iid, out);
        }
    }
    // The device's own volume (IAudioEndpointVolume), its meters and its
    // topology: not here yet.
    say(b"[mmdevapi] IMMDevice::Activate: asked for an interface that isn't implemented yet\n\0");
    E_NOINTERFACE
}

unsafe extern "system" fn open_properties(_this: *mut (), mode: u32, out: *mut *mut Obj<()>) -> HResult {
    if mode & 3 != 0 {
        // Reading only.
        return STG_E_ACCESSDENIED;
    }
    unsafe { give(out, &PROPERTIES, ()) }
}
unsafe extern "system" fn get_id(_this: *mut (), out: *mut *mut u16) -> HResult {
    unsafe { crate::text_out(ID, out) }
}
unsafe extern "system" fn get_state(_this: *mut (), state: *mut u32) -> HResult {
    if state.is_null() {
        return E_POINTER;
    }
    unsafe { *state = if present() { ACTIVE } else { NOT_PRESENT } };
    S_OK
}
unsafe extern "system" fn get_flow(_this: *mut Side, flow: *mut u32) -> HResult {
    if flow.is_null() {
        return E_POINTER;
    }
    unsafe { *flow = RENDER };
    S_OK
}

// -----| the endpoint's properties |-----

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Key(Guid, u32);

const DEVICE_PROPS: Guid = Guid(0xA45C254E, 0xDF1C, 0x4EFD, [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0]);
const INTERFACE_PROPS: Guid = Guid(0x026E516E, 0xB814, 0x414B, [0x83, 0xCD, 0x85, 0x6D, 0x6F, 0xEF, 0x48, 0x22]);
const ENDPOINT_PROPS: Guid = Guid(0x1DA5D803, 0xD492, 0x4EDD, [0x8C, 0x23, 0xE0, 0xC0, 0xFF, 0xEE, 0x7F, 0x0E]);
const ENGINE_PROPS: Guid = Guid(0xF19F064D, 0x082C, 0x4E27, [0xBC, 0x73, 0x68, 0x82, 0xA1, 0xBB, 0x8E, 0x4C]);

enum Value {
    Text(&'static str),
    Number(u32),
    Format,
}

const PROPS: [(Key, Value); 8] = [
    (Key(DEVICE_PROPS, 14), Value::Text(NAME)),               // Device_FriendlyName
    (Key(DEVICE_PROPS, 2), Value::Text("Speakers")),          // Device_DeviceDesc
    (Key(INTERFACE_PROPS, 2), Value::Text("VEILOS Audio")),   // DeviceInterface_FriendlyName
    (Key(ENDPOINT_PROPS, 0), Value::Number(1)),               // FormFactor: speakers
    (Key(ENDPOINT_PROPS, 3), Value::Number(3)),               // PhysicalSpeakers: left and right
    (Key(ENDPOINT_PROPS, 4), Value::Text(ENDPOINT_GUID)),     // GUID
    (Key(ENDPOINT_PROPS, 7), Value::Number(1)),               // Supports_EventDriven_Mode
    (Key(ENGINE_PROPS, 0), Value::Format),                    // DeviceFormat
];

static PROPERTIES: Kind = Kind::of::<(), 8>(&[IID_PROPERTY_STORE], &PROPERTIES_V);
static PROPERTIES_V: Vtbl<8> = vtbl!(prop_count, prop_at, prop_get, prop_set, prop_commit);

unsafe extern "system" fn prop_count(_this: *mut (), n: *mut u32) -> HResult {
    if n.is_null() {
        return E_POINTER;
    }
    unsafe { *n = PROPS.len() as u32 };
    S_OK
}
unsafe extern "system" fn prop_at(_this: *mut (), i: u32, key: *mut Key) -> HResult {
    if key.is_null() {
        return E_POINTER;
    }
    let Some((k, _)) = PROPS.get(i as usize) else { return E_INVALIDARG };
    unsafe { *key = *k };
    S_OK
}
/// A PROPVARIANT: its type, then its value at 8. One the endpoint doesn't
/// have is VT_EMPTY, and no error.
unsafe extern "system" fn prop_get(_this: *mut (), key: *const Key, pv: *mut u64) -> HResult {
    const VT_UI4: u64 = 19;
    const VT_LPWSTR: u64 = 31;
    const VT_BLOB: u64 = 65;
    if key.is_null() || pv.is_null() {
        return E_POINTER;
    }
    unsafe {
        core::ptr::write_bytes(pv, 0, 3);
        match PROPS.iter().find(|(k, _)| *k == *key) {
            Some((_, Value::Text(s))) => {
                let mut p = null_mut();
                let hr = crate::text_out(s, &mut p);
                if hr < 0 {
                    return hr;
                }
                *pv.add(1) = p as u64;
                *pv = VT_LPWSTR;
            }
            Some((_, Value::Number(n))) => {
                *pv.add(1) = *n as u64;
                *pv = VT_UI4;
            }
            Some((_, Value::Format)) => {
                let f = client::device_format();
                let p = crate::task_mem(&f);
                if p.is_null() {
                    return E_OUTOFMEMORY;
                }
                *pv.add(1) = f.len() as u64;
                *pv.add(2) = p as u64;
                *pv = VT_BLOB;
            }
            None => {}
        }
    }
    S_OK
}
unsafe extern "system" fn prop_set(_this: *mut (), _key: *const Key, _pv: *const u64) -> HResult {
    STG_E_ACCESSDENIED
}
unsafe extern "system" fn prop_commit(_this: *mut ()) -> HResult {
    STG_E_ACCESSDENIED
}
