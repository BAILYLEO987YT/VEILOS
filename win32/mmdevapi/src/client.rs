//! IAudioClient (1 to 3) and what its GetService gives: the render client,
//! the clock and the stream's volumes. A client is a kernel sound stream
//! (VEIL_SOUND) that starts out paused.
//!
//! Shared mode, as Windows does it: the mixer runs at 48 kHz stereo and hands
//! out buffers every 10 ms. A program plays at that rate with that many
//! channels, in any sample type; or asks for a rate of its own (RATEADJUST,
//! as SDL 2 does), which it may change while it plays; or asks for conversion
//! (AUTOCONVERTPCM) and plays any PCM.

use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::com::*;
use crate::device::present;
use crate::dllrt::Lock;
use crate::fmt::Fmt;
use crate::{session, Bool, Handle, E_OUTOFMEMORY, S_FALSE};

const IID_CLIENT: Guid = Guid(0x1CB9AD4C, 0xDBFA, 0x4C32, [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2]);
const IID_CLIENT2: Guid = Guid(0x726778CD, 0xF60A, 0x4EDA, [0x82, 0xDE, 0xE4, 0x76, 0x10, 0xCD, 0x78, 0xAA]);
const IID_CLIENT3: Guid = Guid(0x7ED4EE07, 0x8E67, 0x4CD4, [0x8C, 0x1A, 0x2B, 0x7A, 0x59, 0x87, 0xAD, 0x42]);
const IID_RENDER: Guid = Guid(0xF294ACFC, 0x3146, 0x4483, [0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2]);
const IID_CAPTURE: Guid = Guid(0xC8ADBD64, 0xE71E, 0x48A0, [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17]);
const IID_CLOCK: Guid = Guid(0xCD63314F, 0x3FBA, 0x4A1B, [0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7]);
const IID_CLOCK2: Guid = Guid(0x6F49FF73, 0x6727, 0x49AC, [0xA0, 0x08, 0xD9, 0x8C, 0xF5, 0xE7, 0x00, 0x48]);
const IID_ADJUSTMENT: Guid = Guid(0xF6E4C0A0, 0x46D9, 0x4FB8, [0xBE, 0x21, 0x57, 0xA3, 0xEF, 0x2B, 0x62, 0x6C]);
const IID_STREAM_VOLUME: Guid = Guid(0x93014887, 0x242D, 0x4068, [0x8A, 0x15, 0xCF, 0x5E, 0x93, 0xB9, 0x0F, 0xE3]);
pub const IIDS: [Guid; 3] = [IID_CLIENT, IID_CLIENT2, IID_CLIENT3];

const fn code(n: u32) -> HResult {
    (0x8889_0000 | n) as i32
}
const E_NOT_INITIALIZED: HResult = code(1);
const E_ALREADY_INITIALIZED: HResult = code(2);
const E_WRONG_ENDPOINT_TYPE: HResult = code(3);
pub const AUDCLNT_E_DEVICE_INVALIDATED: HResult = code(4);
const E_NOT_STOPPED: HResult = code(5);
const E_BUFFER_TOO_LARGE: HResult = code(6);
const E_OUT_OF_ORDER: HResult = code(7);
const E_UNSUPPORTED_FORMAT: HResult = code(8);
const E_INVALID_SIZE: HResult = code(9);
const E_BUFFER_OPERATION_PENDING: HResult = code(0xB);
const E_EXCLUSIVE_MODE_NOT_ALLOWED: HResult = code(0xE);
const E_EVENTHANDLE_NOT_EXPECTED: HResult = code(0x11);
const E_EVENTHANDLE_NOT_SET: HResult = code(0x14);
const E_INVALID_DEVICE_PERIOD: HResult = code(0x20);
const E_INVALID_STREAM_FLAG: HResult = code(0x21);
const E_ENDPOINT_OFFLOAD_NOT_CAPABLE: HResult = code(0x22);
const E_OFFLOAD_MODE_ONLY: HResult = code(0x24);

