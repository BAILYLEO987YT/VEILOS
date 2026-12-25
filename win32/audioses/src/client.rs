//! IAudioClient, IAudioClient2, IAudioClient3 and their services.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use sndrt::com::{add_ref, body, hand_out, query_interface, release, Com, Guid, Ptr, Vtbl};
use sndrt::fmt::{format_len, Fmt, SUBTYPE_TAIL, WAVE_FORMAT_EXTENSIBLE, WAVE_FORMAT_IEEE_FLOAT};
use sndrt::lock::Lock;
use sndrt::stream::{self, Stream};
use sndrt::{hr, sys, Handle, HResult, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

use crate::session::{self, Session};
use crate::*;

pub const IID_AUDIOCLIENT: Guid = Guid(0x1cb9ad4c, 0xdbfa, 0x4c32, [0xb1, 0x78, 0xc2, 0xf5, 0x68, 0xa7, 0x03, 0xb2]);
pub const IID_AUDIOCLIENT2: Guid = Guid(0x726778cd, 0xf60a, 0x4eda, [0x82, 0xde, 0xe4, 0x76, 0x10, 0xcd, 0x78, 0xaa]);
pub const IID_AUDIOCLIENT3: Guid = Guid(0x7ed4ee07, 0x8e67, 0x4cd4, [0x8c, 0x1a, 0x2b, 0x7a, 0x59, 0x87, 0xad, 0x42]);
const IID_RENDERCLIENT: Guid = Guid(0xf294acfc, 0x3146, 0x4483, [0xa7, 0xbf, 0xad, 0xdc, 0xa7, 0xc2, 0x60, 0xe2]);
const IID_CAPTURECLIENT: Guid = Guid(0xc8adbd64, 0xe71e, 0x48a0, [0xa4, 0xde, 0x18, 0x5c, 0x39, 0x5c, 0xd3, 0x17]);
const IID_AUDIOCLOCK: Guid = Guid(0xcd63314f, 0x3fba, 0x4a1b, [0x81, 0x2c, 0xef, 0x96, 0x35, 0x87, 0x28, 0xe7]);
const IID_AUDIOCLOCK2: Guid = Guid(0x6f49ff73, 0x6727, 0x49ac, [0xa0, 0x08, 0xd9, 0x8c, 0xf5, 0xe7, 0x00, 0x48]);
const IID_CLOCKADJUSTMENT: Guid = Guid(0xf6e4c0a0, 0x46d9, 0x4fb8, [0xbe, 0x21, 0x57, 0xa3, 0xef, 0x2b, 0x62, 0x6c]);
const IID_STREAMVOLUME: Guid = Guid(0x93014887, 0x242d, 0x4068, [0x8a, 0x15, 0xcf, 0x5e, 0x93, 0xb9, 0x0f, 0xe3]);

/// The mixer's format, and WASAPI's 10 ms engine period in it.
const MIX_RATE: u32 = 48_000;
const MIX_CHANNELS: u16 = 2;
const PERIOD_FRAMES: u32 = MIX_RATE / 100;
const PERIOD_HNS: i64 = 100_000;
/// The shortest shared-mode buffer: 22 ms, as Windows gives (1056 frames at
/// 48 kHz).
const MIN_BUFFER_HNS: i64 = 220_000;
/// The longest: 2 s, as on Windows.
const MAX_BUFFER_HNS: i64 = 20_000_000;

const SHAREMODE_SHARED: u32 = 0;
const SHAREMODE_EXCLUSIVE: u32 = 1;

const FLAG_CROSSPROCESS: u32 = 0x0001_0000;
const FLAG_LOOPBACK: u32 = 0x0002_0000;
const FLAG_EVENTCALLBACK: u32 = 0x0004_0000;
const FLAG_NOPERSIST: u32 = 0x0008_0000;
const FLAG_RATEADJUST: u32 = 0x0010_0000;
const FLAG_SRC_DEFAULT_QUALITY: u32 = 0x0800_0000;
const FLAG_SESSION: u32 = 0x7000_0000;
const FLAG_AUTOCONVERTPCM: u32 = 0x8000_0000;

const BUFFERFLAGS_SILENT: u32 = 2;

// -----| the event a client in event mode waits for |-----

const STOPPED: u32 = 0;
const RUNNING: u32 = 1;
const QUIT: u32 = 2;

/// A thread that sets the program's event every engine period while the
/// stream runs.
struct Ticker {
    shared: Arc<TickerState>,
    thread: Handle,
}

struct TickerState {
    mode: AtomicU32,
    wake: Handle,
    event: Handle,
}

unsafe extern "system" fn tick(p: usize) -> u32 {
    let s = unsafe { Arc::from_raw(p as *const TickerState) };
    let mut next = 0u64;
    loop {
        match s.mode.load(Ordering::Acquire) {
            QUIT => return 0,
            RUNNING => {
                let now = sys::now_100ns();
                if next == 0 {
                    next = now + PERIOD_HNS as u64;
                }
                if now >= next {
                    unsafe { sys::SetEvent(s.event) };
                    next += PERIOD_HNS as u64;
                    if next <= now {
                        next = now + PERIOD_HNS as u64; // held up: no burst
                    }
                }
                let ms = (next - now).div_ceil(10_000) as u32;
                unsafe { sys::WaitForSingleObject(s.wake, ms) };
            }
            _ => {
                next = 0;
                unsafe { sys::WaitForSingleObject(s.wake, sys::INFINITE) };
            }
        }
    }
}

impl Ticker {
    fn new(event: Handle) -> Option<Ticker> {
        let wake = unsafe { sys::CreateEventW(0, 0, 0, core::ptr::null()) };
        if wake == 0 {
            return None;
        }
        let shared = Arc::new(TickerState { mode: AtomicU32::new(STOPPED), wake, event });
        let p = Arc::into_raw(shared.clone());
        let thread = unsafe { sys::CreateThread(0, 0, tick, p as usize, 0, core::ptr::null_mut()) };
        if thread == 0 {
            drop(unsafe { Arc::from_raw(p) });
            unsafe { sys::CloseHandle(wake) };
            return None;
        }
        Some(Ticker { shared, thread })
    }
    fn set(&self, mode: u32) {
        self.shared.mode.store(mode, Ordering::Release);
        unsafe { sys::SetEvent(self.shared.wake) };
    }
}

impl Drop for Ticker {
    /// Waits for the thread, so the event isn't set once the client is gone
    /// (the program closes it then).
    fn drop(&mut self) {
        self.set(QUIT);
        unsafe {
            sys::WaitForSingleObject(self.thread, sys::INFINITE);
            sys::CloseHandle(self.thread);
            sys::CloseHandle(self.shared.wake);
        }
    }
}

// -----| a client |-----

struct State {
    line: Option<Line>,
    event: Handle,
}

/// What Initialize sets up.
struct Line {
    fmt: Fmt,
    stream: Stream,
    /// The buffer's length.
    frames: u32,
    flags: u32,
    session: Arc<Session>,
    running: bool,
    /// Frames GetBuffer gave out and ReleaseBuffer hasn't taken back.
    pending: Option<u32>,
    /// What GetBuffer hands out: a whole buffer in the program's format.
    buffer: Vec<u8>,
    /// The same as the kernel takes it.
    wire: Vec<u8>,
    volumes: Vec<f32>,
    /// The stream's byte count when the position was last reset, and the
    /// furthest position given since (it never goes back).
    base: u64,
    furthest: u64,
    ticker: Option<Ticker>,
}

pub struct Client {
    state: Lock<State>,
}

impl Line {
    fn padding(&self) -> u32 {
        self.stream.position().queued / self.fmt.out_block() as u32
    }

    /// Frames heard since the last reset.
    fn position(&mut self) -> u64 {
        let heard = self.stream.position().heard.saturating_sub(self.base) / self.fmt.out_block() as u64;
        self.furthest = self.furthest.max(heard);
        self.furthest
    }

    /// Give the kernel this stream's volume: the session's, times each
    /// channel's (with more than two, `convert` applies those).
    fn apply_volume(&self) {
        let (master, ch) = self.session.volume();
        let v = |i: usize| {
            if self.fmt.channels > 2 {
                return 1.0;
            }
            let i = i.min(self.fmt.channels as usize - 1);
            self.volumes[i] as f64 * ch.get(i).copied().unwrap_or(1.0) as f64
        };
        self.stream.set_gain(master as f64 * v(0), master as f64 * v(1));
    }

    /// Each channel's volume for `convert`'s downmix.
    fn mix_volumes(&self) -> Vec<f32> {
        let (_, ch) = self.session.volume();
        self.volumes.iter().enumerate().map(|(i, v)| v * ch.get(i).copied().unwrap_or(1.0)).collect()
    }
}

impl Client {
    /// The session's volume changed.
    pub fn volume_changed(&self) {
        if let Some(l) = &self.state.lock().line {
            l.apply_volume();
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Line) -> Result<R, HResult>) -> Result<R, HResult> {
        match self.state.lock().line.as_mut() {
            Some(l) => f(l),
            None => Err(E_NOT_INITIALIZED),
        }
    }

    fn initialize(self: &Arc<Self>, flags: u32, hns: i64, wfx: *const u8, guid: *const Guid) -> HResult {
        if wfx.is_null() {
            return E_POINTER;
        }
        let known = FLAG_CROSSPROCESS | FLAG_LOOPBACK | FLAG_EVENTCALLBACK | FLAG_NOPERSIST | FLAG_RATEADJUST
            | FLAG_SRC_DEFAULT_QUALITY | FLAG_SESSION | FLAG_AUTOCONVERTPCM;
        if flags & !known != 0 {
            return E_INVALID_STREAM_FLAG;
        }
        if hns < 0 {
            return E_INVALIDARG;
        }
        let mut st = self.state.lock();
        if st.line.is_some() {
            return E_ALREADY_INITIALIZED;
        }
        if flags & FLAG_LOOPBACK != 0 {
            return E_ENDPOINT_CREATE_FAILED; // recording what plays isn't there
        }
        let Some(fmt) = (unsafe { Fmt::parse(wfx, format_len(wfx)) }) else { return E_UNSUPPORTED_FORMAT };
        if flags & FLAG_AUTOCONVERTPCM == 0 && !is_mix_format(&fmt) {
            return E_UNSUPPORTED_FORMAT;
        }
        let hns = hns.clamp(MIN_BUFFER_HNS, MAX_BUFFER_HNS) as u64;
        let frames = (hns * fmt.rate as u64).div_ceil(10_000_000) as u32;
        let stream = match Stream::open(fmt.rate, fmt.out_channels(), fmt.out_bits(), frames) {
            Ok(s) => s,
            Err(nt_abi::status::NO_MEMORY) => return E_OUTOFMEMORY,
            Err(nt_abi::status::INVALID_PARAMETER) => return E_UNSUPPORTED_FORMAT,
            Err(_) => return E_DEVICE_INVALIDATED,
        };
        stream.pause();
        let guid = if guid.is_null() { Guid::default() } else { unsafe { *guid } };
        let session = session::join(&guid, fmt.channels, self);
        let line = Line {
            fmt,
            stream,
            frames,
            flags,
            session,
            running: false,
            pending: None,
            buffer: alloc::vec![0; frames as usize * fmt.block],
            wire: Vec::with_capacity(frames as usize * fmt.out_block()),
            volumes: alloc::vec![1.0; fmt.channels as usize],
            base: 0,
            furthest: 0,
            ticker: None,
        };
        line.apply_volume();
        st.line = Some(line);
        S_OK
    }

    fn start(&self) -> HResult {
        let session = {
            let mut st = self.state.lock();
            let event = st.event;
            let Some(l) = st.line.as_mut() else { return E_NOT_INITIALIZED };
            if l.running {
                return E_NOT_STOPPED;
            }
            if !stream::present() {
                return E_DEVICE_INVALIDATED;
            }
            if l.flags & FLAG_EVENTCALLBACK != 0 {
                if event == 0 {
                    return E_EVENTHANDLE_NOT_SET;
                }
                if l.ticker.is_none() {
                    l.ticker = Ticker::new(event);
                }
                let Some(t) = &l.ticker else { return E_OUTOFMEMORY };
                t.set(RUNNING);
            }
            l.stream.resume();
            l.running = true;
            l.session.clone()
        };
        session.stream_started();
        S_OK
    }

    fn stop(&self) -> HResult {
        let session = {
            let mut st = self.state.lock();
            let Some(l) = st.line.as_mut() else { return E_NOT_INITIALIZED };
            if !l.running {
                return S_FALSE;
            }
            l.stream.pause();
            if let Some(t) = &l.ticker {
                t.set(STOPPED);
            }
            l.running = false;
            l.session.clone()
        };
        session.stream_stopped();
        S_OK
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let line = self.state.lock().line.take();
        if let Some(l) = line {
            if l.running {
                l.session.stream_stopped();
            }
            l.session.leave();
        }
    }
}

/// A format shared mode takes without AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM:
/// the mixer's rate and channels, whatever the sample size.
fn is_mix_format(f: &Fmt) -> bool {
    f.rate == MIX_RATE && f.channels == MIX_CHANNELS
}

/// GetMixFormat's WAVEFORMATEXTENSIBLE, in CoTaskMemAlloc's memory.
fn mix_format() -> *mut u8 {
    let mut w = [0u8; 40];
    w[0..2].copy_from_slice(&WAVE_FORMAT_EXTENSIBLE.to_le_bytes());
    w[2..4].copy_from_slice(&MIX_CHANNELS.to_le_bytes());
    w[4..8].copy_from_slice(&MIX_RATE.to_le_bytes());
    w[8..12].copy_from_slice(&(MIX_RATE * 8).to_le_bytes());
    w[12..14].copy_from_slice(&8u16.to_le_bytes());
    w[14..16].copy_from_slice(&32u16.to_le_bytes());
    w[16..18].copy_from_slice(&22u16.to_le_bytes());
    w[18..20].copy_from_slice(&32u16.to_le_bytes());
    w[20..24].copy_from_slice(&3u32.to_le_bytes()); // front left and right
    w[24..28].copy_from_slice(&(WAVE_FORMAT_IEEE_FLOAT as u32).to_le_bytes());
    w[28..40].copy_from_slice(&SUBTYPE_TAIL);
    let p = unsafe { sys::CoTaskMemAlloc(40) };
    if !p.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), p, 40) };
    }
    p
}

