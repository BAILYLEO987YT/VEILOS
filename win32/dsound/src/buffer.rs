//! IDirectSoundBuffer8 and IDirectSoundNotify: secondary buffers, which
//! play, and the primary one, which only has settings.
//!
//! A playing buffer's stream holds the next `AHEAD_MS` of it. Positions are
//! counted in frames from where it last started (`origin`):
//!
//!     origin ... play cursor ... taken by the mixer ... pushed (write cursor)
//!
//! The mixer works 80 ms ahead of what's heard (audio.rs), so what the play
//! cursor says matters: in a buffer long enough to have room for that it is
//! what's heard, which video players keep the picture to. In a short one,
//! which the write cursor would lap, it is what the mixer has taken, so its
//! lead isn't seen.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ptr::null_mut;

use crate::com::*;
use crate::device::{Device, DSSCL_PRIORITY};
use crate::dllrt::Lock;
use crate::fmt::Fmt;
use crate::*;

const IID_BUFFER: Guid = Guid(0x279AFA85, 0x4981, 0x11CE, [0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60]);
const IID_BUFFER8: Guid = Guid(0x6825A449, 0x7524, 0x4D82, [0x92, 0x0F, 0x50, 0xE3, 0x6A, 0xB3, 0xAB, 0x1E]);
const IID_NOTIFY: Guid = Guid(0xB0210783, 0x89CD, 0x11D0, [0xAF, 0x08, 0x00, 0xA0, 0xC9, 0x25, 0xCD, 0x16]);
const IID_LISTENER3D: Guid = Guid(0x279AFA84, 0x4981, 0x11CE, [0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60]);
const IID_BUFFER3D: Guid = Guid(0x279AFA86, 0x4981, 0x11CE, [0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60]);

const CAPS_PRIMARY: u32 = 0x1;
const CAPS_LOCHARDWARE: u32 = 0x4;
const CAPS_LOCSOFTWARE: u32 = 0x8;
const CAPS_CTRL3D: u32 = 0x10;
const CAPS_CTRLFREQUENCY: u32 = 0x20;
const CAPS_CTRLPAN: u32 = 0x40;
const CAPS_CTRLVOLUME: u32 = 0x80;
const CAPS_CTRLNOTIFY: u32 = 0x100;
const CAPS_CTRLFX: u32 = 0x200;
const CAPS_TRUEPLAYPOSITION: u32 = 0x8_0000;
const CAPS_ALL: u32 = 0xF_C3FF;

const STATUS_PLAYING: u32 = 1;
const STATUS_LOOPING: u32 = 4;
const PLAY_LOOPING: u32 = 1;

const LOCK_FROMWRITECURSOR: u32 = 1;
const LOCK_ENTIREBUFFER: u32 = 2;

/// DSBPN_OFFSETSTOP: signalled when the buffer stops.
const OFFSETSTOP: u32 = 0xFFFF_FFFF;

const MIN_BYTES: u32 = 4;
const MAX_BYTES: u32 = 0x0FFF_FFFF;

/// How much of a playing buffer its stream holds, and how often the feeder
/// tops it up.
const AHEAD_MS: u32 = 40;
const TURN_MS: u32 = 5;
/// The shortest buffer whose play cursor is what's heard.
const HEARD_MS: u64 = 400;

/// A plain PCM WAVEFORMATEX.
pub fn plain_format(channels: u16, rate: u32, bits: u16) -> Vec<u8> {
    let block = channels * bits / 8;
    let mut f = Vec::with_capacity(18);
    f.extend_from_slice(&1u16.to_le_bytes());
    f.extend_from_slice(&channels.to_le_bytes());
    f.extend_from_slice(&rate.to_le_bytes());
    f.extend_from_slice(&(rate * block as u32).to_le_bytes());
    f.extend_from_slice(&block.to_le_bytes());
    f.extend_from_slice(&bits.to_le_bytes());
    f.extend_from_slice(&0u16.to_le_bytes());
    f
}

