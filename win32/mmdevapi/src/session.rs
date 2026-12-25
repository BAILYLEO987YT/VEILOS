//! The process's audio session: its volume and mute, its name, its state,
//! and those who want to hear of them changing.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::client::{self, Shared};
use crate::com::*;
use crate::device;
use crate::dllrt::Lock;
use crate::{wide_str, Bool, E_NOTFOUND, S_FALSE};

const IID_SIMPLE: Guid = Guid(0x87CE5498, 0x68D6, 0x44E5, [0x92, 0x15, 0x6D, 0xA4, 0x7E, 0xF8, 0x83, 0xD8]);
const IID_CONTROL: Guid = Guid(0xF4B1A599, 0x7266, 0x4319, [0xA8, 0xCA, 0xE7, 0x0A, 0xCB, 0x11, 0xE8, 0xCD]);
const IID_CONTROL2: Guid = Guid(0xBFB7FF88, 0x7239, 0x4FC9, [0x8F, 0xA2, 0x07, 0xC9, 0x50, 0xBE, 0x9C, 0x6D]);
const IID_MANAGER: Guid = Guid(0xBFA971F1, 0x4D5E, 0x40BB, [0x93, 0x5E, 0x96, 0x70, 0x39, 0xBF, 0xBE, 0xE4]);
const IID_MANAGER2: Guid = Guid(0x77AA99A0, 0x1BD6, 0x484F, [0x8B, 0xC7, 0x2C, 0x65, 0x4C, 0x9A, 0x9B, 0x6F]);
const IID_SESSIONS: Guid = Guid(0xE2F5BB11, 0x0570, 0x40CA, [0xAC, 0xDD, 0x3A, 0xA0, 0x12, 0x77, 0xDE, 0xE8]);
pub const MANAGER_IIDS: [Guid; 2] = [IID_MANAGER, IID_MANAGER2];

const NO_GUID: Guid = Guid(0, 0, 0, [0; 8]);

struct Session {
    volume: f32,
    mute: bool,
    /// The state last told: playing or not.
    active: bool,
    name: String,
    icon: String,
    group: Guid,
    /// IAudioSessionEvents.
    events: Vec<Held>,
}
static SESSION: Lock<Session> =
    Lock::new(Session { volume: 1.0, mute: false, active: false, name: String::new(), icon: String::new(), group: NO_GUID, events: Vec::new() });

pub fn gain() -> f32 {
    let s = SESSION.lock();
    if s.mute { 0.0 } else { s.volume }
}
pub fn watched() -> bool {
    !SESSION.lock().events.is_empty()
}

/// Calls each listener, with nothing locked: they may call back.
fn tell(f: impl Fn(*mut ())) {
    let events = SESSION.lock().events.clone();
    for e in events {
        f(e.0);
    }
}

/// A client started or stopped.
pub fn state_may_have_changed() {
    let active = client::any_started();
    {
        let mut s = SESSION.lock();
        if s.active == active {
            return;
        }
        s.active = active;
    }
    tell(|e| unsafe {
        method::<unsafe extern "system" fn(*mut (), u32) -> HResult>(e, 8)(e, active as u32);
    });
}
/// The endpoint went away.
pub fn device_gone() {
    tell(|e| unsafe {
        method::<unsafe extern "system" fn(*mut (), u32) -> HResult>(e, 9)(e, 0); // DisconnectReasonDeviceRemoval
    });
}

/// What IAudioClient::GetService finds here.
pub fn service(iid: &Guid, _client: &Shared) -> Option<*mut Head> {
    match *iid {
        IID_SIMPLE => Some(new(&SIMPLE, ()) as *mut Head),
        IID_CONTROL | IID_CONTROL2 => Some(new(&CONTROL, ()) as *mut Head),
        _ => None,
    }
}

// -----| ISimpleAudioVolume |-----

static SIMPLE: Kind = Kind::of::<(), 7>(&[IID_SIMPLE], &SIMPLE_V);
static SIMPLE_V: Vtbl<7> = vtbl!(set_volume, get_volume, set_mute, get_mute);

