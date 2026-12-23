//! The kernel's PDF code (src/userland/pdf) on the host: draw pages for
//! run.py to compare with poppler's, and feed it damaged files.
//!
//!   pdftest render DPI OUT FILE [PASSWORD]   OUT-1.ppm, ... and what each
//!                                            page left out
//!   pdftest bands DPI FILE                   a page drawn in bands is the
//!                                            same as drawn whole
//!   pdftest text FILE [PASSWORD]             its text
//!   pdftest find FILE WORDS                  where WORDS are
//!   pdftest fuzz SEED SECONDS FILE...        damaged copies of the files,
//!                                            for that long; a panic fails
//!
//! Run it from outside the repository, whose .cargo/config.toml is for the
//! kernel's target; tools/pdftest/run.py does all of it.

extern crate alloc;

#[allow(dead_code)]
#[path = "../../../src/userland/pdf/mod.rs"]
mod pdf;

use pdf::{Document, Face, Limits, TrueType};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

/// Memory in use, and the most there was: a file can't take it all.
struct Counting;
static IN_USE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let now = IN_USE.fetch_add(l.size(), Ordering::Relaxed) + l.size();
        PEAK.fetch_max(now, Ordering::Relaxed);
        unsafe { std::alloc::System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        IN_USE.fetch_sub(l.size(), Ordering::Relaxed);
        unsafe { std::alloc::System.dealloc(p, l) }
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

/// The kernel's heap on a machine with 1 GB, and what it keeps free there
/// (pdf_viewer.rs).
const HEAP: usize = 128 << 20;
const RESERVE: usize = 24 << 20;
static HEAP_LIMIT: AtomicUsize = AtomicUsize::new(HEAP);

fn memory_check(bytes: usize) -> bool {
    IN_USE.load(Ordering::Relaxed).saturating_add(bytes).saturating_add(RESERVE) <= HEAP_LIMIT.load(Ordering::Relaxed)
}

/// When work last paused, and the longest between: the kernel's other
/// threads wait that long.
static LAST_PAUSE: AtomicU64 = AtomicU64::new(0);
static LONGEST: AtomicU64 = AtomicU64::new(0);

fn now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn pause() {
    let now = now_us();
    LONGEST.fetch_max(now - LAST_PAUSE.swap(now, Ordering::Relaxed), Ordering::Relaxed);
}

/// The fonts VEILOS lends, from storage/.
fn face(f: Face) -> Option<Arc<TrueType>> {
    static FACES: OnceLock<Vec<Option<Arc<TrueType>>>> = OnceLock::new();
    FACES
        .get_or_init(|| {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../storage/FONTS");
            FACE_FILES
                .iter()
                .map(|name| {
                    let data = std::fs::read(dir.join(name)).map_err(|e| eprintln!("{name}: {e}")).ok()?;
                    TrueType::parse(Arc::new(data)).ok().map(Arc::new)
                })
                .collect()
        })
        .get(f.0 as usize)?
        .clone()
}

include!("../../../src/userland/pdf/face_files.rs");

fn fail(why: String) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}

fn limits() -> Limits {
    Limits::for_heap(HEAP)
}