const LOOPBACK: u32 = 0x2_0000;
const EVENTCALLBACK: u32 = 0x4_0000;
const RATEADJUST: u32 = 0x10_0000;
const AUTOCONVERTPCM: u32 = 0x8000_0000;
/// CROSSPROCESS, NOPERSIST, SRC_DEFAULT_QUALITY and the session flags: true
/// here either way (a session is the process's, nothing is kept).
const HARMLESS: u32 = 0x1_0000 | 0x8_0000 | 0x800_0000 | 0x7000_0000;

const RATE: u32 = 48_000;
/// 10 ms, in 100 ns and in the mixer's frames.
const PERIOD: i64 = 100_000;
const PERIOD_FRAMES: u32 = RATE / 100;
/// What the mixer keeps ahead of the device (audio.rs, LEAD_BYTES).
const LATENCY: i64 = 800_000;

/// A WAVEFORMATEXTENSIBLE, stereo at the mixer's rate.
fn format(bits: u16, tag: u8) -> [u8; 40] {
    let mut f = [0u8; 40];
    let block = 2 * bits / 8;
    f[0..2].copy_from_slice(&0xFFFEu16.to_le_bytes());
    f[2..4].copy_from_slice(&2u16.to_le_bytes());
    f[4..8].copy_from_slice(&RATE.to_le_bytes());
    f[8..12].copy_from_slice(&(RATE * block as u32).to_le_bytes());
    f[12..14].copy_from_slice(&block.to_le_bytes());
    f[14..16].copy_from_slice(&bits.to_le_bytes());
    f[16..18].copy_from_slice(&22u16.to_le_bytes());
    f[18..20].copy_from_slice(&bits.to_le_bytes());
    f[20..24].copy_from_slice(&3u32.to_le_bytes()); // front left, front right
    // KSDATAFORMAT_SUBTYPE_PCM (1) or _IEEE_FLOAT (3).
    f[24..40].copy_from_slice(&[tag, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    f
}
/// What the device plays: 16-bit.
pub fn device_format() -> [u8; 40] {
    format(16, 1)
}
/// What shared mode mixes in: float.
fn mix_format() -> [u8; 40] {
    format(32, 3)
}

unsafe fn parse(p: *const u8) -> Option<Fmt> {
    if p.is_null() {
        return None;
    }
    let half = |o: usize| unsafe { u16::from_le_bytes([*p.add(o), *p.add(o + 1)]) };
    // Plain PCM's cbSize means nothing.
    let more = if half(0) == 1 { 0 } else { half(16) as usize };
    unsafe { Fmt::parse(p, 18 + more) }
}

// -----| the stream |-----

struct Stream {
    fmt: Fmt,
    handle: Handle,
    /// The buffer the program asked for, in frames.
    room: u32,
    by_event: bool,
    /// Asked for with RATEADJUST: it has an IAudioClockAdjustment.
    adjustable: bool,
    event: Handle,
    started: bool,
    /// What GetBuffer hands out, and how many frames of it are out.
    buf: Vec<u8>,
    out: u32,
    /// Kernel bytes played before the last Reset.
    base: u64,
    volumes: Vec<f32>,
    /// Kept for its size: what the kernel takes, converted.
    converted: Vec<u8>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { crate::CloseHandle(self.handle) };
    }
}

#[repr(C)]
struct Write {
    data: u64,
    len: u32,
    written: u32,
}
#[repr(C)]
#[derive(Default)]
struct Info {
    consumed: u64,
    queued: u32,
    free: u32,
}

impl Stream {
    fn control(&self, what: u64, value: u64) {
        unsafe { crate::VeilSound(3, self.handle, what, value) };
    }
    fn info(&self) -> Info {
        let mut i = Info::default();
        unsafe { crate::VeilSound(2, self.handle, &mut i as *mut Info as u64, 0) };
        i
    }
    fn padding(&self) -> u32 {
        self.info().queued / self.fmt.out_block() as u32
    }
    /// Frames that have come out of the device since the last Reset.
    fn heard(&self) -> u64 {
        let mut n = 0u64;
        unsafe { crate::VeilSound(6, self.handle, &mut n as *mut u64 as u64, 0) };
        n.saturating_sub(self.base) / self.fmt.out_block() as u64
    }
    fn set_gain(&self) {
        let of = |c: usize| -> u64 {
            let v = self.volumes[c.min(self.volumes.len() - 1)] * session::gain();
            (v * 65535.0 + 0.5) as u64
        };
        self.control(3, of(0) | of(1) << 16);
    }
}

pub struct Client(Lock<Option<Stream>>);
pub type Shared = Arc<Client>;

/// Every client, for the session's volume and state.
static ALL: Lock<Vec<Weak<Client>>> = Lock::new(Vec::new());

fn all() -> Vec<Shared> {
    let mut list = ALL.lock();
    list.retain(|c| c.strong_count() > 0);
    list.iter().filter_map(Weak::upgrade).collect()
}
/// The session's volume changed.
pub fn regain() {
    for c in all() {
        if let Some(s) = c.0.lock().as_ref() {
            s.set_gain();
        }
    }
}
/// Is any of them playing?
pub fn any_started() -> bool {
    all().iter().any(|c| c.0.lock().as_ref().is_some_and(|s| s.started))
}

/// Does something with the client's stream, if it has one.
fn with<R>(c: &Shared, f: impl FnOnce(&mut Stream) -> Result<R, HResult>) -> Result<R, HResult> {
    match c.0.lock().as_mut() {
        None => Err(E_NOT_INITIALIZED),
        Some(_) if !present() => Err(AUDCLNT_E_DEVICE_INVALIDATED),
        Some(s) => f(s),
    }
}
/// `*out` is what `f` finds.
unsafe fn put<R>(c: &Shared, out: *mut R, f: impl FnOnce(&mut Stream) -> Result<R, HResult>) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    match with(c, f) {
        Ok(v) => {
            unsafe { *out = v };
            S_OK
        }
        Err(hr) => hr,
    }
}
fn hr(r: Result<HResult, HResult>) -> HResult {
    match r {
        Ok(v) | Err(v) => v,
    }
}