fn result(r: Result<(), HResult>) -> HResult {
    match r {
        Ok(()) => S_OK,
        Err(e) => e,
    }
}

/// Write `v` through `out`, if there's somewhere to.
unsafe fn give<T>(out: *mut T, v: Result<T, HResult>) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    match v {
        Ok(v) => {
            unsafe { *out = v };
            S_OK
        }
        Err(e) => e,
    }
}

// -----| IAudioClient3 |-----

struct ClientObj(Arc<Client>);

pub fn create() -> Ptr {
    Com::create(
        [CLIENT.ptr()],
        &[(IID_AUDIOCLIENT, 0), (IID_AUDIOCLIENT2, 0), (IID_AUDIOCLIENT3, 0)],
        ClientObj(Arc::new(Client { state: Lock::new(State { line: None, event: 0 }) })),
    )
}

unsafe fn client<'a>(this: Ptr) -> &'a Arc<Client> {
    unsafe { &body::<ClientObj, 1, 0>(this).0 }
}

unsafe extern "system" fn ac_initialize(this: Ptr, mode: u32, flags: u32, hns: i64, _period: i64, wfx: *const u8, session: *const Guid) -> HResult {
    if wfx.is_null() {
        return E_POINTER;
    }
    let c = unsafe { client(this) };
    match mode {
        SHAREMODE_SHARED => c.initialize(flags, hns, wfx, session),
        SHAREMODE_EXCLUSIVE => {
            if c.state.lock().line.is_some() { E_ALREADY_INITIALIZED } else { E_EXCLUSIVE_MODE_NOT_ALLOWED }
        }
        _ => E_INVALIDARG,
    }
}