/// The program's WAVEFORMATEX: what it means, and its bytes (GetFormat).
unsafe fn read_format(p: *const u8) -> Option<(Fmt, Vec<u8>)> {
    let half = |o: usize| unsafe { u16::from_le_bytes([*p.add(o), *p.add(o + 1)]) };
    // Plain PCM's cbSize means nothing and may not even be there.
    let plain = half(0) == 1;
    let len = if plain { 16 } else { 18 + half(16) as usize };
    let fmt = unsafe { Fmt::parse(p, len) }?;
    let mut bytes = unsafe { core::slice::from_raw_parts(p, len) }.to_vec();
    if plain {
        bytes.extend_from_slice(&[0, 0]);
    }
    Some((fmt, bytes))
}

// -----| a secondary buffer |-----

/// The sound itself: the program writes it through Lock's pointers while the
/// feeder reads it. Duplicates share it.
struct Memory(UnsafeCell<Vec<u8>>);
unsafe impl Send for Memory {}
unsafe impl Sync for Memory {}

impl Memory {
    fn ptr(&self) -> *mut u8 {
        unsafe { (*self.0.get()).as_mut_ptr() }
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

/// The kernel's stream, from the first Play on.
struct Stream(Handle);

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl Stream {
    fn control(&self, what: u64, value: u64) {
        unsafe { VeilSound(3, self.0, what, value) };
    }
    fn consumed(&self) -> u64 {
        let mut i = Info::default();
        unsafe { VeilSound(2, self.0, &mut i as *mut Info as u64, 0) };
        i.consumed
    }
    fn heard(&self) -> u64 {
        let mut n = 0u64;
        unsafe { VeilSound(6, self.0, &mut n as *mut u64 as u64, 0) };
        n
    }
    fn write(&self, data: &[u8]) -> usize {
        let mut w = Write { data: data.as_ptr() as u64, len: data.len() as u32, written: 0 };
        unsafe { VeilSound(1, self.0, &mut w as *mut Write as u64, 0) };
        w.written as usize
    }
}

struct State {
    rate: u32,
    volume: i32,
    pan: i32,
    stream: Option<Stream>,
    playing: bool,
    looping: bool,
    /// Where it stands while stopped, and where it last started: frames
    /// into the buffer.
    at: u32,
    /// The stream's byte count at the origin.
    base: u64,
    /// Since the origin, in frames: given to the stream, and where the play
    /// cursor was when the notifications were last looked at.
    pushed: u64,
    told: u64,
    /// Where it ends (not looping), from the origin.
    end: u64,
    marks: Vec<(u32, Handle)>,
    /// Kept for its size: what the kernel takes, converted.
    converted: Vec<u8>,
}

pub struct Buffer {
    device: Arc<Device>,
    memory: Arc<Memory>,
    /// Its length in bytes (whole frames) and in frames.
    bytes: u32,
    frames: u32,
    flags: u32,
    fmt: Fmt,
    format: Vec<u8>,
    /// The play cursor is what's heard.
    exact: bool,
    st: Lock<State>,
}

/// Where a playing buffer is, in frames since its origin.
struct Now {
    play: u64,
    taken: u64,
}

impl Buffer {
    fn new(device: &Arc<Device>, memory: Arc<Memory>, bytes: u32, flags: u32, fmt: Fmt, format: Vec<u8>, rate: u32) -> Buffer {
        let frames = bytes / fmt.block as u32;
        Buffer {
            device: device.clone(),
            memory,
            bytes,
            frames,
            flags,
            fmt,
            format,
            exact: flags & CAPS_TRUEPLAYPOSITION != 0 || frames as u64 * 1000 >= HEARD_MS * fmt.rate as u64,
            st: Lock::new(State {
                rate,
                volume: 0,
                pan: 0,
                stream: None,
                playing: false,
                looping: false,
                at: 0,
                base: 0,
                pushed: 0,
                told: 0,
                end: 0,
                marks: Vec::new(),
                converted: Vec::new(),
            }),
        }
    }

    fn now(&self, s: &State) -> Now {
        let Some(k) = &s.stream else { return Now { play: 0, taken: 0 } };
        let block = self.fmt.out_block() as u64;
        let frames = |n: u64| (n.saturating_sub(s.base) / block).min(s.pushed);
        // Asked for first, so it can't be past the other.
        let heard = if self.exact { Some(frames(k.heard())) } else { None };
        let taken = frames(k.consumed());
        Now { play: heard.unwrap_or(taken).max(s.told), taken }
    }

    /// `n` frames after the origin, in bytes into the buffer.
    fn offset(&self, s: &State, n: u64) -> u32 {
        ((s.at as u64 + n) % self.frames as u64) as u32 * self.fmt.block as u32
    }

    fn gain(&self, s: &State) {
        let (volume, pan) = {
            let d = self.device.set.lock();
            (d.volume, d.pan)
        };
        if let Some(k) = &s.stream {
            k.control(3, gain::stereo(s.volume, s.pan, volume, pan));
        }
    }
    pub fn set_gain(&self) {
        self.gain(&self.st.lock());
    }

    /// Fill the stream from the buffer.
    fn push(&self, s: &mut State, taken: u64) {
        let State { stream: Some(k), converted, pushed, .. } = s else { return };
        // A short buffer is never wholly given away: some stays the program's
        // to write.
        let ahead = (s.rate as u64 * AHEAD_MS as u64 / 1000).clamp(1, (self.frames as u64 / 2).max(1));
        let block = self.fmt.block;
        while *pushed < taken + ahead {
            let from = (s.at as u64 + *pushed) % self.frames as u64;
            let mut n = (taken + ahead - *pushed).min(self.frames as u64 - from);
            if !s.looping {
                n = n.min(s.end - *pushed);
            }
            if n == 0 {
                break;
            }
            converted.clear();
            let src = unsafe { core::slice::from_raw_parts(self.memory.ptr().add(from as usize * block), n as usize * block) };
            self.fmt.convert(src, converted);
            let took = (k.write(converted) / self.fmt.out_block()) as u64;
            *pushed += took;
            if took < n {
                break;
            }
        }
    }

    /// The events of the marks the play cursor passed since last time.
    fn passed(&self, s: &mut State, play: u64, ring: &mut Vec<Handle>) {
        let n = self.frames as u64;
        let from = (s.at as u64 + s.told) % n;
        for &(offset, event) in s.marks.iter().filter(|m| m.0 != OFFSETSTOP) {
            let mark = (offset / self.fmt.block as u32) as u64;
            let to_go = match (mark + n - from) % n {
                0 => n,
                d => d,
            };
            let at = s.told + to_go;
            if at <= play && (s.looping || at < s.end) {
                ring.push(event);
            }
        }
        s.told = play;
    }

    /// It has stopped, `at` frames into the buffer.
    fn halt(&self, s: &mut State, at: u32, ring: &mut Vec<Handle>) {
        if let Some(k) = &s.stream {
            k.control(0, 0);
            k.control(2, 0);
        }
        s.playing = false;
        s.looping = false;
        s.at = at;
        s.pushed = 0;
        s.told = 0;
        ring.extend(s.marks.iter().filter(|m| m.0 == OFFSETSTOP).map(|m| m.1));
    }

    /// The feeder's turn at it. Is it (still) playing?
    pub fn turn(&self) -> bool {
        let mut ring = Vec::new();
        let playing = {
            let mut s = self.st.lock();
            if s.playing {
                let now = self.now(&s);
                self.passed(&mut s, now.play, &mut ring);
                if !s.looping && now.play >= s.end {
                    self.halt(&mut s, 0, &mut ring);
                } else {
                    self.push(&mut s, now.taken);
                }
            }
            s.playing
        };
        signal(ring);
        playing
    }

    /// Start at `at`, in a stream that's paused and empty.
    fn begin(&self, s: &mut State, at: u32) {
        s.at = at;
        s.pushed = 0;
        s.told = 0;
        s.end = (self.frames - at) as u64;
        s.base = s.stream.as_ref().map_or(0, |k| k.consumed());
        self.push(s, 0);
        if let Some(k) = &s.stream {
            k.control(1, 0);
        }
    }

    fn play(&self, looping: bool) -> HResult {
        {
            let mut s = self.st.lock();
            if s.playing {
                if s.looping && !looping {
                    // To the end of the pass it's in.
                    let n = self.frames as u64;
                    s.end = (s.at as u64 + s.pushed).div_ceil(n) * n - s.at as u64;
                }
                s.looping = looping;
                return S_OK;
            }
            if s.stream.is_none() {
                match self.open(&s) {
                    Ok(k) => s.stream = Some(k),
                    Err(hr) => return hr,
                }
                self.gain(&s);
            }
            s.playing = true;
            s.looping = looping;
            let at = s.at;
            self.begin(&mut s, at);
        }
        unsafe { SetEvent(self.device.feeder.wake) };
        S_OK
    }

    fn open(&self, s: &State) -> Result<Stream, HResult> {
        let mut h: Handle = 0;
        // Room for AHEAD_MS at the highest rate SetFrequency goes to.
        let room = (200_000 * AHEAD_MS / 1000).min(self.fmt.rate * 2) as u64;
        let format = room << 32 | (self.fmt.out_bits() as u64) << 8 | self.fmt.out_channels() as u64;
        if unsafe { VeilSound(0, self.fmt.rate as u64, format, &mut h as *mut Handle as u64) } < 0 {
            return Err(if present() { E_FAIL } else { DSERR_NODRIVER });
        }
        let k = Stream(h);
        k.control(0, 0); // paused, until there's something in it
        k.control(4, s.rate as u64);
        let turn = (self.fmt.rate * TURN_MS / 1000).max(1);
        if unsafe { VeilSound(5, h, self.device.feeder.wake, turn as u64) } < 0 {
            return Err(E_FAIL);
        }
        Ok(k)
    }

    fn stop(&self) {
        let mut ring = Vec::new();
        {
            let mut s = self.st.lock();
            if s.playing {
                let now = self.now(&s);
                self.passed(&mut s, now.play, &mut ring);
                // Where the mixer stopped taking it, not what's heard just
                // now: that much is still to come, and mustn't come twice.
                let at = ((s.at as u64 + now.taken) % self.frames as u64) as u32;
                self.halt(&mut s, at, &mut ring);
            }
        }
        signal(ring);
    }

    fn seek(&self, at: u32) {
        let mut s = self.st.lock();
        if s.playing {
            if let Some(k) = &s.stream {
                k.control(0, 0);
                k.control(2, 0);
            }
            self.begin(&mut s, at);
        } else {
            s.at = at;
        }
    }
}

/// Events the program closed too early are its own business.
fn signal(events: Vec<Handle>) {
    for e in events {
        unsafe { SetEvent(e) };
    }
}

// -----| IDirectSoundBuffer8 |-----

pub enum What {
    Secondary(Arc<Buffer>),
    Primary(Arc<Device>, u32),
}

pub struct Body {
    what: What,
    notify: Side,
}
type This = *mut Obj<Body>;

static BUFFER: Kind = Kind::of::<Body, 24>(&[IID_BUFFER, IID_BUFFER8], &BUFFER_V);
/// Its vtable is IDirectSoundBuffer8's, which begins with the older one, but
/// it answers only to that: a primary buffer isn't a Buffer8 on Windows.
static PRIMARY: Kind = Kind::of::<Body, 24>(&[IID_BUFFER], &BUFFER_V);
static BUFFER_V: Vtbl<24> = Vtbl([
    buffer_query as *const (),
    add_ref as *const (),
    release as *const (),
    get_caps as *const (),
    get_position as *const (),
    get_format as *const (),
    get_volume as *const (),
    get_pan as *const (),
    get_frequency as *const (),
    get_status as *const (),
    initialize as *const (),
    lock as *const (),
    play as *const (),
    set_position as *const (),
    set_format as *const (),
    set_volume as *const (),
    set_pan as *const (),
    set_frequency as *const (),
    stop as *const (),
    unlock as *const (),
    restore as *const (),
    // IDirectSoundBuffer8
    set_fx as *const (),
    acquire_resources as *const (),
    object_in_path as *const (),
]);
static NOTIFY_V: Vtbl<4> = side_vtbl!(set_notifications);

fn hand_out(kind: &'static Kind, what: What, out: *mut *mut Obj<Body>) -> HResult {
    let b = new(kind, Body { what, notify: Side::new(&NOTIFY_V) });
    unsafe {
        (*b).body.notify.of(b as *mut Head);
        *out = b;
    }
    S_OK
}

unsafe extern "system" fn buffer_query(this: This, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe {
        let body = &(*this).body;
        if *iid == IID_NOTIFY && matches!(&body.what, What::Secondary(b) if b.flags & CAPS_CTRLNOTIFY != 0) {
            return body.notify.give(out);
        }
        if matches!(*iid, IID_LISTENER3D | IID_BUFFER3D) {
            say(b"[dsound] 3D sound (IDirectSound3DListener, IDirectSound3DBuffer) isn't implemented yet\n\0");
        }
        query(this as *mut Head, iid, out)
    }
}

/// DSBUFFERDESC: size, flags, bytes, reserved, format*, 3D algorithm.
pub unsafe fn create(d: &Arc<Device>, desc: *const u32, out: *mut *mut Obj<Body>) -> HResult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let (size, flags, bytes) = unsafe { (*desc, *desc.add(1), *desc.add(2)) };
    let wfx = unsafe { (desc.add(4) as *const *const u8).read_unaligned() };
    // 40 bytes, or 24 as it was before DirectX 7.
    if (size != 40 && size != 24) || flags & !CAPS_ALL != 0 {
        return E_INVALIDARG;
    }
    if flags & CAPS_CTRL3D != 0 {
        say(b"[dsound] 3D buffers (DSBCAPS_CTRL3D) aren't implemented yet\n\0");
        return DSERR_CONTROLUNAVAIL;
    }
    if flags & CAPS_CTRLFX != 0 {
        say(b"[dsound] effects (DSBCAPS_CTRLFX) aren't implemented yet\n\0");
        return DSERR_CONTROLUNAVAIL;
    }
    if flags & CAPS_PRIMARY != 0 {
        // Its length and format are the device's to say.
        if bytes != 0 || !wfx.is_null() {
            return E_INVALIDARG;
        }
        return hand_out(&PRIMARY, What::Primary(d.clone(), flags), out);
    }
    if flags & CAPS_LOCHARDWARE != 0 {
        return DSERR_CONTROLUNAVAIL; // no buffers on the sound card
    }
    if wfx.is_null() || !(MIN_BYTES..=MAX_BYTES).contains(&bytes) {
        return E_INVALIDARG;
    }
    let Some((fmt, format)) = (unsafe { read_format(wfx) }) else { return DSERR_BADFORMAT };
    let block = fmt.block as u32;
    // Whole frames.
    let bytes = bytes.div_ceil(block) * block;
    let mut memory = Vec::new();
    if memory.try_reserve_exact(bytes as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    memory.resize(bytes as usize, if fmt.bits == 8 { 0x80 } else { 0 });
    let b = Arc::new(Buffer::new(d, Arc::new(Memory(UnsafeCell::new(memory))), bytes, flags, fmt, format, fmt.rate));
    d.add(&b);
    hand_out(&BUFFER, What::Secondary(b), out)
}

/// Another buffer over the same sound, with settings of its own that start
/// out as this one's are.
pub unsafe fn duplicate(d: &Arc<Device>, of: This, out: *mut *mut Obj<Body>) -> HResult {
    if !unsafe { is(of as *const (), &BUFFER) } {
        return E_INVALIDARG;
    }
    let What::Secondary(b) = (unsafe { &(*of).body.what }) else { return DSERR_INVALIDCALL };
    let (rate, volume, pan) = {
        let s = b.st.lock();
        (s.rate, s.volume, s.pan)
    };
    let made = Buffer::new(d, b.memory.clone(), b.bytes, b.flags, b.fmt, b.format.clone(), rate);
    {
        let mut s = made.st.lock();
        s.volume = volume;
        s.pan = pan;
    }
    let made = Arc::new(made);
    d.add(&made);
    hand_out(&BUFFER, What::Secondary(made), out)
}

unsafe fn what<'a>(this: This) -> &'a What {
    unsafe { &(*this).body.what }
}

fn flags_of(w: &What) -> u32 {
    match w {
        What::Secondary(b) => b.flags,
        What::Primary(_, flags) => *flags,
    }
}

/// `*out` is `f`'s, for a buffer made with `control`.
unsafe fn read_setting(this: This, control: u32, out: *mut i32, f: impl FnOnce(&What) -> i32) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let w = unsafe { what(this) };
    if flags_of(w) & control == 0 {
        return DSERR_CONTROLUNAVAIL;
    }
    unsafe { *out = f(w) };
    S_OK
}

/// DSBCAPS: size, flags, bytes, two rates of transfer.
unsafe extern "system" fn get_caps(this: This, caps: *mut u32) -> HResult {
    if caps.is_null() || unsafe { *caps } < 20 {
        return E_INVALIDARG;
    }
    let w = unsafe { what(this) };
    unsafe {
        *caps.add(1) = flags_of(w) | CAPS_LOCSOFTWARE;
        *caps.add(2) = match w {
            What::Secondary(b) => b.bytes,
            What::Primary(..) => 0,
        };
        *caps.add(3) = 0;
        *caps.add(4) = 0;
    }
    S_OK
}

unsafe extern "system" fn get_position(this: This, play: *mut u32, write: *mut u32) -> HResult {
    if play.is_null() && write.is_null() {
        return E_INVALIDARG;
    }
    let What::Secondary(b) = (unsafe { what(this) }) else {
        say(b"[dsound] a primary buffer's position isn't implemented yet\n\0");
        return DSERR_INVALIDCALL;
    };
    let s = b.st.lock();
    let (p, w) = if s.playing { (b.now(&s).play, s.pushed) } else { (0, 0) };
    for (out, n) in [(play, p), (write, w)] {
        if !out.is_null() {
            unsafe { *out = b.offset(&s, n) };
        }
    }
    S_OK
}

unsafe extern "system" fn get_format(this: This, out: *mut u8, size: u32, written: *mut u32) -> HResult {
    if out.is_null() && written.is_null() {
        return E_INVALIDARG;
    }
    let f = match unsafe { what(this) } {
        What::Secondary(b) => b.format.clone(),
        What::Primary(d, _) => d.set.lock().format.clone(),
    };
    // With no buffer: its length.
    let n = if out.is_null() { f.len() } else { f.len().min(size as usize) };
    unsafe {
        if !out.is_null() {
            core::ptr::copy_nonoverlapping(f.as_ptr(), out, n);
        }
        if !written.is_null() {
            *written = n as u32;
        }
    }
    S_OK
}

unsafe extern "system" fn get_volume(this: This, out: *mut i32) -> HResult {
    unsafe {
        read_setting(this, CAPS_CTRLVOLUME, out, |w| match w {
            What::Secondary(b) => b.st.lock().volume,
            What::Primary(d, _) => d.set.lock().volume,
        })
    }
}

unsafe extern "system" fn get_pan(this: This, out: *mut i32) -> HResult {
    unsafe {
        read_setting(this, CAPS_CTRLPAN, out, |w| match w {
            What::Secondary(b) => b.st.lock().pan,
            What::Primary(d, _) => d.set.lock().pan,
        })
    }
}

unsafe extern "system" fn get_frequency(this: This, out: *mut i32) -> HResult {
    unsafe {
        read_setting(this, CAPS_CTRLFREQUENCY, out, |w| match w {
            What::Secondary(b) => b.st.lock().rate as i32,
            What::Primary(d, _) => {
                let f = &d.set.lock().format;
                i32::from_le_bytes([f[4], f[5], f[6], f[7]])
            }
        })
    }
}

unsafe extern "system" fn get_status(this: This, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let (playing, looping) = match unsafe { what(this) } {
        What::Secondary(b) => {
            let s = b.st.lock();
            (s.playing, s.looping)
        }
        What::Primary(d, _) => {
            let on = d.set.lock().playing;
            (on, on)
        }
    };
    unsafe { *out = if playing { STATUS_PLAYING } else { 0 } | if looping { STATUS_LOOPING } else { 0 } };
    S_OK
}

unsafe extern "system" fn initialize(_this: This, _sound: *mut (), _desc: *const u32) -> HResult {
    DSERR_ALREADYINITIALIZED
}

unsafe extern "system" fn lock(
    this: This, offset: u32, bytes: u32, p1: *mut *mut u8, n1: *mut u32, p2: *mut *mut u8, n2: *mut u32, flags: u32,
) -> HResult {
    if p1.is_null() || n1.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *p1 = null_mut();
        *n1 = 0;
        if !p2.is_null() {
            *p2 = null_mut();
        }
        if !n2.is_null() {
            *n2 = 0;
        }
    }
    let What::Secondary(b) = (unsafe { what(this) }) else { return DSERR_PRIOLEVELNEEDED };
    let offset = if flags & LOCK_FROMWRITECURSOR != 0 {
        let s = b.st.lock();
        b.offset(&s, if s.playing { s.pushed } else { 0 })
    } else {
        offset
    };
    let bytes = if flags & LOCK_ENTIREBUFFER != 0 { b.bytes } else { bytes };
    if offset >= b.bytes || bytes == 0 || bytes > b.bytes {
        return E_INVALIDARG;
    }
    let first = bytes.min(b.bytes - offset);
    unsafe {
        *p1 = b.memory.ptr().add(offset as usize);
        *n1 = first;
        // The rest is at the start of the buffer.
        if first < bytes && !p2.is_null() && !n2.is_null() {
            *p2 = b.memory.ptr();
            *n2 = bytes - first;
        }
    }
    S_OK
}