type This = *mut Obj<Shared>;

// -----| IAudioClient |-----

static CLIENT: Kind = Kind::of::<Shared, 21>(&IIDS, &CLIENT_V);
static CLIENT_V: Vtbl<21> = vtbl!(
    initialize,
    buffer_size,
    latency,
    current_padding,
    is_supported,
    get_mix_format,
    device_period,
    start,
    stop,
    reset,
    set_event_handle,
    get_service,
    // IAudioClient2
    is_offload_capable,
    set_properties,
    buffer_limits,
    // IAudioClient3
    engine_period,
    current_engine_period,
    initialize_shared,
);

pub fn new_client() -> *mut Obj<Shared> {
    let c = Arc::new(Client(Lock::new(None)));
    ALL.lock().push(Arc::downgrade(&c));
    new(&CLIENT, c)
}

unsafe extern "system" fn initialize(this: This, mode: u32, flags: u32, duration: i64, period: i64, wfx: *const u8, _session: *const Guid) -> HResult {
    let me = unsafe { &(*this).body };
    if me.0.lock().is_some() {
        return E_ALREADY_INITIALIZED;
    }
    if wfx.is_null() {
        return E_POINTER;
    }
    if mode > 1 || duration < 0 || (mode == 0 && period != 0) {
        return E_INVALIDARG;
    }
    if mode == 1 {
        return E_EXCLUSIVE_MODE_NOT_ALLOWED;
    }
    if flags & LOOPBACK != 0 {
        say(b"[mmdevapi] recording what's played (loopback) isn't implemented yet\n\0");
        return E_NOTIMPL;
    }
    if flags & !(EVENTCALLBACK | RATEADJUST | AUTOCONVERTPCM | HARMLESS) != 0 {
        return E_INVALID_STREAM_FLAG;
    }
    let Some(fmt) = (unsafe { parse(wfx) }) else { return E_UNSUPPORTED_FORMAT };
    let taken = native(&fmt) || flags & AUTOCONVERTPCM != 0 || (flags & RATEADJUST != 0 && fmt.channels == 2);
    if !taken {
        return E_UNSUPPORTED_FORMAT;
    }
    if !present() {
        return AUDCLNT_E_DEVICE_INVALIDATED;
    }
    // At least 22 ms, as Windows' shared mode; at most the kernel's 2 s.
    let rate = fmt.rate as i64;
    let room = (duration.min(20_000_000) * rate).up_by(10_000_000).max((rate * 22).up_by(1000)) as u32;
    let format = (room as u64) << 32 | (fmt.out_bits() as u64) << 8 | fmt.out_channels() as u64;
    let mut handle = 0;
    if unsafe { crate::VeilSound(0, fmt.rate as u64, format, &mut handle as *mut Handle as u64) } < 0 {
        return E_FAIL;
    }
    let s = Stream {
        fmt,
        handle,
        room,
        by_event: flags & EVENTCALLBACK != 0,
        adjustable: flags & RATEADJUST != 0,
        event: 0,
        started: false,
        buf: vec![0; room as usize * fmt.block],
        out: 0,
        base: 0,
        volumes: vec![1.0; fmt.channels as usize],
        converted: Vec::new(),
    };
    s.control(0, 0); // paused, until Start
    s.set_gain();
    let mut now = me.0.lock();
    if now.is_some() {
        return E_ALREADY_INITIALIZED;
    }
    *now = Some(s);
    S_OK
}