unsafe extern "system" fn ac_get_buffer_size(this: Ptr, out: *mut u32) -> HResult {
    unsafe { give(out, client(this).with(|l| Ok(l.frames))) }
}

/// How long after the mixer takes a sample it's heard, and the period it
/// takes them in.
unsafe extern "system" fn ac_get_stream_latency(this: Ptr, out: *mut i64) -> HResult {
    unsafe { give(out, client(this).with(|_| Ok(stream::device().latency_ms as i64 * 10_000 + PERIOD_HNS))) }
}

unsafe extern "system" fn ac_get_current_padding(this: Ptr, out: *mut u32) -> HResult {
    unsafe { give(out, client(this).with(|l| Ok(l.padding()))) }
}

unsafe extern "system" fn ac_is_format_supported(_this: Ptr, mode: u32, wfx: *const u8, closest: *mut *mut u8) -> HResult {
    if !closest.is_null() {
        unsafe { *closest = core::ptr::null_mut() };
    }
    if wfx.is_null() || (mode == SHAREMODE_SHARED && closest.is_null()) {
        return E_POINTER;
    }
    match mode {
        SHAREMODE_SHARED => {}
        SHAREMODE_EXCLUSIVE => return E_UNSUPPORTED_FORMAT,
        _ => return E_INVALIDARG,
    }
    if unsafe { Fmt::parse(wfx, format_len(wfx)) }.is_some_and(|f| is_mix_format(&f)) {
        return S_OK;
    }
    let p = mix_format();
    unsafe { *closest = p };
    if p.is_null() { E_OUTOFMEMORY } else { S_FALSE }
}

