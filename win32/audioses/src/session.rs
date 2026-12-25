//! Audio sessions: a group of a program's streams with a volume, a mute and
//! a name of their own, and the session manager that finds them.
//!
//! Sessions live in this process: a program sees and controls its own, and
//! another program's sessions aren't listed.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use sndrt::com::{add_ref, body, hand_out, query_interface, release, slot, Com, Guid, Ptr, Unknown, Vtbl};
use sndrt::dispatch::post;
use sndrt::lock::Lock;
use sndrt::{out_str, sys, utf16, wstr, Bool, HResult, E_INVALIDARG, E_NOTFOUND, E_NOTIMPL, E_POINTER, S_FALSE, S_OK};

use crate::client::Client;

pub const IID_MANAGER: Guid = Guid(0xbfa971f1, 0x4d5e, 0x40bb, [0x93, 0x5e, 0x96, 0x70, 0x39, 0xbf, 0xbe, 0xe4]);
pub const IID_MANAGER2: Guid = Guid(0x77aa99a0, 0x1bd6, 0x484f, [0x8b, 0xc7, 0x2c, 0x65, 0x4c, 0x9a, 0x9b, 0x6f]);
pub const IID_CONTROL: Guid = Guid(0xf4b1a599, 0x7266, 0x4319, [0xa8, 0xca, 0xe7, 0x0a, 0xcb, 0x11, 0xe8, 0xcd]);
pub const IID_CONTROL2: Guid = Guid(0xbfb7ff88, 0x7239, 0x4fc9, [0x8f, 0xa2, 0x07, 0xc9, 0x50, 0xbe, 0x9c, 0x6d]);
pub const IID_SIMPLEVOLUME: Guid = Guid(0x87ce5498, 0x68d6, 0x44e5, [0x92, 0x15, 0x6d, 0xa4, 0x7e, 0xf8, 0x83, 0xd8]);
pub const IID_CHANNELVOLUME: Guid = Guid(0x1c158861, 0xb533, 0x4b30, [0xb1, 0xcf, 0xe8, 0x53, 0xe5, 0x1c, 0x59, 0xb8]);
const IID_ENUMERATOR: Guid = Guid(0xe2f5bb11, 0x0570, 0x40ca, [0xac, 0xdd, 0x3a, 0xa0, 0x12, 0x77, 0xde, 0xe8]);

const INACTIVE: u32 = 0;
const ACTIVE: u32 = 1;
const EXPIRED: u32 = 2;

// -----| a session |-----

struct State {
    volume: f32,
    muted: bool,
    channels: Vec<f32>,
    name: Vec<u16>,
    icon: Vec<u16>,
    grouping: Guid,
    clients: Vec<Weak<Client>>,
    /// Streams initialized, and of those the ones running.
    streams: u32,
    running: u32,
    state: u32,
    sinks: Vec<Unknown>,
}

pub struct Session {
    guid: Guid,
    st: Lock<State>,
}

/// Every session of this process. A session stays for the process's life,
/// so its volume is there when the program opens another stream in it.
static SESSIONS: Lock<Vec<Arc<Session>>> = Lock::new(Vec::new());
/// RegisterSessionNotification's callbacks.
static CREATED: Lock<Vec<Unknown>> = Lock::new(Vec::new());

/// The session `guid` (all zeros: the program's default one), made if new.
fn find(guid: &Guid) -> Arc<Session> {
    let s = {
        let mut all = SESSIONS.lock();
        if let Some(s) = all.iter().find(|s| s.guid == *guid) {
            return s.clone();
        }
        let s = Arc::new(Session {
            guid: *guid,
            st: Lock::new(State {
                volume: 1.0,
                muted: false,
                channels: Vec::new(),
                name: Vec::new(),
                icon: Vec::new(),
                grouping: Guid::default(),
                clients: Vec::new(),
                streams: 0,
                running: 0,
                state: INACTIVE,
                sinks: Vec::new(),
            }),
        });
        all.push(s.clone());
        s
    };
    let sinks = CREATED.lock().clone();
    if !sinks.is_empty() {
        let new = s.clone();
        post(move || {
            for k in sinks {
                let c = create_control(new.clone());
                unsafe {
                    let f: unsafe extern "system" fn(Ptr, Ptr) -> HResult = core::mem::transmute(slot(k.ptr(), 3));
                    f(k.ptr(), c);
                    Unknown::release_raw(c);
                }
            }
        });
    }
    s
}