/// What was written is there already: Lock gave the buffer itself.
unsafe extern "system" fn unlock(this: This, _p1: *const u8, _n1: u32, _p2: *const u8, _n2: u32) -> HResult {
    match unsafe { what(this) } {
        What::Secondary(_) => S_OK,
        What::Primary(..) => DSERR_PRIOLEVELNEEDED,
    }
}

unsafe extern "system" fn play(this: This, _reserved: u32, _priority: u32, flags: u32) -> HResult {
    let looping = flags & PLAY_LOOPING != 0;
    let device = match unsafe { what(this) } {
        What::Secondary(b) => &b.device,
        What::Primary(d, _) => d,
    };
    if device.set.lock().level == 0 {
        return DSERR_PRIOLEVELNEEDED; // SetCooperativeLevel comes first
    }
    match unsafe { what(this) } {
        What::Secondary(b) => b.play(looping),
        // The mixer always runs; a program does this to keep it from
        // stopping between sounds.
        What::Primary(d, _) => {
            if !looping {
                return E_INVALIDARG;
            }
            d.set.lock().playing = true;
            S_OK
        }
    }
}

unsafe extern "system" fn stop(this: This) -> HResult {
    match unsafe { what(this) } {
        What::Secondary(b) => b.stop(),
        What::Primary(d, _) => d.set.lock().playing = false,
    }
    S_OK
}

