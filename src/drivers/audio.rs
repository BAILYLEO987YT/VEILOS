// -----| Sound: Intel HD Audio and the mixer |-----
//
// Intel High Definition Audio controllers (PCI class 04:03) with a codec that
// has an output pin: what QEMU's `intel-hda` with `hda-output` or `hda-duplex`
// is, and what most PCs since 2004 have. A graphics card's own (HDMI and
// DisplayPort sound) is set up once a Windows display driver runs the card,
// since that driver tells the codec about the monitor. Sound goes to one
// device at a time (`ACTIVE`); the others play silence.
//
// The controller plays a ring of 48 kHz, 16-bit stereo samples in a loop
// (`RING_BYTES`, four buffer descriptors). The mixer keeps the part of the
// ring just ahead of the controller's read position (LPIB) filled
// (`LEAD_BYTES`, 80 ms). It runs from the timer interrupt every few
// milliseconds on whichever CPU gets there, so it never allocates or frees.
// Silence is written when nothing plays. When a program is late with more
// sound the mixer waits for it rather than leave a gap, as long as enough is
// still ahead (`LOW_BYTES`): a WASAPI program has only 22 ms queued, less than
// is mixed at once after the timer was held up.
//
// Programs play through streams (`Stream`, made by VEIL_SOUND in
// nt/sound.rs): each has its own rate (1-192 kHz; DirectSound may change it
// to 100 Hz-200 kHz while it plays), 8 or 16 bits, mono or stereo, a queue of up to about 250 ms and a volume. The mixer converts each
// one to 48 kHz stereo (linear interpolation), adds them, applies the master
// volume (the Quick Settings slider) and clips. Everything is integer: the
// kernel doesn't use SSE.
//
// Codec commands go through the CORB/RIRB rings, polled. No interrupts.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

use crate::hal::pci::PciDevice;

// =====================================================================
// -----| master volume |-----
// =====================================================================

static VOLUME: AtomicU8 = AtomicU8::new(50); // 0-100

pub fn get_volume() -> u8 {
    VOLUME.load(Ordering::Relaxed)
}

pub fn set_volume(vol: u8) {
    VOLUME.store(vol.min(100), Ordering::Relaxed);
    note_change();
}

/// Muted: nothing is heard, and the volume is kept for when it's not.
static MUTED: AtomicBool = AtomicBool::new(false);

pub fn muted() -> bool {
    MUTED.load(Ordering::Relaxed)
}

pub fn set_muted(m: bool) {
    MUTED.store(m, Ordering::Relaxed);
    note_change();
}

/// The master volume as a Q16 gain: the square of the slider's fraction, so
/// the slider's middle sounds about half as loud. Muted, none.
fn master_gain() -> i64 {
    if muted() {
        return 0;
    }
    let v = get_volume() as i64;
    v * v * 65536 / 10_000
}

// =====================================================================
// -----| streams |-----
// =====================================================================

/// The mixer's output format.
pub const OUT_RATE: u32 = 48_000;

pub struct StreamState {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
    /// Queued bytes: a fixed ring (`head`, `len`), never resized.
    buf: Vec<u8>,
    head: usize,
    len: usize,
    /// Bytes the mixer has taken from the queue since the stream opened.
    pub consumed: u64,
    /// Source frames per output frame, 32.32 fixed point.
    step: u64,
    /// How far between `cur` and `next` the next output frame is (0.32).
    frac: u64,
    cur: [i32; 2],
    next: [i32; 2],
    /// `next` holds a frame (false at the start and after a reset).
    primed: bool,
    /// It ran dry (or never had anything) and nothing has come since: the
    /// mixer doesn't wait for it.
    quiet: bool,
    pub paused: bool,
    /// Q16 gains, left and right (0x10000 = full).
    pub gain: [i64; 2],
    /// Set each time `period` more output frames have been mixed while the
    /// stream isn't paused, fed or not (WASAPI's event-driven streams).
    event: Option<Arc<crate::nt::objects::EventObject>>,
    period: u32,
    since: u32,
    /// Output frames mixed since the stream opened, paused or not.
    mixed: u64,
    /// The last mixes: `mixed` and `consumed` after each, oldest at
    /// `past_at`. What `heard` looks back through.
    past: [(u64, u64); PAST],
    past_at: usize,
}

/// Mixes come at least 4 ms apart, so this many reach back past what the
/// device has yet to play (80 ms).
const PAST: usize = 32;

impl StreamState {
    pub fn frame_bytes(&self) -> usize {
        self.channels as usize * self.bits as usize / 8
    }
    pub fn queued(&self) -> usize {
        self.len
    }
    pub fn free(&self) -> usize {
        self.buf.len() - self.len
    }

    /// Queue as much of `data` as fits, whole frames only. Returns the count.
    pub fn push(&mut self, data: &[u8]) -> usize {
        let fb = self.frame_bytes();
        let n = data.len().min(self.free()) / fb * fb;
        let cap = self.buf.len();
        let mut tail = (self.head + self.len) % cap;
        let mut done = 0;
        while done < n {
            let run = (n - done).min(cap - tail);
            self.buf[tail..tail + run].copy_from_slice(&data[done..done + run]);
            done += run;
            tail = (tail + run) % cap;
        }
        self.len += n;
        self.quiet &= n == 0;
        n
    }

    /// Bytes of the stream that had been played when `ahead` more output
    /// frames than now were mixed (the ones the device hasn't got to).
    fn heard(&self, ahead: u64) -> u64 {
        let at = self.mixed.saturating_sub(ahead);
        let mut after = (self.mixed, self.consumed);
        for i in 1..=PAST {
            let p = self.past[(self.past_at + PAST - i) % PAST];
            if p.0 <= at {
                let (frames, bytes) = (after.0 - p.0, after.1 - p.1);
                let fb = self.frame_bytes() as u64;
                let part = if frames == 0 { bytes } else { bytes * (at - p.0) / frames };
                return p.1 + part / fb * fb;
            }
            after = p;
        }
        after.1
    }

    /// What every mix does to the stream: its share of `out`, then its event.
    fn play(&mut self, out: &mut [i32]) {
        self.mix_into(out);
        let frames = out.len() / 2;
        self.mixed += frames as u64;
        self.past[self.past_at] = (self.mixed, self.consumed);
        self.past_at = (self.past_at + 1) % PAST;
        if let Some(e) = self.event.as_ref().filter(|_| !self.paused) {
            self.since += frames as u32;
            if self.since >= self.period {
                self.since %= self.period;
                e.set();
            }
        }
    }

    /// Play what's queued, and what comes, at another rate
    /// (IDirectSoundBuffer::SetFrequency). False for one it doesn't take.
    pub fn set_rate(&mut self, rate: u32) -> bool {
        if !(100..=200_000).contains(&rate) {
            return false;
        }
        self.rate = rate;
        self.step = ((rate as u64) << 32) / OUT_RATE as u64;
        true
    }

    /// Drop everything queued (waveOutReset).
    pub fn flush(&mut self) {
        self.head = 0;
        self.len = 0;
        self.primed = false;
        self.quiet = true;
        self.frac = 0;
    }

    fn pop_frame(&mut self) -> Option<[i32; 2]> {
        let fb = self.frame_bytes();
        if self.len < fb {
            return None;
        }
        let cap = self.buf.len();
        let mut b = [0u8; 4];
        for (i, x) in b.iter_mut().enumerate().take(fb) {
            *x = self.buf[(self.head + i) % cap];
        }
        self.head = (self.head + fb) % cap;
        self.len -= fb;
        self.consumed += fb as u64;
        let s = |i: usize| -> i32 {
            if self.bits == 8 {
                (b[i] as i32 - 128) << 8
            } else {
                i16::from_le_bytes([b[2 * i], b[2 * i + 1]]) as i32
            }
        };
        Some(if self.channels == 1 { [s(0), s(0)] } else { [s(0), s(1)] })
    }