/// A stream of `channels` joins session `guid`.
pub fn join(guid: &Guid, channels: u16, client: &Arc<Client>) -> Arc<Session> {
    let s = find(guid);
    {
        let mut st = s.st.lock();
        st.streams += 1;
        st.clients.retain(|c| c.strong_count() > 0);
        st.clients.push(Arc::downgrade(client));
        while st.channels.len() < channels as usize {
            st.channels.push(1.0);
        }
    }
    s.refresh_state();
    s
}

impl Session {
    /// The volume streams play at (0 when muted), and each channel's.
    pub fn volume(&self) -> (f32, Vec<f32>) {
        let st = self.st.lock();
        (if st.muted { 0.0 } else { st.volume }, st.channels.clone())
    }

    pub fn stream_started(&self) {
        self.st.lock().running += 1;
        self.refresh_state();
    }
    pub fn stream_stopped(&self) {
        self.st.lock().running -= 1;
        self.refresh_state();
    }
    /// A stream is gone.
    pub fn leave(&self) {
        self.st.lock().streams -= 1;
        self.refresh_state();
    }

    /// Active with a stream running, expired once its last stream is gone.
    fn refresh_state(&self) {
        let new = {
            let mut st = self.st.lock();
            let new = if st.running > 0 {
                ACTIVE
            } else if st.streams > 0 {
                INACTIVE
            } else {
                EXPIRED
            };
            if new == st.state {
                return;
            }
            st.state = new;
            new
        };
        self.tell(move |k| unsafe {
            let f: unsafe extern "system" fn(Ptr, u32) -> HResult = core::mem::transmute(slot(k, 8));
            f(k, new);
        });
    }

    /// Call every IAudioSessionEvents registered, on the callback thread.
    fn tell(&self, call: impl Fn(Ptr) + Send + 'static) {
        let sinks = self.st.lock().sinks.clone();
        if !sinks.is_empty() {
            post(move || sinks.iter().for_each(|k| call(k.ptr())));
        }
    }

    /// The volume changed: tell the streams.
    fn apply(&self) {
        let clients: Vec<Weak<Client>> = self.st.lock().clients.clone();
        for c in clients {
            if let Some(c) = c.upgrade() {
                c.volume_changed();
            }
        }
    }

    fn tell_volume(&self, ctx: Guid) {
        let (v, m) = {
            let st = self.st.lock();
            (st.volume, st.muted as Bool)
        };
        self.tell(move |k| unsafe {
            let f: unsafe extern "system" fn(Ptr, f32, Bool, *const Guid) -> HResult = core::mem::transmute(slot(k, 5));
            f(k, v, m, &ctx);
        });
    }

    fn tell_channels(&self, changed: u32, ctx: Guid) {
        let ch = self.st.lock().channels.clone();
        self.tell(move |k| unsafe {
            let f: unsafe extern "system" fn(Ptr, u32, *const f32, u32, *const Guid) -> HResult = core::mem::transmute(slot(k, 6));
            f(k, ch.len() as u32, ch.as_ptr(), changed, &ctx);
        });
    }
}

/// The event context a call came with (null: all zeros).
unsafe fn context(ctx: *const Guid) -> Guid {
    if ctx.is_null() { Guid::default() } else { unsafe { *ctx } }
}

// -----| IAudioSessionControl2, ISimpleAudioVolume, IChannelAudioVolume |-----

struct Control(Arc<Session>);

/// One object with a session's three interfaces.
pub fn create_control(s: Arc<Session>) -> Ptr {
    Com::create(
        [CONTROL.ptr(), SIMPLEVOLUME.ptr(), CHANNELVOLUME.ptr()],
        &[(IID_CONTROL, 0), (IID_CONTROL2, 0), (IID_SIMPLEVOLUME, 1), (IID_CHANNELVOLUME, 2)],
        Control(s),
    )
}

unsafe fn session<'a, const I: usize>(this: Ptr) -> &'a Arc<Session> {
    unsafe { &body::<Control, 3, I>(this).0 }
}

unsafe extern "system" fn sc_get_state(this: Ptr, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = session::<0>(this).st.lock().state };
    S_OK
}

unsafe extern "system" fn sc_get_name(this: Ptr, out: *mut *mut u16) -> HResult {
    let s = unsafe { session::<0>(this) }.st.lock().name.clone();
    unsafe { out_str(out, &s) }
}