/// Change the volume or mute, and tell of it if it's a change.
unsafe fn change(context: *const Guid, f: impl FnOnce(&mut Session)) {
    let (volume, mute) = {
        let mut s = SESSION.lock();
        let was = (s.volume, s.mute);
        f(&mut s);
        if was == (s.volume, s.mute) {
            return;
        }
        (s.volume, s.mute)
    };
    client::regain();
    let context = if context.is_null() { &NO_GUID } else { context };
    tell(|e| unsafe {
        method::<unsafe extern "system" fn(*mut (), f32, Bool, *const Guid) -> HResult>(e, 5)(e, volume, mute as Bool, context);
    });
}

unsafe extern "system" fn set_volume(_this: *mut (), v: f32, context: *const Guid) -> HResult {
    if !(0.0..=1.0).contains(&v) {
        return E_INVALIDARG;
    }
    unsafe { change(context, |s| s.volume = v) };
    S_OK
}
unsafe extern "system" fn get_volume(_this: *mut (), out: *mut f32) -> HResult {
    unsafe { put(out, || SESSION.lock().volume) }
}
unsafe extern "system" fn set_mute(_this: *mut (), mute: Bool, context: *const Guid) -> HResult {
    unsafe { change(context, |s| s.mute = mute != 0) };
    S_OK
}
unsafe extern "system" fn get_mute(_this: *mut (), out: *mut Bool) -> HResult {
    unsafe { put(out, || SESSION.lock().mute as Bool) }
}

unsafe fn put<R>(out: *mut R, f: impl FnOnce() -> R) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = f() };
    S_OK
}

// -----| IAudioSessionControl and IAudioSessionControl2 |-----

static CONTROL: Kind = Kind::of::<(), 17>(&[IID_CONTROL, IID_CONTROL2], &CONTROL_V);
static CONTROL_V: Vtbl<17> = vtbl!(
    get_state,
    get_name,
    set_name,
    get_icon,
    set_icon,
    get_group,
    set_group,
    add_events,
    remove_events,
    // IAudioSessionControl2
    get_identifier,
    get_instance,
    get_process,
    is_system,
    set_ducking,
);

unsafe extern "system" fn get_state(_this: *mut (), out: *mut u32) -> HResult {
    unsafe { put(out, || client::any_started() as u32) }
}
unsafe extern "system" fn get_name(_this: *mut (), out: *mut *mut u16) -> HResult {
    let s = SESSION.lock().name.clone();
    unsafe { crate::text_out(&s, out) }
}
unsafe extern "system" fn get_icon(_this: *mut (), out: *mut *mut u16) -> HResult {
    let s = SESSION.lock().icon.clone();
    unsafe { crate::text_out(&s, out) }
}

type Named = unsafe extern "system" fn(*mut (), *const u16, *const Guid) -> HResult;

/// Sets the name or the icon and tells of it (`index` in the listeners').
unsafe fn set_text(text: *const u16, context: *const Guid, index: usize, f: impl FnOnce(&mut Session, String)) -> HResult {
    if text.is_null() {
        return E_POINTER;
    }
    let s = unsafe { wide_str(text) };
    f(&mut SESSION.lock(), s);
    let context = if context.is_null() { &NO_GUID } else { context };
    tell(|e| unsafe {
        method::<Named>(e, index)(e, text, context);
    });
    S_OK
}
unsafe extern "system" fn set_name(_this: *mut (), text: *const u16, context: *const Guid) -> HResult {
    unsafe { set_text(text, context, 3, |s, t| s.name = t) }
}
unsafe extern "system" fn set_icon(_this: *mut (), text: *const u16, context: *const Guid) -> HResult {
    unsafe { set_text(text, context, 4, |s, t| s.icon = t) }
}
unsafe extern "system" fn get_group(_this: *mut (), out: *mut Guid) -> HResult {
    unsafe { put(out, || SESSION.lock().group) }
}
unsafe extern "system" fn set_group(_this: *mut (), group: *const Guid, context: *const Guid) -> HResult {
    if group.is_null() {
        return E_POINTER;
    }
    let group = unsafe { *group };
    SESSION.lock().group = group;
    let context = if context.is_null() { &NO_GUID } else { context };
    tell(|e| unsafe {
        method::<unsafe extern "system" fn(*mut (), *const Guid, *const Guid) -> HResult>(e, 7)(e, &group, context);
    });
    S_OK
}