unsafe extern "system" fn ac_get_mix_format(_this: Ptr, out: *mut *mut u8) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let p = mix_format();
    unsafe { *out = p };
    if p.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "system" fn ac_get_device_period(_this: Ptr, default: *mut i64, min: *mut i64) -> HResult {
    if default.is_null() && min.is_null() {
        return E_POINTER;
    }
    for p in [default, min] {
        if !p.is_null() {
            unsafe { *p = PERIOD_HNS };
        }
    }
    S_OK
}

unsafe extern "system" fn ac_start(this: Ptr) -> HResult {
    unsafe { client(this) }.start()
}

unsafe extern "system" fn ac_stop(this: Ptr) -> HResult {
    unsafe { client(this) }.stop()
}

unsafe extern "system" fn ac_reset(this: Ptr) -> HResult {
    result(unsafe { client(this) }.with(|l| {
        if l.running {
            return Err(E_NOT_STOPPED);
        }
        if l.pending.is_some() {
            return Err(E_BUFFER_OPERATION_PENDING);
        }
        l.stream.flush();
        l.base = l.stream.position().consumed;
        l.furthest = 0;
        Ok(())
    }))
}

unsafe extern "system" fn ac_set_event_handle(this: Ptr, event: Handle) -> HResult {
    if event == 0 {
        return E_INVALIDARG;
    }
    let mut st = unsafe { client(this) }.state.lock();
    let Some(l) = &st.line else { return E_NOT_INITIALIZED };
    if l.flags & FLAG_EVENTCALLBACK == 0 {
        return E_EVENTHANDLE_NOT_EXPECTED;
    }
    if st.event != 0 {
        return hr(0x8007_007B); // what Windows answers the second time (ERROR_INVALID_NAME)
    }
    st.event = event;
    S_OK
}