unsafe extern "system" fn sc_set_name(this: Ptr, name: *const u16, ctx: *const Guid) -> HResult {
    if name.is_null() {
        return E_POINTER;
    }
    let s = unsafe { session::<0>(this) };
    let (text, ctx) = unsafe { (wstr(name).to_vec(), context(ctx)) };
    s.st.lock().name = text.clone();
    tell_text(s, 3, text, ctx);
    S_OK
}

unsafe extern "system" fn sc_get_icon(this: Ptr, out: *mut *mut u16) -> HResult {
    let s = unsafe { session::<0>(this) }.st.lock().icon.clone();
    unsafe { out_str(out, &s) }
}

unsafe extern "system" fn sc_set_icon(this: Ptr, icon: *const u16, ctx: *const Guid) -> HResult {
    if icon.is_null() {
        return E_POINTER;
    }
    let s = unsafe { session::<0>(this) };
    let (text, ctx) = unsafe { (wstr(icon).to_vec(), context(ctx)) };
    s.st.lock().icon = text.clone();
    tell_text(s, 4, text, ctx);
    S_OK
}

/// OnDisplayNameChanged (method 3) and OnIconPathChanged (4).
fn tell_text(s: &Session, method: usize, mut text: Vec<u16>, ctx: Guid) {
    text.push(0);
    s.tell(move |k| unsafe {
        let f: unsafe extern "system" fn(Ptr, *const u16, *const Guid) -> HResult = core::mem::transmute(slot(k, method));
        f(k, text.as_ptr(), &ctx);
    });
}

unsafe extern "system" fn sc_get_grouping(this: Ptr, out: *mut Guid) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = session::<0>(this).st.lock().grouping };
    S_OK
}

unsafe extern "system" fn sc_set_grouping(this: Ptr, group: *const Guid, ctx: *const Guid) -> HResult {
    if group.is_null() {
        return E_POINTER;
    }
    let s = unsafe { session::<0>(this) };
    let (group, ctx) = unsafe { (*group, context(ctx)) };
    s.st.lock().grouping = group;
    s.tell(move |k| unsafe {
        let f: unsafe extern "system" fn(Ptr, *const Guid, *const Guid) -> HResult = core::mem::transmute(slot(k, 7));
        f(k, &group, &ctx);
    });
    S_OK
}

unsafe extern "system" fn sc_register(this: Ptr, sink: Ptr) -> HResult {
    if sink.is_null() {
        return E_POINTER;
    }
    let sink = unsafe { Unknown::new(sink) };
    unsafe { session::<0>(this) }.st.lock().sinks.push(sink);
    S_OK
}

unsafe extern "system" fn sc_unregister(this: Ptr, sink: Ptr) -> HResult {
    if sink.is_null() {
        return E_POINTER;
    }
    let gone = remove(&mut unsafe { session::<0>(this) }.st.lock().sinks, sink);
    if gone.is_some() { S_OK } else { E_NOTFOUND }
}

/// Take a callback out of a list; the caller lets go of it once the list's
/// lock is free (its Release is the program's code).
fn remove(list: &mut Vec<Unknown>, sink: Ptr) -> Option<Unknown> {
    list.iter().position(|k| k.ptr() == sink).map(|i| list.remove(i))
}

/// "endpoint id|program%b{session GUID}", as Windows builds it.
fn identifier(s: &Session) -> Vec<u16> {
    let mut v = sndrt::endpoint_id();
    v.push(b'|' as u16);
    let mut path = [0u16; 520];
    let n = unsafe { sys::GetModuleFileNameW(0, path.as_mut_ptr(), path.len() as u32) } as usize;
    v.extend_from_slice(&path[..n.min(path.len())]);
    v.extend_from_slice(&utf16("%b"));
    v.extend_from_slice(&s.guid.text());
    v
}

unsafe extern "system" fn sc_get_identifier(this: Ptr, out: *mut *mut u16) -> HResult {
    unsafe { out_str(out, &identifier(session::<0>(this))) }
}

unsafe extern "system" fn sc_get_instance_identifier(this: Ptr, out: *mut *mut u16) -> HResult {
    let mut v = identifier(unsafe { session::<0>(this) });
    let pid = unsafe { sys::GetCurrentProcessId() };
    v.extend_from_slice(&utf16(&alloc::format!("|1%b{pid}")));
    unsafe { out_str(out, &v) }
}