unsafe extern "system" fn add_events(_this: *mut (), events: *mut ()) -> HResult {
    if events.is_null() {
        return E_POINTER;
    }
    let held = unsafe { Held::new(events) };
    SESSION.lock().events.push(held);
    device::watch()
}
unsafe extern "system" fn remove_events(_this: *mut (), events: *mut ()) -> HResult {
    if events.is_null() {
        return E_POINTER;
    }
    let gone = {
        let mut s = SESSION.lock();
        s.events.iter().position(|e| e.0 == events).map(|i| s.events.remove(i))
    };
    if gone.is_some() { S_OK } else { E_NOTFOUND }
}

unsafe extern "system" fn get_identifier(_this: *mut (), out: *mut *mut u16) -> HResult {
    let pid = unsafe { crate::GetCurrentProcessId() };
    unsafe { crate::text_out(&format!("veilos.session.{pid}"), out) }
}
unsafe extern "system" fn get_instance(this: *mut (), out: *mut *mut u16) -> HResult {
    unsafe { get_identifier(this, out) }
}
unsafe extern "system" fn get_process(_this: *mut (), out: *mut u32) -> HResult {
    unsafe { put(out, || crate::GetCurrentProcessId()) }
}
unsafe extern "system" fn is_system(_this: *mut ()) -> HResult {
    S_FALSE
}
/// Nothing here turns other programs down for a call, so either choice holds.
unsafe extern "system" fn set_ducking(_this: *mut (), _opt_out: Bool) -> HResult {
    S_OK
}

// -----| IAudioSessionManager and IAudioSessionManager2 |-----

static MANAGER: Kind = Kind::of::<(), 10>(&MANAGER_IIDS, &MANAGER_V);
static MANAGER_V: Vtbl<10> = vtbl!(
    session_control,
    session_volume,
    // IAudioSessionManager2
    sessions,
    missing!("IAudioSessionManager2::RegisterSessionNotification"),
    missing!("IAudioSessionManager2::UnregisterSessionNotification"),
    missing!("IAudioSessionManager2::RegisterDuckNotification"),
    missing!("IAudioSessionManager2::UnregisterDuckNotification"),
);

pub fn new_manager() -> *mut Obj<()> {
    new(&MANAGER, ())
}
unsafe extern "system" fn session_control(_this: *mut (), _session: *const Guid, _flags: u32, out: *mut *mut Obj<()>) -> HResult {
    unsafe { give(out, &CONTROL, ()) }
}
unsafe extern "system" fn session_volume(_this: *mut (), _session: *const Guid, _flags: u32, out: *mut *mut Obj<()>) -> HResult {
    unsafe { give(out, &SIMPLE, ()) }
}

/// The sessions a program can see: its own.
static SESSIONS: Kind = Kind::of::<(), 5>(&[IID_SESSIONS], &SESSIONS_V);
static SESSIONS_V: Vtbl<5> = vtbl!(session_count, session_at);

unsafe extern "system" fn sessions(_this: *mut (), out: *mut *mut Obj<()>) -> HResult {
    unsafe { give(out, &SESSIONS, ()) }
}
unsafe extern "system" fn session_count(_this: *mut (), out: *mut i32) -> HResult {
    unsafe { put(out, || 1) }
}
unsafe extern "system" fn session_at(_this: *mut (), i: i32, out: *mut *mut Obj<()>) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    if i != 0 {
        unsafe { *out = null_mut() };
        return E_INVALIDARG;
    }
    unsafe { give(out, &CONTROL, ()) }
}