fn open(path: &str, password: Option<&String>) -> Document {
    let data = std::fs::read(path).unwrap_or_else(|e| fail(format!("{path}: {e}")));
    let password = password.map(|p| p.as_bytes()).unwrap_or(b"");
    Document::open(data, password, limits(), Arc::new(AtomicBool::new(false))).unwrap_or_else(|e| fail(format!("{path}: {}", e.describe())))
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

/// Numbers and words that break assumptions.
const NASTY: &[&str] = &[
    "0", "-1", "1", "65535", "65536", "2147483647", "-2147483648", "4294967295", "9223372036854775807", "99999999999999999999", "1e9", "0.0000001",
    "-0.5", "null", "true", "[]", "<<>>", "()", "<", ">>", "[", "/", "1 0 R", "2 0 R", "3 0 R", "4 0 R", "q", "Q", "BT", "obj", "endobj", "stream",
];

fn damage(rng: &mut Rng, data: &[u8]) -> Vec<u8> {
    let mut b = data.to_vec();
    for _ in 0..1 + rng.below(12) {
        if b.is_empty() {
            break;
        }
        let at = rng.below(b.len());
        let n = rng.below(64).min(b.len() - at);
        match rng.below(10) {
            0 | 1 => b[at] ^= 1 << rng.below(8),
            2 => b[at] = [0, 0xFF, 0x7F, 0x80][rng.below(4)],
            3 => b[at..at + n].iter_mut().for_each(|v| *v = rng.next() as u8),
            4 => drop(b.drain(at..at + n)),
            5 => {
                let from = rng.below(b.len());
                let copy: Vec<u8> = b[from..].iter().take(n).copied().collect();
                b.splice(at..at, copy);
            }
            6 if rng.below(8) == 0 => b.truncate(at),
            _ => {
                // The number at or after `at` becomes another.
                let Some(s) = b[at..].iter().position(|c| c.is_ascii_digit()).map(|i| at + i) else { continue };
                let e = b[s..].iter().position(|c| !c.is_ascii_digit() && *c != b'.').map_or(b.len(), |i| s + i);
                let new = NASTY[rng.below(NASTY.len())];
                b.splice(s..e, new.bytes());
            }
        }
    }
    b
}

/// A PDF with its streams uncompressed, so that damage reaches what's in
/// them, is what run.py gives this too.
fn try_all(rng: &mut Rng, data: Vec<u8>, cancel: &Arc<AtomicBool>) -> bool {
    let mut l = limits();
    // Less work than a real page may do, so that many are tried.
    l.open_work /= 20;
    l.page_work /= 100;
    let password: &[u8] = [&b""[..], b"user"][rng.below(2)];
    let Ok(doc) = Document::open(data, password, l, cancel.clone()) else { return false };
    let _ = doc.title();
    let n = doc.page_count();
    for i in 0..n.min(6) {
        let i = if n > 6 { rng.below(n) } else { i };
        let scale = [0.3, 1.0, 1.4, 4.0][rng.below(4)];
        let Ok(page) = doc.page(i) else { continue };
        let (_, h) = pdf::pixel_size(page.size(), scale);
        let y = rng.below(h as usize) as i32;
        let y = if rng.below(2) == 0 { 0 } else { y };
        let _ = pdf::render(&doc, i, scale, y, y + 700);
        if let Ok(t) = pdf::text(&doc, i) {
            let _ = t.find(&pdf::needle("the"));
            let len = t.chars.len();
            let (a, b) = (rng.below(len + 1), rng.below(len + 1));
            t.boxes(a.min(b), a.max(b));
            t.slice(a, b);
            if let Some(c) = t.caret(rng.below(600) as f32, rng.below(800) as f32) {
                t.word(c);
            }
        }
    }
    true
}

thread_local! {
    static LAST: std::cell::RefCell<(String, Vec<u8>)> = const { std::cell::RefCell::new((String::new(), Vec::new())) };
}

fn fuzz(seed: u64, seconds: u64, files: Vec<String>) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let files: Vec<(String, Vec<u8>)> = files.into_iter().map(|p| (p.clone(), std::fs::read(&p).unwrap_or_else(|e| fail(format!("{p}: {e}"))))).collect();
    let run = move || {
        // The lent fonts, read before memory is counted.
        for i in 0..FACE_FILES.len() {
            face(Face(i as u8));
        }
        HEAP_LIMIT.store(IN_USE.load(Ordering::Relaxed) + HEAP, Ordering::Relaxed);
        let base = IN_USE.load(Ordering::Relaxed);
        PEAK.store(base, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let (mut tried, mut opened, mut slowest) = (0u64, 0u64, (0u128, String::new()));
        while start.elapsed().as_secs() < seconds {
            let (name, data) = &files[rng.below(files.len())];
            let b = damage(&mut rng, data);
            // Left behind to look at if it panics.
            LAST.with(|l| *l.borrow_mut() = (name.clone(), b.clone()));
            let t = Instant::now();
            LAST_PAUSE.store(now_us(), Ordering::Relaxed);
            opened += try_all(&mut rng, b, &cancel) as u64;
            tried += 1;
            let t = t.elapsed().as_millis();
            if t > slowest.0 {
                slowest = (t, name.clone());
                LAST.with(|l| {
                    let _ = std::fs::write(std::env::temp_dir().join(format!("pdftest-slowest-{seed}.pdf")), &l.borrow().1);
                });
            }
        }
        println!(
            "fuzz ok: seed {seed}, {tried} files, {opened} opened; slowest {} ms ({}); longest without a pause {} ms; most memory {} KB",
            slowest.0,
            slowest.1,
            LONGEST.load(Ordering::Relaxed) / 1000,
            (PEAK.load(Ordering::Relaxed) - base) / 1024
        );
    };
    std::panic::set_hook(Box::new(move |info| {
        LAST.with(|l| {
            let l = l.borrow();
            let path = std::env::temp_dir().join(format!("pdftest-crash-{seed}.pdf"));
            let _ = std::fs::write(&path, &l.1);
            eprintln!("PANIC on {} (saved as {}): {info}", l.0, path.display());
        });
    }));
    on_stack(run);
}

/// Half the stack the viewer's thread has in the kernel (STACK in
/// pdf_viewer.rs), so running out would show here first.
fn on_stack(f: impl FnOnce() + Send + 'static) {
    if std::thread::Builder::new().stack_size(128 * 1024).spawn(f).unwrap().join().is_err() {
        std::process::exit(1);
    }
}

fn main() {
    pdf::set_memory_check(memory_check);
    pdf::set_checkpoint(pause);
    pdf::set_face_source(face);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).cloned().unwrap_or_else(|| fail("see the top of src/main.rs".into()));
    match &arg(0)[..] {
        "render" => {
            // Not the memory limit, which the fonts' own reading is part of.
            HEAP_LIMIT.store(usize::MAX, Ordering::Relaxed);
            let scale = arg(1).parse::<f64>().unwrap() / 72.0;
            let (out, file, password) = (arg(2), arg(3), args.get(4).cloned());
            on_stack(move || {
                let doc = open(&file, password.as_ref());
                if doc.repaired {
                    println!("repaired");
                }
                for i in 0..doc.page_count() {
                    let t = Instant::now();
                    let page = doc.page(i).unwrap();
                    let (_, h) = pdf::pixel_size(page.size(), scale);
                    match pdf::render(&doc, i, scale, 0, h) {
                        Ok(b) => {
                            let mut f = std::io::BufWriter::new(std::fs::File::create(format!("{out}-{}.ppm", i + 1)).unwrap());
                            write!(f, "P6\n{} {}\n255\n", b.w, b.h).unwrap();
                            for p in &b.px {
                                f.write_all(&p.to_be_bytes()[1..]).unwrap();
                            }
                            println!("page {}: {}x{} {} ms {:?}", i + 1, b.w, b.h, t.elapsed().as_millis(), b.notes);
                        }
                        Err(e) => println!("page {}: {}", i + 1, e.describe()),
                    }
                }
            });
        }
        "bands" => {
            let scale = arg(1).parse::<f64>().unwrap() / 72.0;
            let doc = open(&arg(2), None);
            for i in 0..doc.page_count() {
                let (_, h) = pdf::pixel_size(doc.page(i).unwrap().size(), scale);
                let whole = pdf::render(&doc, i, scale, 0, h).unwrap();
                let mut parts = Vec::new();
                for y in (0..h).step_by(97) {
                    parts.extend(pdf::render(&doc, i, scale, y, (y + 97).min(h)).unwrap().px);
                }
                let differ = whole.px.iter().zip(&parts).filter(|(a, b)| a != b).count();
                println!("page {}: {differ} of {} pixels differ", i + 1, whole.px.len());
            }
        }
        "text" => {
            let doc = open(&arg(1), args.get(2));
            for i in 0..doc.page_count() {
                let t = pdf::text(&doc, i).unwrap_or_else(|e| fail(e.describe().into()));
                println!("{}\x0c", t.slice(0, t.chars.len()));
            }
        }
        "find" => {
            let doc = open(&arg(1), None);
            let needle = pdf::needle(&arg(2));
            for i in 0..doc.page_count() {
                let t = pdf::text(&doc, i).unwrap_or_else(|e| fail(e.describe().into()));
                for (a, b) in t.find(&needle) {
                    println!("page {}: {:?} {:?}", i + 1, t.slice(a, b), t.boxes(a, b));
                }
            }
        }
        "fuzz" => fuzz(arg(1).parse().unwrap(), arg(2).parse().unwrap(), args[3..].to_vec()),
        _ => fail("see the top of src/main.rs".into()),
    }
}