unsafe extern "system" fn set_position(this: This, at: u32) -> HResult {
    let What::Secondary(b) = (unsafe { what(this) }) else { return DSERR_INVALIDCALL };
    if at >= b.bytes {
        return E_INVALIDARG;
    }
    b.seek(at / b.fmt.block as u32);
    S_OK
}

/// The primary buffer's: noted, and given back. As on Windows since Vista,
/// the mixer keeps its own.
unsafe extern "system" fn set_format(this: This, wfx: *const u8) -> HResult {
    let What::Primary(d, _) = (unsafe { what(this) }) else { return DSERR_INVALIDCALL };
    if wfx.is_null() {
        return E_INVALIDARG;
    }
    let mut s = d.set.lock();
    if s.level < DSSCL_PRIORITY {
        return DSERR_PRIOLEVELNEEDED;
    }
    let Some((_, format)) = (unsafe { read_format(wfx) }) else { return DSERR_BADFORMAT };
    s.format = format;
    S_OK
}

unsafe extern "system" fn set_volume(this: This, v: i32) -> HResult {
    let w = unsafe { what(this) };
    if flags_of(w) & CAPS_CTRLVOLUME == 0 {
        return DSERR_CONTROLUNAVAIL;
    }
    if !(-10_000..=0).contains(&v) {
        return E_INVALIDARG;
    }
    match w {
        What::Secondary(b) => {
            b.st.lock().volume = v;
            b.set_gain();
        }
        What::Primary(d, _) => {
            d.set.lock().volume = v;
            d.regain();
        }
    }
    S_OK
}