trait UpBy {
    fn up_by(self, by: i64) -> i64;
}
impl UpBy for i64 {
    fn up_by(self, by: i64) -> i64 {
        (self + by - 1) / by
    }
}

/// Shared mode plays it without being asked to convert.
fn native(f: &Fmt) -> bool {
    f.rate == RATE && f.channels == 2
}

unsafe extern "system" fn buffer_size(this: This, out: *mut u32) -> HResult {
    unsafe { put(&(*this).body, out, |s| Ok(s.room)) }
}
unsafe extern "system" fn latency(this: This, out: *mut i64) -> HResult {
    unsafe { put(&(*this).body, out, |_| Ok(LATENCY)) }
}
unsafe extern "system" fn current_padding(this: This, out: *mut u32) -> HResult {
    unsafe { put(&(*this).body, out, |s| Ok(s.padding())) }
}

unsafe extern "system" fn is_supported(_this: This, mode: u32, wfx: *const u8, closest: *mut *mut u8) -> HResult {
    if wfx.is_null() || (mode == 0 && closest.is_null()) {
        return E_POINTER;
    }
    if !closest.is_null() {
        unsafe { *closest = null_mut() };
    }
    match mode {
        0 if unsafe { parse(wfx) }.is_some_and(|f| native(&f)) => S_OK,
        0 => {
            let hr = unsafe { get_mix_format(_this, closest) };
            if hr < 0 { hr } else { S_FALSE }
        }
        1 => E_EXCLUSIVE_MODE_NOT_ALLOWED,
        _ => E_INVALIDARG,
    }
}
unsafe extern "system" fn get_mix_format(_this: This, out: *mut *mut u8) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = crate::task_mem(&mix_format());
        if (*out).is_null() { E_OUTOFMEMORY } else { S_OK }
    }
}
unsafe extern "system" fn device_period(_this: This, usual: *mut i64, least: *mut i64) -> HResult {
    if usual.is_null() && least.is_null() {
        return E_POINTER;
    }
    for p in [usual, least] {
        if !p.is_null() {
            unsafe { *p = PERIOD };
        }
    }
    S_OK
}