    /// How many output frames it has before it runs dry; None if the mixer
    /// needn't care.
    fn ready(&self) -> Option<u64> {
        if self.paused || self.quiet {
            return None;
        }
        let queued = (self.len / self.frame_bytes()) as u64;
        // The frames it can still step past: `mix_into` holds two of them.
        let steps = if self.primed { queued + 1 } else { queued.saturating_sub(1) };
        Some((steps << 32).saturating_sub(self.frac + 1) / self.step)
    }

    /// Add up to `out.len() / 2` frames of this stream at 48 kHz into `out`.
    /// Stops early when the queue runs dry (the rest of it stays silent).
    fn mix_into(&mut self, out: &mut [i32]) {
        if self.paused {
            return;
        }
        if !self.primed {
            let Some(f) = self.pop_frame() else {
                self.quiet = true;
                return;
            };
            self.cur = f;
            let Some(f) = self.pop_frame() else {
                // One frame only: play it as is.
                self.next = f;
                self.primed = true;
                self.quiet = true;
                return;
            };
            self.next = f;
            self.primed = true;
        }
        for o in out.chunks_exact_mut(2) {
            let t = (self.frac >> 16) as i64; // 0..65535
            for c in 0..2 {
                let a = self.cur[c] as i64;
                let b = self.next[c] as i64;
                let v = a + ((b - a) * t >> 16);
                o[c] += (v * self.gain[c] >> 16) as i32;
            }
            self.frac += self.step;
            while self.frac >= 1 << 32 {
                self.frac -= 1 << 32;
                match self.pop_frame() {
                    Some(f) => {
                        self.cur = self.next;
                        self.next = f;
                    }
                    None => {
                        // Starved: hold the position until more arrives.
                        self.cur = self.next;
                        self.primed = false;
                        self.quiet = true;
                        self.frac = 0;
                        // `next` was consumed already; start over from the
                        // next frame written.
                        return;
                    }
                }
            }
        }
    }
}

pub struct Stream {
    pub state: Mutex<StreamState>,
}

/// Streams the mixer plays. Changed only with interrupts off (the mixer
/// runs in the timer interrupt and spins on these locks).
static STREAMS: Mutex<Vec<Arc<Stream>>> = Mutex::new(Vec::new());

/// Streams in the mixer (sys/counters.rs).
pub fn stream_count() -> usize { without_interrupts(|| STREAMS.lock().len()) }

/// Is a program playing something? Interrupts are off throughout: the mixer
/// takes the list's lock in the timer interrupt.
pub fn playing() -> bool {
    without_interrupts(|| STREAMS.lock().iter().any(|s| with_stream(s, |st| !st.paused && st.queued() > 0)))
}

/// Is there a device to play on?
pub fn present() -> bool {
    PRESENT.load(Ordering::Relaxed) || BLUETOOTH.load(Ordering::Relaxed)
}
static PRESENT: AtomicBool = AtomicBool::new(false);

/// While Bluetooth headphones play (usb/a2dp.rs), the mix goes to them:
/// their thread pulls it (`pull`) at their pace, and the sound card plays
/// silence.
static BLUETOOTH: AtomicBool = AtomicBool::new(false);

pub fn set_bluetooth(on: bool) {
    BLUETOOTH.store(on, Ordering::Relaxed);
}

/// The next `out.len() / 2` stereo frames of the mix at 48 kHz, master
/// volume applied (for Bluetooth audio).
pub fn pull(out: &mut [i16]) {
    let mut acc = vec![0i32; out.len() & !1];
    without_interrupts(|| {
        let streams = STREAMS.lock();
        for s in streams.iter() {
            s.state.lock().play(&mut acc);
        }
        mix_tone(&mut acc);
    });
    let master = master_gain();
    for (o, v) in out.iter_mut().zip(acc) {
        *o = ((v as i64 * master) >> 16).clamp(-32768, 32767) as i16;
    }
}

/// Lock a stream's state with interrupts off (the mixer may want it).
pub fn with_stream<R>(s: &Stream, f: impl FnOnce(&mut StreamState) -> R) -> R {
    without_interrupts(|| f(&mut s.state.lock()))
}

/// Signal `event` every `period` of the stream's frames from now on.
/// The one it had is let go here, never in the interrupt.
pub fn set_event(s: &Stream, event: Arc<crate::nt::objects::EventObject>, period: u32) {
    let old = with_stream(s, |st| {
        st.period = ((period as u64 * OUT_RATE as u64 / st.rate as u64) as u32).max(1);
        st.since = 0;
        st.event.replace(event)
    });
    drop(old);
}

/// Bytes of the stream that have come out of the device. (Bluetooth's own
/// delay isn't known, so there it's what has been sent.)
pub fn heard(s: &Stream) -> u64 {
    without_interrupts(|| {
        // The order the mixer takes them in.
        let list = DEVICES.lock();
        let active = ACTIVE.load(Ordering::Relaxed);
        let ahead = match list.iter().find(|h| h.up && h.base == active) {
            Some(h) if !BLUETOOTH.load(Ordering::Relaxed) => h.ahead() as u64 / 4,
            _ => 0,
        };
        s.state.lock().heard(ahead)
    })
}

/// A new stream, added to the mixer, with room for `room` frames (at most two
/// seconds; 0: about 250 ms): more for one whose filler may wait long for its
/// turn on a CPU. None for a format it doesn't take.
pub fn open_stream(rate: u32, channels: u16, bits: u16, room: u32) -> Option<Arc<Stream>> {
    if !(1000..=192_000).contains(&rate) || !(1..=2).contains(&channels) || !(bits == 8 || bits == 16) {
        return None;
    }
    let frame = channels as usize * bits as usize / 8;
    let cap = match room {
        // About 250 ms, at least 8 KiB.
        0 => ((rate as usize / 4) * frame).max(8192) / frame * frame,
        n => n.min(rate * 2) as usize * frame,
    };
    let s = Arc::new(Stream {
        state: Mutex::new(StreamState {
            rate,
            channels,
            bits,
            buf: vec![0; cap],
            head: 0,
            len: 0,
            consumed: 0,
            step: ((rate as u64) << 32) / OUT_RATE as u64,
            frac: 0,
            cur: [0; 2],
            next: [0; 2],
            primed: false,
            quiet: true,
            paused: false,
            gain: [0x10000; 2],
            event: None,
            period: 1,
            since: 0,
            mixed: 0,
            past: [(0, 0); PAST],
            past_at: 0,
        }),
    });
    without_interrupts(|| STREAMS.lock().push(s.clone()));
    Some(s)
}

/// Take a stream out of the mixer (its handle closed). Its memory is freed
/// here, never in the interrupt.
pub fn close_stream(s: &Arc<Stream>) {
    let removed = without_interrupts(|| {
        let mut list = STREAMS.lock();
        let i = list.iter().position(|x| Arc::ptr_eq(x, s));
        i.map(|i| list.swap_remove(i))
    });
    drop(removed);
}

// =====================================================================
// -----| HD Audio registers |-----
// =====================================================================

const GCAP: u64 = 0x00;
const GCTL: u64 = 0x08;
const STATESTS: u64 = 0x0E;
const CORBLBASE: u64 = 0x40;
const CORBUBASE: u64 = 0x44;
const CORBWP: u64 = 0x48;
const CORBRP: u64 = 0x4A;
const CORBCTL: u64 = 0x4C;
const CORBSIZE: u64 = 0x4E;
const RIRBLBASE: u64 = 0x50;
const RIRBUBASE: u64 = 0x54;
const RIRBWP: u64 = 0x58;
const RINTCNT: u64 = 0x5A;
const RIRBCTL: u64 = 0x5C;
const RIRBSTS: u64 = 0x5D;
const RIRBSIZE: u64 = 0x5E;
const DPLBASE: u64 = 0x70;
const DPUBASE: u64 = 0x74;
// Stream descriptor registers, from the descriptor's base.
const SD_CTL: u64 = 0x00;
const SD_STS: u64 = 0x03;
const SD_LPIB: u64 = 0x04;
const SD_CBL: u64 = 0x08;
const SD_LVI: u64 = 0x0C;
const SD_FMT: u64 = 0x12;
const SD_BDPL: u64 = 0x18;
const SD_BDPU: u64 = 0x1C;