unsafe extern "system" fn ac_get_service(this: Ptr, iid: *const Guid, out: *mut Ptr) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    let c = unsafe { client(this) };
    let (flags, session) = match c.with(|l| Ok((l.flags, l.session.clone()))) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let made = match unsafe { *iid } {
        IID_RENDERCLIENT => Com::create([RENDER.ptr()], &[(IID_RENDERCLIENT, 0)], Service(c.clone())),
        IID_AUDIOCLOCK => Com::create([CLOCK.ptr(), CLOCK2.ptr()], &[(IID_AUDIOCLOCK, 0), (IID_AUDIOCLOCK2, 1)], Service(c.clone())),
        IID_STREAMVOLUME => Com::create([STREAMVOLUME.ptr()], &[(IID_STREAMVOLUME, 0)], Service(c.clone())),
        IID_CLOCKADJUSTMENT if flags & FLAG_RATEADJUST != 0 => {
            Com::create([ADJUST.ptr()], &[(IID_CLOCKADJUSTMENT, 0)], Service(c.clone()))
        }
        IID_CLOCKADJUSTMENT => return E_INVALIDARG,
        IID_CAPTURECLIENT => return E_WRONG_ENDPOINT_TYPE,
        session::IID_CONTROL | session::IID_CONTROL2 | session::IID_SIMPLEVOLUME | session::IID_CHANNELVOLUME => session::create_control(session),
        _ => return E_NOINTERFACE,
    };
    unsafe { hand_out(made, iid, out) }
}