unsafe extern "system" fn set_pan(this: This, v: i32) -> HResult {
    let w = unsafe { what(this) };
    if flags_of(w) & CAPS_CTRLPAN == 0 {
        return DSERR_CONTROLUNAVAIL;
    }
    if !(-10_000..=10_000).contains(&v) {
        return E_INVALIDARG;
    }
    match w {
        What::Secondary(b) => {
            b.st.lock().pan = v;
            b.set_gain();
        }
        What::Primary(d, _) => {
            d.set.lock().pan = v;
            d.regain();
        }
    }
    S_OK
}

unsafe extern "system" fn set_frequency(this: This, rate: u32) -> HResult {
    let w = unsafe { what(this) };
    let What::Secondary(b) = w else { return DSERR_CONTROLUNAVAIL };
    if b.flags & CAPS_CTRLFREQUENCY == 0 {
        return DSERR_CONTROLUNAVAIL;
    }
    // DSBFREQUENCY_ORIGINAL.
    let rate = if rate == 0 { b.fmt.rate } else { rate };
    if !(100..=200_000).contains(&rate) {
        return E_INVALIDARG;
    }
    let mut s = b.st.lock();
    s.rate = rate;
    if let Some(k) = &s.stream {
        k.control(4, rate as u64);
    }
    S_OK
}