/// 48 kHz, 16 bits, 2 channels.
const STREAM_FORMAT: u16 = 0x0011;
const STREAM_TAG: u32 = 1;

/// The ring the controller plays: 4 x 16 KiB, about 341 ms.
const BDL_ENTRIES: usize = 4;
const RING_BYTES: usize = BDL_ENTRIES * 16384;
/// How far ahead of the controller the mixer keeps the ring filled.
const LEAD_BYTES: usize = 80 * (OUT_RATE as usize / 1000) * 4;
/// With no more than this ahead the mixer goes on whether or not every
/// stream has something: 40 ms, which its own lateness mustn't use up.
const LOW_BYTES: usize = LEAD_BYTES / 2;
/// Frames mixed per pass at most.
const CHUNK_FRAMES: usize = 1024;

/// What an output pin is (its configuration default's device type).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OutKind {
    LineOut,
    Speaker,
    Headphones,
    Digital,
    /// HDMI or DisplayPort: there only while a monitor that takes sound is.
    Hdmi,
    Other,
}

/// An output pin the codec has, with the way to it opened.
#[derive(Clone, Debug)]
struct Output {
    nid: u32,
    kind: OutKind,
    /// "Speakers", "Headphones (front)".
    name: alloc::string::String,
    /// Its pin control's other bits (the headphone amplifier).
    ctl: u32,
    /// A jack that says whether something is plugged in.
    senses: bool,
    /// Something is plugged in (last asked).
    plugged: bool,
    /// Sound goes to it now.
    on: bool,
    /// Its converter.
    dac: u32,
    /// HDMI: the pin sense last read (bit 31: a monitor, bit 30: its ELD is
    /// valid), and whether the monitor is on DisplayPort.
    sensed: u32,
    dp: bool,
}

impl Output {
    /// Can be chosen: an HDMI output only with a monitor that takes sound.
    fn there(&self) -> bool {
        self.kind != OutKind::Hdmi || self.plugged
    }
}

struct Hda {
    base: u64,
    /// A graphics card's sound function.
    gpu: bool,
    /// Set up and playing (its display driver may have stopped).
    up: bool,
    /// Verbs unanswered in a row: a card's codec that stops answering isn't
    /// asked any more.
    unanswered: u32,
    outputs: Vec<Output>,
    /// The output stream descriptor's registers.
    sd: u64,
    corb: *mut u32,
    rirb: *mut u64,
    corb_wp: u16,
    rirb_rp: u16,
    codec: u32,
    /// The sample ring (CPU view).
    ring: *mut i16,
    /// Where the mixer writes next, in bytes into the ring.
    write_pos: usize,
    /// DMA addresses: the CORB/RIRB/BDL page and the ring (`bring_up`).
    ctl_phys: u64,
    ring_phys: u64,
    acc: Box<[i32]>,
}

// The raw pointers are DMA memory owned by the driver for the kernel's life.
unsafe impl Send for Hda {}

static DEVICES: Mutex<Vec<Hda>> = Mutex::new(Vec::new());

/// The device sound goes to (its `base`).
static ACTIVE: AtomicU64 = AtomicU64::new(0);

impl Hda {
    fn r8(&self, o: u64) -> u8 { unsafe { core::ptr::read_volatile((self.base + o) as *const u8) } }
    fn r16(&self, o: u64) -> u16 { unsafe { core::ptr::read_volatile((self.base + o) as *const u16) } }
    fn r32(&self, o: u64) -> u32 { unsafe { core::ptr::read_volatile((self.base + o) as *const u32) } }
    fn w8(&self, o: u64, v: u8) { unsafe { core::ptr::write_volatile((self.base + o) as *mut u8, v) } }
    fn w16(&self, o: u64, v: u16) { unsafe { core::ptr::write_volatile((self.base + o) as *mut u16, v) } }
    fn w32(&self, o: u64, v: u32) { unsafe { core::ptr::write_volatile((self.base + o) as *mut u32, v) } }

    /// Send one verb and wait for its answer.
    fn cmd(&mut self, verb: u32) -> Option<u32> {
        if self.gpu && self.unanswered >= 4 {
            return None;
        }
        self.corb_wp = (self.corb_wp + 1) % 256;
        unsafe { core::ptr::write_volatile(self.corb.add(self.corb_wp as usize), verb) };
        self.w16(CORBWP, self.corb_wp);
        loop {
            let ok = crate::arch::time::spin_until(20_000, || (self.r16(RIRBWP) & 0xFF) != self.rirb_rp);
            if !ok {
                crate::serial_println!("[AUDIO] verb {:#010x}: no answer", verb);
                self.unanswered += 1;
                return None;
            }
            self.rirb_rp = (self.rirb_rp + 1) % 256;
            let e = unsafe { core::ptr::read_volatile(self.rirb.add(self.rirb_rp as usize)) };
            // Clearing the response flag lets QEMU go on past RINTCNT answers.
            self.w8(RIRBSTS, 0x05);
            if e & (1 << 36) != 0 {
                continue; // unsolicited
            }
            self.unanswered = 0;
            return Some(e as u32);
        }
    }

    /// A 12-bit verb with an 8-bit payload.
    fn verb(&mut self, nid: u32, verb: u32, payload: u32) -> u32 {
        self.cmd((self.codec << 28) | (nid << 20) | (verb << 8) | (payload & 0xFF)).unwrap_or(0)
    }
    /// A 4-bit verb with a 16-bit payload.
    fn verb4(&mut self, nid: u32, verb: u32, payload: u32) -> u32 {
        self.cmd((self.codec << 28) | (nid << 20) | (verb << 16) | (payload & 0xFFFF)).unwrap_or(0)
    }
    fn param(&mut self, nid: u32, p: u32) -> u32 {
        self.verb(nid, 0xF00, p)
    }

    /// The nodes `nid` takes input from.
    fn connections(&mut self, nid: u32) -> Vec<u32> {
        let len = self.param(nid, 0x0E);
        let (count, long) = ((len & 0x7F) as u32, len & 0x80 != 0);
        let mut out = Vec::new();
        let per = if long { 2 } else { 4 };
        let mut i = 0;
        while i < count {
            let r = self.verb(nid, 0xF02, i);
            for k in 0..per {
                if i + k >= count {
                    break;
                }
                let e = if long { (r >> (16 * k)) & 0xFFFF } else { (r >> (8 * k)) & 0xFF };
                let range = if long { e & 0x8000 != 0 } else { e & 0x80 != 0 };
                let n = if long { e & 0x7FFF } else { e & 0x7F };
                if range {
                    if let Some(&prev) = out.last() {
                        for m in prev + 1..=n {
                            out.push(m);
                        }
                        continue;
                    }
                }
                out.push(n);
            }
            i += per;
        }
        out
    }

    /// Widget type: 0 output, 1 input, 2 mixer, 3 selector, 4 pin.
    fn wtype(&mut self, nid: u32) -> u32 {
        (self.param(nid, 0x09) >> 20) & 0xF
    }

    /// A path from `nid` back to an output converter: the nodes from `nid`
    /// to the converter, each with the connection index it uses.
    fn path_to_dac(&mut self, nid: u32, depth: u32, path: &mut Vec<(u32, u32)>) -> bool {
        if depth > 5 {
            return false;
        }
        let conns = self.connections(nid);
        for (i, &c) in conns.iter().enumerate() {
            let t = self.wtype(c);
            if t == 0 {
                path.push((nid, i as u32));
                path.push((c, 0));
                return true;
            }
            if t == 2 || t == 3 {
                path.push((nid, i as u32));
                if self.path_to_dac(c, depth + 1, path) {
                    return true;
                }
                path.pop();
            }
        }
        false
    }