// IAudioClient2

unsafe extern "system" fn ac_is_offload_capable(_this: Ptr, _category: u32, out: *mut i32) -> HResult {
    unsafe { give(out, Ok(0)) }
}

/// AudioClientProperties { cbSize, bIsOffload, eCategory, Options }. The
/// category only chooses effects and ducking, and there are none, which is
/// also what AUDCLNT_STREAMOPTIONS_RAW asks for.
unsafe extern "system" fn ac_set_client_properties(this: Ptr, props: *const u32) -> HResult {
    if props.is_null() {
        return E_POINTER;
    }
    let size = unsafe { *props };
    if size != 12 && size != 16 {
        return E_INVALIDARG;
    }
    if unsafe { client(this) }.state.lock().line.is_some() {
        return E_ALREADY_INITIALIZED;
    }
    if unsafe { *props.add(1) } != 0 {
        return E_ENDPOINT_OFFLOAD_NOT_CAPABLE;
    }
    S_OK
}

unsafe extern "system" fn ac_get_buffer_size_limits(_this: Ptr, _fmt: *const u8, _event: i32, _min: *mut i64, _max: *mut i64) -> HResult {
    E_OFFLOAD_MODE_ONLY
}

// IAudioClient3: one period, 10 ms.

unsafe extern "system" fn ac_get_engine_period(_this: Ptr, wfx: *const u8, default: *mut u32, step: *mut u32, min: *mut u32, max: *mut u32) -> HResult {
    if wfx.is_null() || [default, step, min, max].iter().any(|p| p.is_null()) {
        return E_POINTER;
    }
    if !unsafe { Fmt::parse(wfx, format_len(wfx)) }.is_some_and(|f| is_mix_format(&f)) {
        return E_UNSUPPORTED_FORMAT;
    }
    for p in [default, step, min, max] {
        unsafe { *p = PERIOD_FRAMES };
    }
    S_OK
}

