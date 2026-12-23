//! The kernel's audio decoders (src/userland/audio) on the host: decode a
//! file for run.py to compare with ffmpeg, and feed them damaged files.
//!
//!   audiotest info FILE              what it is, its tags
//!   audiotest decode FILE OUT        its samples, i32 at 24 bits, raw
//!   audiotest render FILE OUT        what the player gives the mixer:
//!                                    48 kHz stereo i16, raw
//!   audiotest seek FILE              seeking gives the same samples as
//!                                    decoding from the start
//!   audiotest fuzz SEED COUNT FILE.. COUNT damaged copies of each file; a
//!                                    panic, or one that never ends, fails
//!
//! Run it from outside the repository (as tools/mkimage is), whose
//! .cargo/config.toml is for the kernel's target; tools/audiotest/run.py does
//! all of it.

extern crate alloc;

#[path = "../../../src/userland/audio/mod.rs"]
mod audio;

use audio::{Decoder, Source};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The most memory in use at once, to see that a file can't take it all.
struct Counting;
static IN_USE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);

unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let now = IN_USE.fetch_add(l.size() as u64, Ordering::Relaxed) + l.size() as u64;
        PEAK.fetch_max(now, Ordering::Relaxed);
        unsafe { std::alloc::System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        IN_USE.fetch_sub(l.size() as u64, Ordering::Relaxed);
        unsafe { std::alloc::System.dealloc(p, l) }
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

struct Bytes(std::sync::Arc<Vec<u8>>);

impl Source for Bytes {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> audio::Result<usize> {
        let from = (pos as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - from);
        buf[..n].copy_from_slice(&self.0[from..from + n]);
        // (The kernel's can fail; this one says so for a place past any file.)
        if pos > 1 << 60 { Err(audio::Error::Read) } else { Ok(n) }
    }
}

fn open(data: &std::sync::Arc<Vec<u8>>) -> audio::Result<(Box<dyn Decoder>, audio::tags::Tags)> {
    audio::open(Box::new(Bytes(data.clone())))
}

fn fail(why: String) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}

fn load(path: &str) -> std::sync::Arc<Vec<u8>> {
    std::fs::read(path).unwrap_or_else(|e| fail(format!("{path}: {e}"))).into()
}

fn all(d: &mut dyn Decoder) -> Vec<i32> {
    let (mut out, mut part) = (Vec::new(), Vec::new());
    while d.decode(&mut part).unwrap_or_else(|e| fail(format!("decode: {}", e.text()))) {
        out.extend_from_slice(&part);
    }
    out
}

fn write(path: &str, bytes: impl Iterator<Item = u8>) {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).expect("create"));
    for b in bytes {
        f.write_all(&[b]).expect("write");
    }
}

fn describe(d: &dyn Decoder, t: &audio::tags::Tags) {
    let f = d.format();
    println!("{} rate={} channels={} bits={} frames={:?}", f.kind, f.rate, f.channels, f.bits, f.frames);
    println!("title={:?} artist={:?} album={:?} cover={}", t.title, t.artist, t.album, t.cover.len());
}

/// xorshift64*.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Ogg pages and FLAC frames carry CRCs that turn most damage away before
/// the code under them sees it: put the Ogg ones right again.
fn fix_ogg(b: &mut [u8]) {
    let table = audio::bits::crc_table(32, 0x04C1_1DB7);
    let mut at = 0;
    while at + 27 <= b.len() {
        if &b[at..at + 4] != b"OggS" {
            at += 1;
            continue;
        }
        let head = 27 + b[at + 26] as usize;
        let Some(size) = b.get(at + 27..at + head).map(|t| head + t.iter().map(|&l| l as usize).sum::<usize>()) else { return };
        if at + size > b.len() {
            return;
        }
        b[at + 22..at + 26].fill(0);
        let c = audio::bits::crc(&table, 0, &b[at..at + size]);
        b[at + 22..at + 26].copy_from_slice(&c.to_le_bytes());
        at += size;
    }
}