    /// Power up, unmute and open the way from `path`'s pin to its converter.
    fn enable_path(&mut self, path: &[(u32, u32)]) {
        for (k, &(nid, idx)) in path.iter().enumerate() {
            self.verb(nid, 0x705, 0); // D0
            let caps = self.param(nid, 0x09);
            let t = (caps >> 20) & 0xF;
            if k + 1 < path.len() && (t == 3 || t == 4) {
                self.verb(nid, 0x701, idx); // connection select
            }
            // Output amp: 0 dB (its offset), unmuted, both channels.
            if caps & (1 << 2) != 0 {
                let ac = if caps & (1 << 3) != 0 { self.param(nid, 0x12) } else { self.param(1, 0x12) };
                let zero_db = ac & 0x7F;
                self.verb4(nid, 0x3, 0xB000 | zero_db);
            }
            // Input amp on the input used: unmuted, 0 dB.
            if caps & (1 << 1) != 0 && k + 1 < path.len() {
                let ac = if caps & (1 << 3) != 0 { self.param(nid, 0x0D) } else { self.param(1, 0x0D) };
                self.verb4(nid, 0x3, 0x7000 | (idx << 8) | (ac & 0x7F));
            }
        }
    }

    fn set_up_codec(&mut self) -> bool {
        let groups = self.param(0, 0x04);
        let (start, count) = ((groups >> 16) & 0xFF, groups & 0xFF);
        let Some(afg) = (start..start + count).find(|&n| self.param(n, 0x05) & 0xFF == 1) else {
            crate::serial_println!("[AUDIO] codec {}: no audio function group", self.codec);
            return false;
        };
        self.verb(afg, 0x705, 0); // D0
        if self.gpu {
            // Until it's there (its actual state, bits 4-7).
            for _ in 0..20 {
                if (self.verb(afg, 0xF05, 0) >> 4) & 0xF == 0 {
                    break;
                }
                crate::arch::time::delay_ms(5);
            }
        }
        let ws = self.param(afg, 0x04);
        let (wstart, wcount) = ((ws >> 16) & 0xFF, ws & 0xFF);
        let mut dacs: Vec<u32> = Vec::new();
        for nid in wstart..wstart + wcount {
            if self.wtype(nid) != 4 {
                continue;
            }
            let pincaps = self.param(nid, 0x0C);
            if pincaps & (1 << 4) == 0 {
                continue; // can't output
            }
            let config = self.verb(nid, 0xF1C, 0);
            if config >> 30 == 1 {
                continue; // nothing connected to it
            }
            let mut path = Vec::new();
            if !self.path_to_dac(nid, 0, &mut path) {
                continue;
            }
            self.enable_path(&path);
            // HDMI (bit 7) or DisplayPort (bit 24) on a digital pin.
            if pincaps & (1 << 7 | 1 << 24) != 0 && self.param(nid, 0x09) & (1 << 9) != 0 {
                let dac = path.last().unwrap().0;
                self.verb(nid, 0x707, 0); // off until chosen
                self.verb(dac, 0x70D, 0x01); // the converter's digital side on
                crate::serial_println!("[AUDIO] HDMI/DisplayPort pin {} (caps {:#x}, config {:#010x}) <- converter {}", nid, pincaps, config, dac);
                self.outputs.push(Output {
                    nid, kind: OutKind::Hdmi, name: alloc::string::String::from("HDMI"), ctl: 0,
                    senses: true, plugged: false, on: false, dac, sensed: 0, dp: false,
                });
                if !dacs.contains(&dac) {
                    dacs.push(dac);
                }
                continue;
            }
            let device = (config >> 20) & 0xF;
            let hp = if device == 2 && pincaps & (1 << 3) != 0 { 0x80 } else { 0 };
            self.verb(nid, 0x707, 0x40 | hp); // output enabled
            if pincaps & (1 << 16) != 0 {
                self.verb(nid, 0x70C, 0x02); // external amplifier on
            }
            let dac = path.last().unwrap().0;
            crate::serial_println!("[AUDIO] output pin {} (device {}) <- converter {}", nid, device, dac);
            // What it is, for choosing it: the device type, and for a jack
            // where it is (front or rear), if it can tell when something's
            // plugged in (presence detect, and not "no detection" in its
            // configuration).
            let kind = match device {
                0 => OutKind::LineOut,
                1 => OutKind::Speaker,
                2 => OutKind::Headphones,
                4 | 5 => OutKind::Digital,
                _ => OutKind::Other,
            };
            let jack = config >> 30 == 0;
            let place = match (config >> 24) & 0xF {
                1 if jack => " (rear)",
                2 if jack => " (front)",
                _ => "",
            };
            let base = match kind {
                OutKind::LineOut => "Line out",
                OutKind::Speaker => "Speakers",
                OutKind::Headphones => "Headphones",
                OutKind::Digital => "Digital out",
                OutKind::Hdmi => "HDMI",
                OutKind::Other => "Output",
            };
            let senses = jack && pincaps & (1 << 2) != 0 && (config >> 8) & 1 == 0;
            self.outputs.push(Output {
                nid, kind, name: alloc::format!("{}{}", base, place), ctl: hp,
                senses, plugged: false, on: true, dac, sensed: 0, dp: false,
            });
            if !dacs.contains(&dac) {
                dacs.push(dac);
            }
        }
        if dacs.is_empty() {
            crate::serial_println!("[AUDIO] codec {}: no output path", self.codec);
            return false;
        }
        for &dac in &dacs {
            self.verb4(dac, 0x2, STREAM_FORMAT as u32);
            self.verb(dac, 0x706, STREAM_TAG << 4);
        }
        true
    }

    /// Bytes mixed that the controller hasn't played yet.
    fn ahead(&self) -> usize {
        let lpib = self.r32(self.sd + SD_LPIB) as usize % RING_BYTES;
        (self.write_pos + RING_BYTES - lpib) % RING_BYTES
    }

    /// Fill the ring up to `LEAD_BYTES` ahead of the controller: with the
    /// streams if this is the device sound goes to (`active`), else silence.
    fn mix(&mut self, active: bool) {
        let mut ahead = self.ahead();
        if ahead > LEAD_BYTES + CHUNK_FRAMES * 4 {
            // The controller passed us (a long stall): start again just ahead.
            self.write_pos = (self.r32(self.sd + SD_LPIB) as usize + 64 * 4) % RING_BYTES;
            ahead = 64 * 4;
        }
        let mut need = LEAD_BYTES.saturating_sub(ahead) / 4;
        if need == 0 {
            return;
        }
        let master = master_gain();
        let streams = STREAMS.lock();
        if active && !BLUETOOTH.load(Ordering::Relaxed) {
            let ready = streams.iter().filter_map(|s| s.state.lock().ready()).min().unwrap_or(u64::MAX);
            need = need.min((LOW_BYTES.saturating_sub(ahead) / 4).max(ready.min(need as u64) as usize));
        }
        while need > 0 {
            let frames = need.min(CHUNK_FRAMES);
            let acc = &mut self.acc[..frames * 2];
            acc.fill(0);
            if active && !BLUETOOTH.load(Ordering::Relaxed) {
                for s in streams.iter() {
                    s.state.lock().play(acc);
                }
                mix_tone(acc);
            }
            let mut pos = self.write_pos / 2; // in samples
            for &v in acc.iter() {
                let v = ((v as i64 * master) >> 16).clamp(-32768, 32767) as i16;
                unsafe { core::ptr::write_volatile(self.ring.add(pos), v) };
                pos = (pos + 1) % (RING_BYTES / 2);
            }
            self.write_pos = pos * 2;
            need -= frames;
        }
    }
}

/// CPU WHY: the sound cards stop reading silence from memory, if nothing
/// plays. A program that starts to play is heard once it goes on.
pub fn pause_silence() -> bool {
    without_interrupts(|| {
        if !PRESENT.load(Ordering::Relaxed) || needs_tick() {
            return false;
        }
        for h in DEVICES.lock().iter().filter(|h| h.up) {
            h.w8(h.sd + SD_CTL, 0x00);
        }
        true
    })
}