unsafe extern "system" fn ac_get_current_engine_period(_this: Ptr, fmt: *mut *mut u8, frames: *mut u32) -> HResult {
    if fmt.is_null() || frames.is_null() {
        return E_POINTER;
    }
    let p = mix_format();
    unsafe {
        *fmt = p;
        *frames = PERIOD_FRAMES;
    }
    if p.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "system" fn ac_initialize_shared(this: Ptr, flags: u32, period: u32, wfx: *const u8, session: *const Guid) -> HResult {
    if wfx.is_null() {
        return E_POINTER;
    }
    if flags & FLAG_AUTOCONVERTPCM != 0 {
        return E_INVALID_STREAM_FLAG; // this call takes the engine's format only
    }
    if period != PERIOD_FRAMES {
        return E_INVALID_DEVICE_PERIOD;
    }
    unsafe { client(this) }.initialize(flags, MIN_BUFFER_HNS, wfx, session)
}

static CLIENT: Vtbl<21> = Vtbl([
    query_interface::<ClientObj, 1, 0> as *const (),
    add_ref::<ClientObj, 1, 0> as *const (),
    release::<ClientObj, 1, 0> as *const (),
    ac_initialize as *const (),
    ac_get_buffer_size as *const (),
    ac_get_stream_latency as *const (),
    ac_get_current_padding as *const (),
    ac_is_format_supported as *const (),
    ac_get_mix_format as *const (),
    ac_get_device_period as *const (),
    ac_start as *const (),
    ac_stop as *const (),
    ac_reset as *const (),
    ac_set_event_handle as *const (),
    ac_get_service as *const (),
    ac_is_offload_capable as *const (),
    ac_set_client_properties as *const (),
    ac_get_buffer_size_limits as *const (),
    ac_get_engine_period as *const (),
    ac_get_current_engine_period as *const (),
    ac_initialize_shared as *const (),
]);

// -----| the services |-----

struct Service(Arc<Client>);

// IAudioRenderClient

unsafe extern "system" fn rc_get_buffer(this: Ptr, frames: u32, out: *mut *mut u8) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    let r = unsafe { body::<Service, 1, 0>(this) }.0.with(|l| {
        if l.pending.is_some() {
            return Err(E_OUT_OF_ORDER);
        }
        if frames == 0 {
            return Ok(core::ptr::null_mut());
        }
        if frames > l.frames - l.padding().min(l.frames) {
            return Err(E_BUFFER_TOO_LARGE);
        }
        l.pending = Some(frames);
        Ok(l.buffer.as_mut_ptr())
    });
    match r {
        Ok(p) => {
            unsafe { *out = p };
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "system" fn rc_release_buffer(this: Ptr, frames: u32, flags: u32) -> HResult {
    result(unsafe { body::<Service, 1, 0>(this) }.0.with(|l| {
        let Some(pending) = l.pending else {
            return if frames == 0 { Ok(()) } else { Err(E_OUT_OF_ORDER) };
        };
        if flags & !BUFFERFLAGS_SILENT != 0 {
            return Err(E_INVALIDARG);
        }
        if frames > pending {
            return Err(E_INVALID_SIZE);
        }
        l.pending = None;
        if frames == 0 {
            return Ok(());
        }
        l.wire.clear();
        if flags & BUFFERFLAGS_SILENT != 0 {
            l.fmt.silence(frames as usize, &mut l.wire);
        } else {
            let volumes = if l.fmt.channels > 2 { l.mix_volumes() } else { Vec::new() };
            let n = frames as usize * l.fmt.block;
            l.fmt.convert(&l.buffer[..n], &volumes, &mut l.wire);
        }
        // The queue is the buffer's length and only this fills it, so what
        // GetBuffer found free still is.
        if l.stream.write(&l.wire) == l.wire.len() { Ok(()) } else { Err(E_DEVICE_INVALIDATED) }
    }))
}

static RENDER: Vtbl<5> = Vtbl([
    query_interface::<Service, 1, 0> as *const (),
    add_ref::<Service, 1, 0> as *const (),
    release::<Service, 1, 0> as *const (),
    rc_get_buffer as *const (),
    rc_release_buffer as *const (),
]);

// IAudioClock: positions in bytes of the program's format, its frequency
// bytes a second, as Windows' shared mode counts.

unsafe extern "system" fn ck_get_frequency(this: Ptr, out: *mut u64) -> HResult {
    unsafe { give(out, body::<Service, 2, 0>(this).0.with(|l| Ok(l.fmt.rate as u64 * l.fmt.block as u64))) }
}

unsafe extern "system" fn ck_get_position(this: Ptr, pos: *mut u64, qpc: *mut u64) -> HResult {
    if pos.is_null() {
        return E_POINTER;
    }
    let r = unsafe { body::<Service, 2, 0>(this) }.0.with(|l| Ok((l.position() * l.fmt.block as u64, sys::now_100ns())));
    match r {
        Ok((p, t)) => unsafe {
            *pos = p;
            if !qpc.is_null() {
                *qpc = t;
            }
            S_OK
        },
        Err(e) => e,
    }
}

/// AUDIOCLOCK_CHARACTERISTIC_FIXED_FREQ.
unsafe extern "system" fn ck_get_characteristics(_this: Ptr, out: *mut u32) -> HResult {
    unsafe { give(out, Ok(1)) }
}

static CLOCK: Vtbl<6> = Vtbl([
    query_interface::<Service, 2, 0> as *const (),
    add_ref::<Service, 2, 0> as *const (),
    release::<Service, 2, 0> as *const (),
    ck_get_frequency as *const (),
    ck_get_position as *const (),
    ck_get_characteristics as *const (),
]);

// IAudioClock2: in frames.

unsafe extern "system" fn ck2_get_device_position(this: Ptr, pos: *mut u64, qpc: *mut u64) -> HResult {
    if pos.is_null() {
        return E_POINTER;
    }
    match unsafe { body::<Service, 2, 1>(this) }.0.with(|l| Ok((l.position(), sys::now_100ns()))) {
        Ok((p, t)) => unsafe {
            *pos = p;
            if !qpc.is_null() {
                *qpc = t;
            }
            S_OK
        },
        Err(e) => e,
    }
}

static CLOCK2: Vtbl<4> = Vtbl([
    query_interface::<Service, 2, 1> as *const (),
    add_ref::<Service, 2, 1> as *const (),
    release::<Service, 2, 1> as *const (),
    ck2_get_device_position as *const (),
]);

// IAudioClockAdjustment

unsafe extern "system" fn ca_set_sample_rate(this: Ptr, rate: f32) -> HResult {
    if !(100.0..=200_000.0).contains(&rate) {
        return E_INVALIDARG;
    }
    result(unsafe { body::<Service, 1, 0>(this) }.0.with(|l| if l.stream.set_rate((rate + 0.5) as u32) { Ok(()) } else { Err(E_INVALIDARG) }))
}

static ADJUST: Vtbl<4> = Vtbl([
    query_interface::<Service, 1, 0> as *const (),
    add_ref::<Service, 1, 0> as *const (),
    release::<Service, 1, 0> as *const (),
    ca_set_sample_rate as *const (),
]);

// IAudioStreamVolume

unsafe extern "system" fn sv_get_channel_count(this: Ptr, out: *mut u32) -> HResult {
    unsafe { give(out, body::<Service, 1, 0>(this).0.with(|l| Ok(l.volumes.len() as u32))) }
}

unsafe extern "system" fn sv_set_channel_volume(this: Ptr, i: u32, v: f32) -> HResult {
    result(unsafe { body::<Service, 1, 0>(this) }.0.with(|l| {
        if !(0.0..=1.0).contains(&v) {
            return Err(E_INVALIDARG);
        }
        *l.volumes.get_mut(i as usize).ok_or(E_INVALIDARG)? = v;
        l.apply_volume();
        Ok(())
    }))
}

unsafe extern "system" fn sv_get_channel_volume(this: Ptr, i: u32, out: *mut f32) -> HResult {
    unsafe { give(out, body::<Service, 1, 0>(this).0.with(|l| l.volumes.get(i as usize).copied().ok_or(E_INVALIDARG))) }
}

unsafe extern "system" fn sv_set_all_volumes(this: Ptr, n: u32, v: *const f32) -> HResult {
    if v.is_null() {
        return E_POINTER;
    }
    result(unsafe { body::<Service, 1, 0>(this) }.0.with(|l| {
        if n as usize != l.volumes.len() {
            return Err(E_INVALIDARG);
        }
        let v = unsafe { core::slice::from_raw_parts(v, n as usize) };
        if v.iter().any(|v| !(0.0..=1.0).contains(v)) {
            return Err(E_INVALIDARG);
        }
        l.volumes.copy_from_slice(v);
        l.apply_volume();
        Ok(())
    }))
}

unsafe extern "system" fn sv_get_all_volumes(this: Ptr, n: u32, out: *mut f32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    result(unsafe { body::<Service, 1, 0>(this) }.0.with(|l| {
        if n as usize != l.volumes.len() {
            return Err(E_INVALIDARG);
        }
        unsafe { core::ptr::copy_nonoverlapping(l.volumes.as_ptr(), out, n as usize) };
        Ok(())
    }))
}

static STREAMVOLUME: Vtbl<8> = Vtbl([
    query_interface::<Service, 1, 0> as *const (),
    add_ref::<Service, 1, 0> as *const (),
    release::<Service, 1, 0> as *const (),
    sv_get_channel_count as *const (),
    sv_set_channel_volume as *const (),
    sv_get_channel_volume as *const (),
    sv_set_all_volumes as *const (),
    sv_get_all_volumes as *const (),
]);