unsafe extern "system" fn start(this: This) -> HResult {
    let r = with(unsafe { &(*this).body }, |s| {
        if s.started {
            return Err(E_NOT_STOPPED);
        }
        if s.by_event && s.event == 0 {
            return Err(E_EVENTHANDLE_NOT_SET);
        }
        s.started = true;
        s.control(1, 0);
        Ok(S_OK)
    });
    session::state_may_have_changed();
    hr(r)
}
unsafe extern "system" fn stop(this: This) -> HResult {
    let r = with(unsafe { &(*this).body }, |s| {
        if !s.started {
            return Ok(S_FALSE);
        }
        s.started = false;
        s.control(0, 0);
        Ok(S_OK)
    });
    session::state_may_have_changed();
    hr(r)
}
unsafe extern "system" fn reset(this: This) -> HResult {
    hr(with(unsafe { &(*this).body }, |s| {
        if s.started {
            return Err(E_NOT_STOPPED);
        }
        if s.out != 0 {
            return Err(E_BUFFER_OPERATION_PENDING);
        }
        s.control(2, 0);
        s.base = s.info().consumed;
        Ok(S_OK)
    }))
}
unsafe extern "system" fn set_event_handle(this: This, event: Handle) -> HResult {
    if event == 0 {
        return E_INVALIDARG;
    }
    hr(with(unsafe { &(*this).body }, |s| {
        if !s.by_event {
            return Err(E_EVENTHANDLE_NOT_EXPECTED);
        }
        if unsafe { crate::VeilSound(5, s.handle, event, (s.fmt.rate / 100) as u64) } < 0 {
            return Err(E_INVALIDARG);
        }
        s.event = event;
        Ok(S_OK)
    }))
}

unsafe extern "system" fn get_service(this: This, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        let me = &(*this).body;
        if let Err(hr) = with(me, |_| Ok(())) {
            return hr;
        }
        let made = match *iid {
            IID_RENDER => new(&RENDER, me.clone()) as *mut Head,
            IID_CLOCK => new_clock(me.clone()) as *mut Head,
            IID_STREAM_VOLUME => new(&VOLUME, me.clone()) as *mut Head,
            IID_ADJUSTMENT => {
                if !with(me, |s| Ok(s.adjustable)).unwrap_or(false) {
                    return E_INVALIDARG;
                }
                new(&ADJUSTMENT, me.clone()) as *mut Head
            }
            IID_CAPTURE => return E_WRONG_ENDPOINT_TYPE,
            // The session's: its volume and controls.
            _ => match session::service(&*iid, me) {
                Some(p) => p,
                None => {
                    say(b"[mmdevapi] IAudioClient::GetService: asked for an interface that isn't implemented yet\n\0");
                    return E_NOINTERFACE;
                }
            },
        };
        answer(made, iid, out)
    }
}
use crate::device::answer;

unsafe extern "system" fn is_offload_capable(_this: This, _category: u32, out: *mut Bool) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    S_OK
}
/// AudioClientProperties: size, offload, category, options. The category is
/// a hint, and with no effects in the way every stream is a raw one.
unsafe extern "system" fn set_properties(this: This, props: *const u32) -> HResult {
    if props.is_null() {
        return E_POINTER;
    }
    let me = unsafe { &(*this).body };
    if me.0.lock().is_some() {
        return E_ALREADY_INITIALIZED;
    }
    if unsafe { *props } < 12 {
        return E_INVALIDARG;
    }
    if unsafe { *props.add(1) } != 0 {
        return E_ENDPOINT_OFFLOAD_NOT_CAPABLE;
    }
    S_OK
}
unsafe extern "system" fn buffer_limits(_this: This, _wfx: *const u8, _by_event: Bool, _least: *mut i64, _most: *mut i64) -> HResult {
    E_OFFLOAD_MODE_ONLY
}

unsafe extern "system" fn engine_period(_this: This, wfx: *const u8, usual: *mut u32, step: *mut u32, least: *mut u32, most: *mut u32) -> HResult {
    if [usual, step, least, most].iter().any(|p| p.is_null()) || wfx.is_null() {
        return E_POINTER;
    }
    if !unsafe { parse(wfx) }.is_some_and(|f| native(&f)) {
        return E_UNSUPPORTED_FORMAT;
    }
    for p in [usual, step, least, most] {
        unsafe { *p = PERIOD_FRAMES };
    }
    S_OK
}
unsafe extern "system" fn current_engine_period(this: This, wfx: *mut *mut u8, frames: *mut u32) -> HResult {
    if frames.is_null() {
        return E_POINTER;
    }
    let hr = unsafe { get_mix_format(this, wfx) };
    if hr >= 0 {
        unsafe { *frames = PERIOD_FRAMES };
    }
    hr
}
unsafe extern "system" fn initialize_shared(this: This, flags: u32, period: u32, wfx: *const u8, session: *const Guid) -> HResult {
    if period != PERIOD_FRAMES {
        return E_INVALID_DEVICE_PERIOD;
    }
    if flags & !EVENTCALLBACK != 0 {
        return E_INVALID_STREAM_FLAG;
    }
    unsafe { initialize(this, 0, flags, 0, 0, wfx, session) }
}