/// Buffers aren't lost: they're ordinary memory.
unsafe extern "system" fn restore(_this: This) -> HResult {
    S_OK
}

/// Only for a buffer made with DSBCAPS_CTRLFX, which `create` refuses.
unsafe extern "system" fn set_fx(_this: This, _n: u32, _effects: *const u8, _results: *mut u32) -> HResult {
    DSERR_CONTROLUNAVAIL
}
unsafe extern "system" fn acquire_resources(_this: This, _flags: u32, _n: u32, _results: *mut u32) -> HResult {
    DSERR_CONTROLUNAVAIL
}
unsafe extern "system" fn object_in_path(_this: This, _object: *const Guid, _i: u32, _iid: *const Guid, out: *mut usize) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    DSERR_OBJECTNOTFOUND
}

// -----| IDirectSoundNotify |-----

#[repr(C)]
#[derive(Clone, Copy)]
struct Mark {
    offset: u32,
    event: Handle,
}

unsafe extern "system" fn set_notifications(this: *mut Side, n: u32, marks: *const Mark) -> HResult {
    let What::Secondary(b) = (unsafe { what((*this).owner as This) }) else { return DSERR_INVALIDCALL };
    if n > 100_000 || (n > 0 && marks.is_null()) {
        return E_INVALIDARG;
    }
    let marks: Vec<(u32, Handle)> = (0..n as usize).map(|i| unsafe { marks.add(i).read_unaligned() }).map(|m| (m.offset, m.event)).collect();
    if marks.iter().any(|m| m.0 != OFFSETSTOP && m.0 >= b.bytes) {
        return E_INVALIDARG;
    }
    let mut s = b.st.lock();
    if s.playing {
        return DSERR_INVALIDCALL;
    }
    s.marks = marks;
    S_OK
}