fn damage(rng: &mut Rng, data: &[u8]) -> Vec<u8> {
    let mut b = data.to_vec();
    // Half of it near the start, where the headers are.
    let near = |rng: &mut Rng, len: usize| if rng.below(2) == 0 { rng.below(len.min(6000)) } else { rng.below(len) };
    for _ in 0..1 + rng.below(12) {
        if b.is_empty() {
            break;
        }
        let at = near(rng, b.len());
        let n = rng.below(64).min(b.len() - at);
        match rng.below(8) {
            0..=2 => b[at] ^= 1 << rng.below(8),
            3 => b[at] = [0, 0xFF, 0x7F, 0x80][rng.below(4)],
            4 => b[at..at + n].iter_mut().for_each(|v| *v = rng.next() as u8),
            5 => drop(b.drain(at..at + n)),
            6 => {
                let from = rng.below(b.len());
                let copy: Vec<u8> = b[from..].iter().take(n).copied().collect();
                b.splice(at..at, copy);
            }
            _ => {
                if rng.below(4) == 0 {
                    b.truncate(near(rng, b.len()));
                } else {
                    b[at..at + n].fill(0xFF);
                }
            }
        }
    }
    if data.starts_with(b"OggS") && rng.below(8) != 0 {
        fix_ogg(&mut b);
    }
    b
}

/// Everything the player does with a file. How long it took at most between
/// two times the kernel's thread would let others run.
fn play(rng: &mut Rng, data: Vec<u8>) -> (bool, Duration) {
    let data = std::sync::Arc::new(data);
    let mut worst = Duration::ZERO;
    let t = Instant::now();
    let r = open(&data);
    worst = worst.max(t.elapsed());
    let Ok((mut d, tags)) = r else { return (false, worst) };
    // The cover, as gui::ui::decode_jpeg_within and decode_png_within do.
    cover(&tags.cover);
    let f = d.format();
    let mut res = audio::resample::Resampler::new(if rng.below(16) == 0 { f.rate } else { audio::resample::OUT_RATE }, None);
    let (mut part, mut st, mut out) = (Vec::new(), Vec::new(), Vec::new());
    // A file may say it goes on for ever, but each step must come from more
    // of it: far more of them than it has bytes is a loop.
    let mut left = 20_000 + data.len();
    for round in 0..4 {
        if round > 0 {
            let to = match rng.below(4) {
                0 => rng.next(),
                1 => 0,
                _ => rng.next() % f.frames.unwrap_or(1 << 20).max(1),
            };
            let t = Instant::now();
            if d.seek(to).is_err() {
                break;
            }
            worst = worst.max(t.elapsed());
            res.reset();
        }
        for _ in 0..if round == 0 { usize::MAX } else { 20 } {
            left = left.checked_sub(1).unwrap_or_else(|| panic!("it never ends"));
            let t = Instant::now();
            let more = d.decode(&mut part);
            worst = worst.max(t.elapsed());
            let _ = d.position();
            if !matches!(more, Ok(true)) {
                break;
            }
            assert!(part.len() % f.channels == 0);
            st.clear();
            out.clear();
            audio::to_stereo(&part, f.channels, f.order, &mut st);
            res.process(&st, &mut out);
        }
    }
    (true, worst)
}