// -----| IAudioRenderClient |-----

static RENDER: Kind = Kind::of::<Shared, 5>(&[IID_RENDER], &RENDER_V);
static RENDER_V: Vtbl<5> = vtbl!(get_buffer, release_buffer);

unsafe extern "system" fn get_buffer(this: This, frames: u32, out: *mut *mut u8) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = null_mut() };
    unsafe {
        put(&(*this).body, out, |s| {
            if s.out != 0 {
                return Err(E_OUT_OF_ORDER);
            }
            if frames > s.room.saturating_sub(s.padding()) {
                return Err(E_BUFFER_TOO_LARGE);
            }
            s.out = frames;
            Ok(s.buf.as_mut_ptr())
        })
    }
}
unsafe extern "system" fn release_buffer(this: This, frames: u32, flags: u32) -> HResult {
    const SILENT: u32 = 2;
    hr(with(unsafe { &(*this).body }, |s| {
        if frames == 0 {
            s.out = 0;
            return Ok(S_OK);
        }
        if s.out == 0 {
            return Err(E_OUT_OF_ORDER);
        }
        if frames > s.out {
            return Err(E_INVALID_SIZE);
        }
        s.out = 0;
        s.converted.clear();
        if flags & SILENT != 0 {
            let quiet = if s.fmt.out_bits() == 8 { 0x80 } else { 0 };
            s.converted.resize(frames as usize * s.fmt.out_block(), quiet);
        } else {
            s.fmt.convert(&s.buf[..frames as usize * s.fmt.block], &mut s.converted);
        }
        let mut w = Write { data: s.converted.as_ptr() as u64, len: s.converted.len() as u32, written: 0 };
        let st = unsafe { crate::VeilSound(1, s.handle, &mut w as *mut Write as u64, 0) };
        // It fits: GetBuffer gave out no more than there was room for.
        if st < 0 || w.written != w.len { Err(E_FAIL) } else { Ok(S_OK) }
    }))
}

// -----| IAudioClock and IAudioClock2 |-----

struct Clock {
    of: Shared,
    second: Side,
}
static CLOCK: Kind = Kind::of::<Clock, 6>(&[IID_CLOCK], &CLOCK_V);
static CLOCK_V: Vtbl<6> = Vtbl([
    clock_query as *const (),
    add_ref as *const (),
    release as *const (),
    clock_frequency as *const (),
    clock_position as *const (),
    clock_kind as *const (),
]);
static CLOCK2_V: Vtbl<4> = side_vtbl!(clock_frames);

fn new_clock(of: Shared) -> *mut Obj<Clock> {
    let c = new(&CLOCK, Clock { of, second: Side::new(&CLOCK2_V) });
    unsafe { (*c).body.second.of(c as *mut Head) };
    c
}
unsafe extern "system" fn clock_query(this: *mut Obj<Clock>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe {
        if !iid.is_null() && !out.is_null() && *iid == IID_CLOCK2 {
            return (*this).body.second.give(out);
        }
        query(this as *mut Head, iid, out)
    }
}

/// Now, by the performance counter, in 100 ns.
unsafe fn now(out: *mut u64) {
    if out.is_null() {
        return;
    }
    let (mut n, mut f) = (0i64, 1i64);
    unsafe {
        crate::QueryPerformanceCounter(&mut n);
        crate::QueryPerformanceFrequency(&mut f);
        *out = (n as u128 * 10_000_000 / f as u128) as u64;
    }
}