pub fn resume_silence() {
    without_interrupts(|| {
        for h in DEVICES.lock().iter().filter(|h| h.up) {
            h.w8(h.sd + SD_CTL, 0x02);
        }
    })
}

static LAST_MIX_MS: AtomicU64 = AtomicU64::new(0);

/// The test tone (`test_tone`): frames still to play, left then right, and
/// its phase (1/2^32 of a cycle).
static TONE_FRAMES: AtomicU32 = AtomicU32::new(0);
static TONE_PHASE: AtomicU32 = AtomicU32::new(0);
const TONE_SIDE_FRAMES: u32 = OUT_RATE;

/// A 440 Hz tone, one second in the left channel, then one in the right:
/// which outputs (and which side of the headphones) play, at the volume
/// set. False with no sound device.
pub fn test_tone() -> bool {
    if !present() {
        return false;
    }
    TONE_PHASE.store(0, Ordering::Relaxed);
    TONE_FRAMES.store(2 * TONE_SIDE_FRAMES, Ordering::Relaxed);
    true
}

/// Add the test tone to `acc` (interleaved stereo), if one is playing.
fn mix_tone(acc: &mut [i32]) {
    let mut left = TONE_FRAMES.load(Ordering::Relaxed);
    if left == 0 {
        return;
    }
    // 440 Hz at 48 kHz, as a phase step; a triangle wave a quarter of full
    // scale.
    const STEP: u32 = (440u64 * (1u64 << 32) / OUT_RATE as u64) as u32;
    let mut phase = TONE_PHASE.load(Ordering::Relaxed);
    for frame in acc.chunks_exact_mut(2) {
        if left == 0 {
            break;
        }
        let p = (phase >> 16) as i32; // 0..65535
        let tri = if p < 32768 { p * 2 - 32768 } else { (65535 - p) * 2 - 32768 } / 4;
        frame[if left > TONE_SIDE_FRAMES { 0 } else { 1 }] += tri;
        phase = phase.wrapping_add(STEP);
        left -= 1;
    }
    TONE_PHASE.store(phase, Ordering::Relaxed);
    TONE_FRAMES.store(left, Ordering::Relaxed);
}

/// `tick` is needed every few ms: a program has a stream open, or something
/// else plays. Silence is mixed 80 ms ahead, so without them the BSP's
/// longest rest (arch/rest.rs) is soon enough.
pub fn needs_tick() -> bool {
    BLUETOOTH.load(Ordering::Relaxed)
        || TONE_FRAMES.load(Ordering::Relaxed) != 0
        || STREAMS.try_lock().is_none_or(|s| !s.is_empty())
}

/// From the timer interrupt: top the ring up every 4 ms or so.
pub fn tick(now_ms: u64) {
    let last = LAST_MIX_MS.load(Ordering::Relaxed);
    if now_ms.wrapping_sub(last) < 4 {
        return;
    }
    if LAST_MIX_MS.compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    if let Some(mut list) = DEVICES.try_lock() {
        let active = ACTIVE.load(Ordering::Relaxed);
        for h in list.iter_mut().filter(|h| h.up) {
            h.mix(h.base == active);
        }
    }
}

// =====================================================================
// -----| the driver |-----
// =====================================================================

/// Intel HD Audio controllers (class 04:03). Bound by `hal::bind`.
pub const DRIVER: crate::hal::Driver = crate::hal::Driver {
    name: "hda",
    class: crate::hal::DeviceClass::Multimedia,
    matches: |dev| dev.class == 0x04 && dev.subclass == 0x03 && (!is_gpu_audio(dev) || GPU_DISPLAY.load(Ordering::Relaxed) != 0),
    probe,
    remove: None,
    suspend: Some(suspend),
    resume: Some(resume),
};

/// A graphics card's own sound function (HDMI/DisplayPort audio): another
/// function of a PCI device whose function 0 is a display controller, as on
/// NVIDIA and AMD cards. Its codec has only digital outputs to the monitor.
fn is_gpu_audio(dev: &PciDevice) -> bool {
    crate::hal::pci::find(|d| d.bus == dev.bus && d.device == dev.device && d.function == 0 && d.class == 0x03)
        .first()
        .is_some()
}

/// Whether a Windows display driver runs a graphics card: 0 no, 1 since just
/// now (`poll` sets up the cards' sound), 2 yes.
static GPU_DISPLAY: AtomicU8 = AtomicU8::new(0);

/// A Windows display driver has set its mode (nt/dxgk): the card's sound can
/// be set up. Done from the GUI loop, a moment later.
pub fn gpu_display_started() {
    GPU_DISPLAY.store(1, Ordering::Relaxed);
}

/// The display driver is about to stop: the card's sound stops first.
pub fn gpu_display_stopping() {
    if GPU_DISPLAY.swap(0, Ordering::Relaxed) == 0 {
        return;
    }
    without_interrupts(|| {
        let mut list = DEVICES.lock();
        for h in list.iter_mut().filter(|h| h.gpu && h.up) {
            h.w8(h.sd + SD_CTL, 0x00);
            h.up = false;
            h.outputs.clear();
        }
        route_all(&mut list);
    });
    // Offered again (also one that failed) when a display driver next starts.
    for d in crate::hal::devices() {
        if d.driver == Some(DRIVER.name) && is_gpu_audio(&d.pci) {
            crate::hal::release(d.id, None);
        }
    }
}

fn map_mmio(phys: u64, bytes: u64) {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
    use x86_64::{PhysAddr, VirtAddr};
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_CACHE;
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut fa = crate::mm::memory::GlobalFrameAllocator;
    let mut a = phys & !0xFFF;
    while a < phys + bytes {
        let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(a));
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(a));
        if let Ok(tlb) = unsafe { mapper.map_to(page, frame, flags, &mut fa) } {
            tlb.flush();
        }
        a += 4096;
    }
}

fn probe(dev: &PciDevice) -> Result<(), alloc::string::String> {
    use alloc::string::String;
    let gpu = is_gpu_audio(dev);
    let base = dev.bar(0).mem_base().ok_or_else(|| String::from("no BAR0"))?;
    if gpu {
        let a = dev.address();
        // It slept in D3hot, which may have cleared its BAR.
        if a.read_u32(0x10) & !0xF != base as u32 & !0xF {
            crate::serial_println!("[AUDIO] BAR0 was {:#x}: set to {:#x} again", a.read_u32(0x10), base);
            let flags = a.read_u32(0x10) & 0xF;
            a.write_u32(0x10, base as u32 & !0xF | flags);
            if flags & 0x6 == 0x4 {
                a.write_u32(0x14, (base >> 32) as u32);
            }
        }
        if dev.vendor_id == 0x10DE {
            // NVIDIA: its DMA snoops the CPU's caches (streams in and out,
            // and the rest).
            a.write_u8(0x4C, a.read_u8(0x4C) | 1);
            a.write_u8(0x4D, a.read_u8(0x4D) | 1);
            a.write_u8(0x4E, a.read_u8(0x4E) | 0x0F);
        }
    }
    dev.enable_for_driver();
    map_mmio(base, 0x4000);

    // CORB (1 KiB), RIRB (2 KiB), BDL (256 B) in one page; the ring apart.
    // A card's sound set up again keeps the memory it had.
    let old = without_interrupts(|| {
        let mut list = DEVICES.lock();
        let i = list.iter().position(|h| h.base == base);
        i.map(|i| list.swap_remove(i))
    });
    let (ctl_phys, ctl_ptr, ring_phys, ring_ptr) = match old {
        Some(h) => (h.ctl_phys, h.corb as *mut u8, h.ring_phys, h.ring as *mut u8),
        None => {
            let ctl = crate::mm::memory::DmaRegion::new(4096).ok_or_else(|| String::from("no DMA memory"))?;
            let ring = crate::mm::memory::DmaRegion::new(RING_BYTES).ok_or_else(|| String::from("no DMA memory"))?;
            let (c, r) = (ctl.leak(), ring.leak());
            (c.0, c.1, r.0, r.1)
        }
    };

    let mut h = Hda {
        base,
        gpu,
        up: true,
        unanswered: 0,
        outputs: Vec::new(),
        sd: 0,
        corb: ctl_ptr as *mut u32,
        rirb: unsafe { ctl_ptr.add(1024) } as *mut u64,
        corb_wp: 0,
        rirb_rp: 0,
        codec: 0,
        ring: ring_ptr as *mut i16,
        write_pos: 0,
        ctl_phys,
        ring_phys,
        acc: vec![0i32; CHUNK_FRAMES * 2].into_boxed_slice(),
    };
    let (iss, oss) = bring_up(&mut h)?;
    crate::serial_println!(
        "[AUDIO] HD Audio at {:#x}: {} in / {} out streams, playing 48 kHz 16-bit stereo",
        base, iss, oss
    );
    without_interrupts(|| {
        let mut list = DEVICES.lock();
        // Onboard sound first in the list of outputs, then cards'.
        let at = if gpu { list.len() } else { list.iter().position(|h| h.gpu).unwrap_or(list.len()) };
        list.insert(at, h);
        for h in list.iter_mut().filter(|h| h.up) {
            h.sense();
        }
        route_all(&mut list);
    });
    Ok(())
}