fn cover(raw: &[u8]) {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    if raw.is_empty() {
        return;
    }
    const MAX: usize = 4 << 20;
    if raw.starts_with(&[0xFF, 0xD8]) {
        let mut d = zune_jpeg::JpegDecoder::new(ZCursor::new(raw));
        if d.decode_headers().is_ok() && d.dimensions().is_some_and(|(w, h)| w.saturating_mul(h) <= MAX) {
            let _ = d.decode();
        }
    } else {
        let mut d = zune_png::PngDecoder::new(zune_png::zune_core::bytestream::ZCursor::new(raw));
        if d.decode_headers().is_ok() && d.dimensions().is_some_and(|(w, h)| w.saturating_mul(h) <= MAX) {
            let _ = d.decode_raw();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(|s| s.as_str()).unwrap_or_else(|| fail("see the top of src/main.rs".into()));
    match arg(0) {
        "info" => match open(&load(arg(1))) {
            Ok((d, t)) => describe(&*d, &t),
            Err(e) => fail(e.text().into()),
        },
        "decode" => {
            let (mut d, t) = open(&load(arg(1))).unwrap_or_else(|e| fail(e.text().into()));
            describe(&*d, &t);
            let v = all(&mut *d);
            write(arg(2), v.iter().flat_map(|s| s.to_le_bytes()));
        }
        "render" => {
            let (mut d, _) = open(&load(arg(1))).unwrap_or_else(|e| fail(e.text().into()));
            let f = d.format();
            let mut st = Vec::new();
            audio::to_stereo(&all(&mut *d), f.channels, f.order, &mut st);
            let mut r = audio::resample::Resampler::new(f.rate, None);
            assert_eq!(r.rate(), f.rate);
            let mut out = Vec::new();
            r.process(&st, &mut out);
            r.finish(&mut out);
            write(arg(2), out.iter().flat_map(|&s| audio::to_i16(s).to_le_bytes()));
        }
        "seek" => {
            let data = load(arg(1));
            let (mut d, _) = open(&data).unwrap_or_else(|e| fail(e.text().into()));
            let f = d.format();
            let whole = all(&mut *d);
            let frames = whole.len() / f.channels;
            let mut rng = Rng(0x1234_5678_9ABC);
            let mut part = Vec::new();
            let places = [0, 1, frames - 1, frames / 2].into_iter().chain((0..60).map(|_| rng.below(frames))).collect::<Vec<_>>();
            for to in places {
                d.seek(to as u64).unwrap_or_else(|e| fail(e.text().into()));
                if d.position() != to as u64 {
                    fail(format!("seek to {to}: says it's at {}", d.position()));
                }
                let mut got = Vec::new();
                while got.len() < 6000 * f.channels && d.decode(&mut part).unwrap() {
                    got.extend_from_slice(&part);
                    if d.position() != (to + got.len() / f.channels) as u64 {
                        fail(format!("seek to {to}: at {} after {} frames", d.position(), got.len() / f.channels));
                    }
                }
                let want = &whole[to * f.channels..];
                if got.len() < want.len().min(6000 * f.channels) || got.iter().zip(want).any(|(a, b)| a != b) {
                    let at = got.iter().zip(want).position(|(a, b)| a != b);
                    fail(format!("seek to {to} of {frames}: differs at {at:?} (got {} samples)", got.len()));
                }
            }
            println!("seek ok: 64 places");
        }
        "fuzz" => {
            let mut rng = Rng(arg(1).parse::<u64>().unwrap_or(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let count: usize = arg(2).parse().unwrap_or(100);
            // The same as in the kernel: a thread's stack is 64 KiB (more
            // here for what std does at the start of one).
            let files: Vec<(String, std::sync::Arc<Vec<u8>>)> = args[3..].iter().map(|p| (p.clone(), load(p))).collect();
            let run = move || {
                let (mut opened, mut worst) = (0, Duration::ZERO);
                for (name, data) in &files {
                    for i in 0..count {
                        let b = damage(&mut rng, data);
                        // Left behind to look at if it panics.
                        LAST.with(|l| *l.borrow_mut() = (format!("{name} #{i}"), b.clone()));
                        let (ok, t) = if name.ends_with(".jpg") || name.ends_with(".png") {
                            // A cover by itself.
                            let t = Instant::now();
                            cover(&b);
                            (true, t.elapsed())
                        } else {
                            play(&mut rng, b)
                        };
                        opened += ok as usize;
                        worst = worst.max(t);
                    }
                }
                println!("fuzz ok: {} files, {opened} of them opened; longest step {} ms; peak memory {} KB",
                    count * files.len(), worst.as_millis(), PEAK.load(Ordering::Relaxed) / 1024);
            };
            std::panic::set_hook(Box::new(|info| {
                LAST.with(|l| {
                    let l = l.borrow();
                    let path = std::env::temp_dir().join("audiotest-crash");
                    let _ = std::fs::write(&path, &l.1);
                    eprintln!("PANIC on {} (saved as {}): {info}", l.0, path.display());
                });
            }));
            if std::thread::Builder::new().stack_size(96 * 1024).spawn(run).unwrap().join().is_err() {
                std::process::exit(1);
            }
        }
        _ => fail("see the top of src/main.rs".into()),
    }
}

thread_local! {
    static LAST: std::cell::RefCell<(String, Vec<u8>)> = const { std::cell::RefCell::new((String::new(), Vec::new())) };
}