/// The position counts bytes of the stream's own format, as Windows' does in
/// shared mode.
unsafe extern "system" fn clock_frequency(this: *mut Obj<Clock>, out: *mut u64) -> HResult {
    unsafe { put(&(*this).body.of, out, |s| Ok(s.fmt.rate as u64 * s.fmt.block as u64)) }
}
unsafe extern "system" fn clock_position(this: *mut Obj<Clock>, out: *mut u64, when: *mut u64) -> HResult {
    unsafe {
        let hr = put(&(*this).body.of, out, |s| Ok(s.heard() * s.fmt.block as u64));
        now(when);
        hr
    }
}
unsafe extern "system" fn clock_kind(_this: *mut Obj<Clock>, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 1 }; // AUDIOCLOCK_CHARACTERISTIC_FIXED_FREQ
    S_OK
}
unsafe extern "system" fn clock_frames(this: *mut Side, out: *mut u64, when: *mut u64) -> HResult {
    unsafe {
        let c = (*this).owner as *mut Obj<Clock>;
        let hr = put(&(*c).body.of, out, |s| Ok(s.heard()));
        now(when);
        hr
    }
}

// -----| IAudioClockAdjustment |-----

static ADJUSTMENT: Kind = Kind::of::<Shared, 4>(&[IID_ADJUSTMENT], &ADJUSTMENT_V);
static ADJUSTMENT_V: Vtbl<4> = vtbl!(set_sample_rate);

/// Play the stream's frames at `rate` a second from now on. What its clock
/// counts by stays the rate it began with.
unsafe extern "system" fn set_sample_rate(this: This, rate: f32) -> HResult {
    if !(100.0..=200_000.0).contains(&rate) {
        return E_INVALIDARG;
    }
    hr(with(unsafe { &(*this).body }, |s| {
        s.control(4, (rate + 0.5) as u64);
        Ok(S_OK)
    }))
}

// -----| IAudioStreamVolume |-----

static VOLUME: Kind = Kind::of::<Shared, 8>(&[IID_STREAM_VOLUME], &VOLUME_V);
static VOLUME_V: Vtbl<8> = vtbl!(channel_count, set_channel, get_channel, set_channels, get_channels);

fn level(v: f32) -> bool {
    (0.0..=1.0).contains(&v)
}

unsafe extern "system" fn channel_count(this: This, out: *mut u32) -> HResult {
    unsafe { put(&(*this).body, out, |s| Ok(s.volumes.len() as u32)) }
}
unsafe extern "system" fn set_channel(this: This, i: u32, v: f32) -> HResult {
    if !level(v) {
        return E_INVALIDARG;
    }
    hr(with(unsafe { &(*this).body }, |s| {
        *s.volumes.get_mut(i as usize).ok_or(E_INVALIDARG)? = v;
        s.set_gain();
        Ok(S_OK)
    }))
}
unsafe extern "system" fn get_channel(this: This, i: u32, out: *mut f32) -> HResult {
    unsafe { put(&(*this).body, out, |s| s.volumes.get(i as usize).copied().ok_or(E_INVALIDARG)) }
}
unsafe extern "system" fn set_channels(this: This, n: u32, v: *const f32) -> HResult {
    if v.is_null() {
        return E_POINTER;
    }
    hr(with(unsafe { &(*this).body }, |s| {
        if n as usize != s.volumes.len() {
            return Err(E_INVALIDARG);
        }
        let v = unsafe { core::slice::from_raw_parts(v, n as usize) };
        if !v.iter().all(|v| level(*v)) {
            return Err(E_INVALIDARG);
        }
        s.volumes.copy_from_slice(v);
        s.set_gain();
        Ok(S_OK)
    }))
}
unsafe extern "system" fn get_channels(this: This, n: u32, out: *mut f32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    hr(with(unsafe { &(*this).body }, |s| {
        if n as usize != s.volumes.len() {
            return Err(E_INVALIDARG);
        }
        unsafe { core::ptr::copy_nonoverlapping(s.volumes.as_ptr(), out, s.volumes.len()) };
        Ok(S_OK)
    }))
}