/// Before S3: the output stream stopped (no DMA while powered off).
fn suspend(dev: &PciDevice) {
    let base = dev.bar(0).mem_base();
    without_interrupts(|| {
        if let Some(h) = DEVICES.lock().iter_mut().find(|h| h.up && Some(h.base) == base) {
            let sd = h.sd;
            h.w8(sd + SD_CTL, 0x00);
        }
    });
}

/// After S3: controller, codec and stream set up again, on the same memory.
fn resume(dev: &PciDevice) -> Result<(), alloc::string::String> {
    let base = dev.bar(0).mem_base();
    without_interrupts(|| {
        let mut list = DEVICES.lock();
        let h = list.iter_mut().find(|h| Some(h.base) == base).ok_or_else(|| alloc::string::String::from("not set up"))?;
        h.corb_wp = 0;
        h.rirb_rp = 0;
        h.write_pos = 0;
        // The codec forgot its pins: found and set up again by `bring_up`
        // (all on), then routed as chosen (headphones, speakers).
        h.outputs.clear();
        h.unanswered = 0;
        let r = bring_up(h);
        h.up = r.is_ok();
        if h.up {
            h.sense();
        }
        route_all(&mut list);
        r.map(|_| ())
    })
}

/// Reset the controller, set up its command rings, the first codec with an
/// output and the output stream, and start it. The input and output stream
/// counts.
fn bring_up(h: &mut Hda) -> Result<(u16, u16), alloc::string::String> {
    use alloc::string::String;
    let (ctl_phys, ring_phys) = (h.ctl_phys, h.ring_phys);
    let ctl_ptr = h.corb as *mut u8;
    let corb_phys = ctl_phys;
    let rirb_phys = ctl_phys + 1024;
    let bdl_phys = ctl_phys + 3072;

    // Reset the controller.
    h.w32(GCTL, h.r32(GCTL) & !1);
    crate::arch::time::spin_until(100_000, || h.r32(GCTL) & 1 == 0);
    h.w32(GCTL, h.r32(GCTL) | 1);
    if !crate::arch::time::spin_until(100_000, || h.r32(GCTL) & 1 == 1) {
        return Err(String::from("controller stays in reset"));
    }
    crate::arch::time::delay_ms(2); // codecs announce themselves within 521 us
    if h.gpu {
        // A card's may take longer after its display driver's start.
        crate::arch::time::spin_until(100_000, || h.r16(STATESTS) != 0);
        crate::arch::time::delay_ms(1);
    }
    let codecs = h.r16(STATESTS);
    if codecs == 0 {
        return Err(String::from("no codec"));
    }
    let gcap = h.r16(GCAP);
    let (iss, oss) = ((gcap >> 8) & 0xF, (gcap >> 12) & 0xF);
    if oss == 0 {
        return Err(String::from("no output streams"));
    }
    h.sd = 0x80 + 0x20 * iss as u64;

    // Command rings: 256 entries each.
    h.w8(CORBCTL, 0);
    h.w8(RIRBCTL, 0);
    crate::arch::time::spin_until(10_000, || h.r8(CORBCTL) & 2 == 0 && h.r8(RIRBCTL) & 2 == 0);
    // 256 entries; the size registers are read-only where that's the only size.
    if h.r8(CORBSIZE) & 0xF0 != 0x40 {
        h.w8(CORBSIZE, 0x02);
    }
    h.w32(CORBLBASE, corb_phys as u32);
    h.w32(CORBUBASE, (corb_phys >> 32) as u32);
    h.w16(CORBRP, 0x8000);
    crate::arch::time::spin_until(1_000, || h.r16(CORBRP) & 0x8000 != 0);
    h.w16(CORBRP, 0);
    crate::arch::time::spin_until(1_000, || h.r16(CORBRP) & 0x8000 == 0);
    h.w16(CORBWP, 0);
    if h.r8(RIRBSIZE) & 0xF0 != 0x40 {
        h.w8(RIRBSIZE, 0x02);
    }
    h.w32(RIRBLBASE, rirb_phys as u32);
    h.w32(RIRBUBASE, (rirb_phys >> 32) as u32);
    h.w16(RIRBWP, 0x8000);
    h.w16(RINTCNT, 0xFF);
    h.w32(DPLBASE, 0);
    h.w32(DPUBASE, 0);
    h.w8(CORBCTL, 0x02);
    // With the response interrupt on (bit 0), which INTCTL keeps from the CPU:
    // without it QEMU's controller never raises the flag `cmd` clears after
    // each answer, and stops for good after RINTCNT answers.
    h.w8(RIRBCTL, 0x03);

    // The first codec with an output.
    let mut found = false;
    for c in 0..15u32 {
        if codecs & (1 << c) == 0 {
            continue;
        }
        h.codec = c;
        let vendor = h.param(0, 0x00);
        crate::serial_println!("[AUDIO] codec {}: vendor {:#010x}", c, vendor);
        if h.set_up_codec() {
            found = true;
            break;
        }
    }
    if !found {
        return Err(String::from("no codec with an output"));
    }

    // The output stream: reset, then the ring as four buffers.
    let sd = h.sd;
    h.w8(sd + SD_CTL, 0x01);
    crate::arch::time::spin_until(10_000, || h.r8(sd + SD_CTL) & 1 == 1);
    h.w8(sd + SD_CTL, 0x00);
    crate::arch::time::spin_until(10_000, || h.r8(sd + SD_CTL) & 1 == 0);
    let bdl = unsafe { ctl_ptr.add(3072) } as *mut u32;
    let part = RING_BYTES / BDL_ENTRIES;
    for i in 0..BDL_ENTRIES {
        let a = ring_phys + (i * part) as u64;
        unsafe {
            core::ptr::write_volatile(bdl.add(i * 4), a as u32);
            core::ptr::write_volatile(bdl.add(i * 4 + 1), (a >> 32) as u32);
            core::ptr::write_volatile(bdl.add(i * 4 + 2), part as u32);
            core::ptr::write_volatile(bdl.add(i * 4 + 3), 0);
        }
    }
    h.w32(sd + SD_CBL, RING_BYTES as u32);
    h.w16(sd + SD_LVI, (BDL_ENTRIES - 1) as u16);
    h.w16(sd + SD_FMT, STREAM_FORMAT);
    h.w32(sd + SD_BDPL, bdl_phys as u32);
    h.w32(sd + SD_BDPU, (bdl_phys >> 32) as u32);
    h.w8(sd + SD_STS, 0x1C);
    h.w8(sd + 0x02, (STREAM_TAG << 4) as u8);
    h.mix(false); // silence ahead before it starts
    h.w8(sd + SD_CTL, 0x02); // run
    Ok((iss, oss))
}