unsafe extern "system" fn sc_get_process_id(_this: Ptr, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = sys::GetCurrentProcessId() };
    S_OK
}

/// S_FALSE: these are programs' sessions.
unsafe extern "system" fn sc_is_system_sounds(_this: Ptr) -> HResult {
    S_FALSE
}

/// Whether other programs' calls may turn this session down. Nothing here
/// ever does, so opting out holds as it is.
unsafe extern "system" fn sc_set_ducking(_this: Ptr, _opt_out: Bool) -> HResult {
    S_OK
}

static CONTROL: Vtbl<17> = Vtbl([
    query_interface::<Control, 3, 0> as *const (),
    add_ref::<Control, 3, 0> as *const (),
    release::<Control, 3, 0> as *const (),
    sc_get_state as *const (),
    sc_get_name as *const (),
    sc_set_name as *const (),
    sc_get_icon as *const (),
    sc_set_icon as *const (),
    sc_get_grouping as *const (),
    sc_set_grouping as *const (),
    sc_register as *const (),
    sc_unregister as *const (),
    sc_get_identifier as *const (),
    sc_get_instance_identifier as *const (),
    sc_get_process_id as *const (),
    sc_is_system_sounds as *const (),
    sc_set_ducking as *const (),
]);

unsafe extern "system" fn vol_set_master(this: Ptr, v: f32, ctx: *const Guid) -> HResult {
    if !(0.0..=1.0).contains(&v) {
        return E_INVALIDARG;
    }
    let s = unsafe { session::<1>(this) };
    let changed = core::mem::replace(&mut s.st.lock().volume, v) != v;
    if changed {
        s.apply();
        s.tell_volume(unsafe { context(ctx) });
    }
    S_OK
}

unsafe extern "system" fn vol_get_master(this: Ptr, out: *mut f32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = session::<1>(this).st.lock().volume };
    S_OK
}

unsafe extern "system" fn vol_set_mute(this: Ptr, m: Bool, ctx: *const Guid) -> HResult {
    let s = unsafe { session::<1>(this) };
    let changed = core::mem::replace(&mut s.st.lock().muted, m != 0) != (m != 0);
    if changed {
        s.apply();
        s.tell_volume(unsafe { context(ctx) });
    }
    S_OK
}

unsafe extern "system" fn vol_get_mute(this: Ptr, out: *mut Bool) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = session::<1>(this).st.lock().muted as Bool };
    S_OK
}

static SIMPLEVOLUME: Vtbl<7> = Vtbl([
    query_interface::<Control, 3, 1> as *const (),
    add_ref::<Control, 3, 1> as *const (),
    release::<Control, 3, 1> as *const (),
    vol_set_master as *const (),
    vol_get_master as *const (),
    vol_set_mute as *const (),
    vol_get_mute as *const (),
]);

unsafe extern "system" fn ch_get_count(this: Ptr, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = session::<2>(this).st.lock().channels.len() as u32 };
    S_OK
}

unsafe extern "system" fn ch_set(this: Ptr, i: u32, v: f32, ctx: *const Guid) -> HResult {
    if !(0.0..=1.0).contains(&v) {
        return E_INVALIDARG;
    }
    let s = unsafe { session::<2>(this) };
    match s.st.lock().channels.get_mut(i as usize) {
        Some(c) => *c = v,
        None => return E_INVALIDARG,
    }
    s.apply();
    s.tell_channels(i, unsafe { context(ctx) });
    S_OK
}

unsafe extern "system" fn ch_get(this: Ptr, i: u32, out: *mut f32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    match unsafe { session::<2>(this) }.st.lock().channels.get(i as usize) {
        Some(v) => unsafe { *out = *v },
        None => return E_INVALIDARG,
    }
    S_OK
}

unsafe extern "system" fn ch_set_all(this: Ptr, n: u32, v: *const f32, ctx: *const Guid) -> HResult {
    if v.is_null() {
        return E_POINTER;
    }
    let s = unsafe { session::<2>(this) };
    {
        let mut st = s.st.lock();
        if n as usize != st.channels.len() {
            return E_INVALIDARG;
        }
        let v = unsafe { core::slice::from_raw_parts(v, n as usize) };
        if v.iter().any(|v| !(0.0..=1.0).contains(v)) {
            return E_INVALIDARG;
        }
        st.channels.copy_from_slice(v);
    }
    s.apply();
    // Which channel changed: more than one, -1.
    s.tell_channels(u32::MAX, unsafe { context(ctx) });
    S_OK
}

unsafe extern "system" fn ch_get_all(this: Ptr, n: u32, out: *mut f32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let st = unsafe { session::<2>(this) }.st.lock();
    if n as usize != st.channels.len() {
        return E_INVALIDARG;
    }
    unsafe { core::ptr::copy_nonoverlapping(st.channels.as_ptr(), out, n as usize) };
    S_OK
}

static CHANNELVOLUME: Vtbl<8> = Vtbl([
    query_interface::<Control, 3, 2> as *const (),
    add_ref::<Control, 3, 2> as *const (),
    release::<Control, 3, 2> as *const (),
    ch_get_count as *const (),
    ch_set as *const (),
    ch_get as *const (),
    ch_set_all as *const (),
    ch_get_all as *const (),
]);

// -----| IAudioSessionManager2 |-----

struct Manager;

pub fn create_manager() -> Ptr {
    Com::create([MANAGER.ptr()], &[(IID_MANAGER, 0), (IID_MANAGER2, 0)], Manager)
}

unsafe fn session_part(guid: *const Guid, iid: &Guid, out: *mut Ptr) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let s = find(&unsafe { context(guid) });
    unsafe { hand_out(create_control(s), iid, out) }
}

unsafe extern "system" fn mg_get_control(_this: Ptr, guid: *const Guid, _flags: u32, out: *mut Ptr) -> HResult {
    unsafe { session_part(guid, &IID_CONTROL, out) }
}

unsafe extern "system" fn mg_get_volume(_this: Ptr, guid: *const Guid, _flags: u32, out: *mut Ptr) -> HResult {
    unsafe { session_part(guid, &IID_SIMPLEVOLUME, out) }
}

unsafe extern "system" fn mg_get_enumerator(_this: Ptr, out: *mut Ptr) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let all = SESSIONS.lock().clone();
    unsafe { *out = Com::create([ENUMERATOR.ptr()], &[(IID_ENUMERATOR, 0)], Enumerator(all)) };
    S_OK
}

unsafe extern "system" fn mg_register(_this: Ptr, sink: Ptr) -> HResult {
    if sink.is_null() {
        return E_POINTER;
    }
    let sink = unsafe { Unknown::new(sink) };
    CREATED.lock().push(sink);
    S_OK
}

unsafe extern "system" fn mg_unregister(_this: Ptr, sink: Ptr) -> HResult {
    if sink.is_null() {
        return E_POINTER;
    }
    let gone = remove(&mut CREATED.lock(), sink);
    if gone.is_some() { S_OK } else { E_NOTFOUND }
}

/// News of other programs' calls turning this one down: there never is any,
/// and no way to say so but this.
unsafe extern "system" fn mg_register_duck(_this: Ptr, _id: *const u16, _sink: Ptr) -> HResult {
    E_NOTIMPL
}

unsafe extern "system" fn mg_unregister_duck(_this: Ptr, _sink: Ptr) -> HResult {
    E_NOTIMPL
}

static MANAGER: Vtbl<10> = Vtbl([
    query_interface::<Manager, 1, 0> as *const (),
    add_ref::<Manager, 1, 0> as *const (),
    release::<Manager, 1, 0> as *const (),
    mg_get_control as *const (),
    mg_get_volume as *const (),
    mg_get_enumerator as *const (),
    mg_register as *const (),
    mg_unregister as *const (),
    mg_register_duck as *const (),
    mg_unregister_duck as *const (),
]);

struct Enumerator(Vec<Arc<Session>>);

unsafe extern "system" fn en_get_count(this: Ptr, out: *mut i32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = body::<Enumerator, 1, 0>(this).0.len() as i32 };
    S_OK
}

unsafe extern "system" fn en_get_session(this: Ptr, i: i32, out: *mut Ptr) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let all = unsafe { &body::<Enumerator, 1, 0>(this).0 };
    let Some(s) = usize::try_from(i).ok().and_then(|i| all.get(i)) else { return E_INVALIDARG };
    unsafe { *out = create_control(s.clone()) };
    S_OK
}

static ENUMERATOR: Vtbl<5> = Vtbl([
    query_interface::<Enumerator, 1, 0> as *const (),
    add_ref::<Enumerator, 1, 0> as *const (),
    release::<Enumerator, 1, 0> as *const (),
    en_get_count as *const (),
    en_get_session as *const (),
]);