// =====================================================================
// -----| outputs: which pins sound goes to |-----
// =====================================================================
//
// Automatic, as Windows does it: headphones when a pair is plugged in (the
// speakers go quiet), otherwise every other output of the onboard sound (a
// monitor's HDMI only if there's no onboard sound). Or one output, chosen
// (`set_output`), by its name: a monitor that comes back is used again, and
// until then it's as automatic. Jacks that sense a plug are asked twice a second, from
// the GUI loop (`poll`): codec commands wait for their answers, which the
// timer interrupt mustn't.

const AUTOMATIC: &str = "Automatic";

/// The chosen output's name; None for automatic.
static CHOICE: Mutex<Option<alloc::string::String>> = Mutex::new(None);

impl Hda {
    /// Ask the jacks that can tell whether something is plugged in.
    fn sense(&mut self) -> bool {
        let mut changed = false;
        for i in 0..self.outputs.len() {
            if !self.outputs[i].senses {
                continue;
            }
            let nid = self.outputs[i].nid;
            if self.outputs[i].kind == OutKind::Hdmi {
                changed |= self.sense_hdmi(i);
                continue;
            }
            let plugged = self.verb(nid, 0xF09, 0) & (1 << 31) != 0;
            if plugged != self.outputs[i].plugged {
                self.outputs[i].plugged = plugged;
                changed = true;
            }
        }
        changed
    }

    /// An HDMI pin: whether a monitor that takes sound is there, by what the
    /// display driver told the codec (the ELD).
    fn sense_hdmi(&mut self, i: usize) -> bool {
        let nid = self.outputs[i].nid;
        let Some(s) = self.cmd((self.codec << 28) | (nid << 20) | (0xF09 << 8)) else { return false };
        let s = s & (3 << 30);
        if s == self.outputs[i].sensed {
            return false;
        }
        let (monitor, valid) = (s & (1 << 31) != 0, s & (1 << 30) != 0);
        let eld = if monitor && valid { self.read_eld(nid) } else { Vec::new() };
        let at = |i: usize| eld.get(i).copied().unwrap_or(0);
        // Baseline block: the name's length (byte 4), the connection type
        // (byte 5, bits 2-3) and how many formats it takes (bits 4-7), the
        // name (from byte 20).
        let (len, dp, formats) = ((at(4) & 0x1F) as usize, (at(5) >> 2) & 3 == 1, at(5) >> 4);
        let monitor_name: alloc::string::String =
            eld.iter().skip(20).take(len).take_while(|&&c| c != 0).map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect();
        crate::serial_println!("[AUDIO] pin {}: monitor {}, ELD {} ({} bytes): \"{}\", {} format(s), {}",
            nid, monitor, valid, eld.len(), monitor_name.trim(), formats, if dp { "DisplayPort" } else { "HDMI" });
        let kind = if dp { "DisplayPort" } else { "HDMI" };
        let o = &mut self.outputs[i];
        o.sensed = s;
        o.dp = dp;
        // A monitor whose ELD hasn't come is offered too: it may take sound.
        o.plugged = monitor && (!valid || formats > 0);
        o.name = match monitor_name.trim() {
            "" => alloc::string::String::from(kind),
            n => alloc::format!("{} ({})", kind, n),
        };
        // Set up again for this monitor when it's next routed to.
        if o.on {
            o.on = false;
            self.verb(nid, 0x707, 0);
        }
        true
    }

    /// The monitor's EDID-Like Data on pin `nid`.
    fn read_eld(&mut self, nid: u32) -> Vec<u8> {
        // The buffer's size (0 on some cards: 128).
        let size = match self.verb(nid, 0xF2E, 0x08) & 0xFF {
            0 => 128,
            n => n,
        };
        let mut eld = Vec::new();
        for i in 0..size {
            let b = self.verb(nid, 0xF2F, i);
            if b & (1 << 31) == 0 {
                break; // not valid (any more)
            }
            eld.push(b as u8);
        }
        eld
    }

    /// Two channels of PCM to the monitor on HDMI output `i`: the
    /// converter's channels, their places, and the audio infoframe.
    fn start_hdmi(&mut self, i: usize) {
        let (nid, dac, dp) = (self.outputs[i].nid, self.outputs[i].dac, self.outputs[i].dp);
        self.verb(nid, 0x705, 0); // D0
        self.verb(dac, 0x705, 0);
        self.verb(dac, 0x72D, 1); // channels - 1
        for slot in 0..8 {
            let channel = if slot < 2 { slot } else { 0xF };
            self.verb(nid, 0x734, channel << 4 | slot);
        }
        // CEA-861 audio infoframe: 2 channels, the rest as the stream says.
        let mut frame = [0u8; 14];
        if dp {
            frame[..4].copy_from_slice(&[0x84, 0x1B, 0x11 << 2, 1]);
        } else {
            frame[..3].copy_from_slice(&[0x84, 0x01, 0x0A]);
            frame[4] = 1;
            frame[3] = frame.iter().fold(0u8, |a, &b| a.wrapping_sub(b));
        }
        self.verb(nid, 0x730, 0);
        self.verb(nid, 0x732, 0x00); // not sent while it changes
        self.verb(nid, 0x730, 0);
        for b in frame {
            self.verb(nid, 0x731, b as u32);
        }
        self.verb(nid, 0x730, 0);
        self.verb(nid, 0x732, 0xC0); // sent with every frame
    }

    /// Turn each output on or off: as the choice (an output's name, or None
    /// for automatic) says on the device sound goes to, else off.
    fn route(&mut self, active: bool, choice: Option<&str>) {
        let headphones_in = self.outputs.iter().any(|o| o.kind == OutKind::Headphones && o.senses && o.plugged);
        for i in 0..self.outputs.len() {
            let o = &self.outputs[i];
            let on = active && o.there() && match choice {
                None if headphones_in => o.kind == OutKind::Headphones && o.plugged,
                None => o.kind != OutKind::Headphones || !o.senses,
                Some(n) => o.name == n,
            };
            if on != o.on {
                let (nid, ctl) = (o.nid, o.ctl);
                if on && o.kind == OutKind::Hdmi {
                    self.start_hdmi(i);
                }
                self.verb(nid, 0x707, if on { 0x40 | ctl } else { 0 });
                self.outputs[i].on = on;
                crate::serial_println!("[AUDIO] {} {}", self.outputs[i].name, if on { "on" } else { "off" });
            }
        }
    }
}

/// Decide which device sound goes to, and turn every output on or off.
fn route_all(list: &mut Vec<Hda>) {
    name_outputs(list);
    let choice = CHOICE.lock().clone();
    let has = |h: &Hda, n: &str| h.up && h.outputs.iter().any(|o| o.there() && o.name == n);
    let chosen = choice.as_deref().and_then(|n| list.iter().find(|h| has(h, n)));
    let usable = |h: &&Hda| h.up && h.outputs.iter().any(|o| o.there());
    let to = chosen
        .or_else(|| list.iter().find(|h| !h.gpu && usable(h)))
        .or_else(|| list.iter().find(usable));
    let (base, choice) = (to.map_or(0, |h| h.base), if chosen.is_some() { choice.as_deref() } else { None });
    ACTIVE.store(base, Ordering::Relaxed);
    PRESENT.store(base != 0, Ordering::Relaxed);
    for h in list.iter_mut().filter(|h| h.up) {
        h.route(h.base == base, choice);
    }
}

/// Give outputs with the same name a number each, so a name says which.
fn name_outputs(list: &mut Vec<Hda>) {
    let mut seen: Vec<alloc::string::String> = Vec::new();
    for o in list.iter_mut().filter(|h| h.up).flat_map(|h| h.outputs.iter_mut()).filter(|o| o.there()) {
        if seen.contains(&o.name) {
            let n = (2..).find(|n| !seen.contains(&alloc::format!("{} {}", o.name, n))).unwrap_or(2);
            o.name = alloc::format!("{} {}", o.name, n);
        }
        seen.push(o.name.clone());
    }
}

/// The outputs that can be chosen: (name, sound goes there now).
pub fn outputs() -> Vec<(alloc::string::String, bool)> {
    without_interrupts(|| {
        DEVICES.lock().iter().filter(|h| h.up).flat_map(|h| h.outputs.iter()).filter(|o| o.there()).map(|o| (o.name.clone(), o.on)).collect()
    })
}

fn choice() -> Option<alloc::string::String> {
    without_interrupts(|| CHOICE.lock().clone())
}

/// What the cards' HDMI sound is doing, for the log.
pub fn log_hdmi() {
    let lines: Vec<alloc::string::String> = without_interrupts(|| {
        let mut out = Vec::new();
        for h in DEVICES.lock().iter_mut().filter(|h| h.gpu) {
            let (a, wall) = (h.r32(h.sd + SD_LPIB), crate::arch::interrupts::TICKS.load(Ordering::Relaxed));
            out.push(alloc::format!("[AUDIO] card's sound at {:#x}: up {}, control {:#x}, status {:#x}, position {} at {} ms, sound goes there {}",
                h.base, h.up, h.r8(h.sd + SD_CTL), h.r8(h.sd + SD_STS), a, wall, ACTIVE.load(Ordering::Relaxed) == h.base));
            for i in 0..h.outputs.len() {
                let (nid, dac, on) = (h.outputs[i].nid, h.outputs[i].dac, h.outputs[i].on);
                let (sense, ctl, power) = (h.verb(nid, 0xF09, 0), h.verb(nid, 0xF07, 0), h.verb(nid, 0xF05, 0));
                let (fmt, tag, digital, channels) = (h.verb4(dac, 0xA, 0), h.verb(dac, 0xF06, 0), h.verb(dac, 0xF0D, 0), h.verb(dac, 0xF2D, 0));
                let (amp, sent) = (h.verb4(nid, 0xB, 0xA000), h.verb(nid, 0xF32, 0));
                out.push(alloc::format!("[AUDIO]   pin {} \"{}\" on {}: sense {:#x}, control {:#x}, power {:#x}, amplifier {:#x}, infoframe {:#x}; converter {}: format {:#x}, stream {:#x}, digital {:#x}, channels {}",
                    nid, h.outputs[i].name, on, sense, ctl, power, amp, sent, dac, fmt, tag, digital, channels + 1));
            }
        }
        out
    });
    for l in lines {
        crate::serial_println!("{}", l);
    }
}

/// Is a card's sound set up?
pub fn hdmi_present() -> bool {
    without_interrupts(|| DEVICES.lock().iter().any(|h| h.gpu && h.up))
}

/// 0 for automatic, or 1 + the output's index.
pub fn output_choice() -> usize {
    let Some(name) = choice() else { return 0 };
    outputs().iter().position(|o| o.0 == name).map_or(0, |i| i + 1)
}

/// The choice's name.
pub fn output_choice_name() -> alloc::string::String {
    match output_choice() {
        0 => alloc::string::String::from(AUTOMATIC),
        n => outputs().get(n - 1).map(|o| o.0.clone()).unwrap_or_else(|| alloc::string::String::from(AUTOMATIC)),
    }
}

fn choose(name: Option<alloc::string::String>) {
    without_interrupts(|| {
        *CHOICE.lock() = name;
        route_all(&mut DEVICES.lock());
    });
}

/// Choose: 0 automatic, n the output n - 1 (past the last: automatic).
pub fn set_output(n: usize) {
    choose(if n == 0 { None } else { outputs().get(n - 1).map(|o| o.0.clone()) });
    note_change();
}

// =====================================================================
// -----| keeping the settings |-----
// =====================================================================

const CFG: &str = "/etc/sound.cfg";
/// The volume, mute and output last kept, and when they last changed.
static SAVED: Mutex<Option<(u8, bool, alloc::string::String)>> = Mutex::new(None);
static CHANGED_MS: AtomicU64 = AtomicU64::new(0);

fn note_change() {
    CHANGED_MS.store(crate::arch::interrupts::TICKS.load(Ordering::Relaxed), Ordering::Relaxed);
}

/// The choice as it's kept, whether or not that output is there now.
fn kept_choice() -> alloc::string::String {
    choice().unwrap_or_else(|| alloc::string::String::from(AUTOMATIC))
}

/// After the disks mount: the volume, mute and output kept.
pub fn load_settings() {
    let mut out_name = None;
    if let Some(text) = crate::fs::vfs::VFS.read_file(CFG).ok().and_then(|b| alloc::string::String::from_utf8(b).ok()) {
        let mut lines = text.lines();
        if lines.next() == Some("VSN1") {
            for line in lines {
                match line.split_once('=') {
                    Some(("volume", v)) => {
                        if let Ok(v) = v.parse::<u8>() {
                            set_volume(v);
                        }
                    }
                    Some(("muted", v)) => set_muted(v == "1"),
                    Some(("output", v)) if v != AUTOMATIC => out_name = Some(alloc::string::String::from(v)),
                    _ => {}
                }
            }
        }
    }
    // The output by its name (a monitor's may come later).
    choose(out_name);
    *SAVED.lock() = Some((get_volume(), muted(), kept_choice()));
}

/// From the GUI loop: the jacks twice a second (headphones plugged in or
/// out), and the settings kept a second after they last changed.
pub fn poll(now_ms: u64) {
    static LAST_SENSE: AtomicU64 = AtomicU64::new(0);
    // A display driver has started: its card's sound.
    if GPU_DISPLAY.compare_exchange(1, 2, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        crate::hal::bind(crate::hal::DeviceClass::Multimedia);
    }
    if now_ms.wrapping_sub(LAST_SENSE.load(Ordering::Relaxed)) >= 500 {
        LAST_SENSE.store(now_ms, Ordering::Relaxed);
        without_interrupts(|| {
            let mut list = DEVICES.lock();
            let mut changed = false;
            for h in list.iter_mut().filter(|h| h.up) {
                changed |= h.sense();
            }
            if changed {
                route_all(&mut list);
            }
        });
    }
    let now = (get_volume(), muted(), kept_choice());
    let mut saved = SAVED.lock();
    let Some(was) = saved.as_ref() else { return };
    if *was == now {
        return;
    }
    if now_ms.wrapping_sub(CHANGED_MS.load(Ordering::Relaxed)) < 1000 && CHANGED_MS.load(Ordering::Relaxed) != 0 {
        return;
    }
    let text = alloc::format!("VSN1\nvolume={}\nmuted={}\noutput={}\n", now.0, now.1 as u8, now.2);
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    if crate::fs::vfs::VFS.write_file(CFG, text.as_bytes()).is_ok() {
        *saved = Some(now);
    }
}

/// For the SOUND shell command: device state and what's playing.
pub fn describe() -> alloc::string::String {
    use alloc::format;
    if !present() {
        return alloc::string::String::from("no sound device");
    }
    let lpib = without_interrupts(|| {
        let active = ACTIVE.load(Ordering::Relaxed);
        DEVICES.lock().iter().find(|h| h.up && h.base == active).map(|h| h.r32(h.sd + SD_LPIB)).unwrap_or(0)
    });
    let n = without_interrupts(|| STREAMS.lock().len());
    let on: Vec<alloc::string::String> = outputs().into_iter().filter(|o| o.1).map(|o| o.0).collect();
    format!("HD Audio, volume {}%{}, output {} (now: {}), {} stream(s), position {}",
        get_volume(), if muted() { " (muted)" } else { "" }, output_choice_name(),
        if on.is_empty() { alloc::string::String::from("none") } else { on.join(", ") }, n, lpib)
}
