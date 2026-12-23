//! The fuzzing: a heap as small as the kernel's, a mutator guided by the
//! code each input reaches, and one child process per target, so an input
//! that kills it (the stack, AddressSanitizer, an endless loop) is caught by
//! the parent and kept.
//!
//! run.sh builds with the coverage flags cargo-fuzz uses; the compiler then
//! calls the `__sanitizer_cov_*` functions at the end of this file. Built
//! without them (cargo test) everything works, unguided.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// -----| the heap |-----

/// The kernel's smallest heap (src/mm/allocator.rs MIN_HEAP_SIZE). There an
/// allocation that doesn't fit is a panic, which stops the machine.
pub const KERNEL_HEAP: usize = 64 << 20;
/// The kernel's main stack (src/main.rs kernel_stack_size).
pub const KERNEL_STACK: usize = 1 << 20;
/// A case that takes this long is a hang.
const CASE_SECS: u32 = 5;

/// Counts what each thread holds, and refuses past its limit.
pub struct Heap;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
    static LIMIT: Cell<isize> = const { Cell::new(isize::MAX) };
}

fn take(n: usize) -> bool {
    let live = LIVE.get().saturating_add_unsigned(n);
    if live > LIMIT.get() {
        return false;
    }
    LIVE.set(live);
    if live > PEAK.get() {
        PEAK.set(live);
    }
    true
}

fn give(n: usize) {
    LIVE.set(LIVE.get().saturating_sub_unsigned(n));
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !take(l.size()) { std::ptr::null_mut() } else { unsafe { System.alloc(l) } }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if !take(l.size()) { std::ptr::null_mut() } else { unsafe { System.alloc_zeroed(l) } }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        give(l.size());
        unsafe { System.dealloc(p, l) }
    }
    // realloc: the default (allocate, copy, free), which holds both blocks at
    // once, as the kernel's allocator does when a block can't grow in place.
}

#[global_allocator]
static HEAP: Heap = Heap;

/// Run `f` with at most `bytes` more than is allocated now.
pub fn with_heap<R>(bytes: usize, f: impl FnOnce() -> R) -> R {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            LIMIT.set(isize::MAX);
        }
    }
    LIMIT.set(LIVE.get().saturating_add_unsigned(bytes));
    PEAK.set(LIVE.get());
    let _r = Restore;
    f()
}

/// An allocation that fails panics here as in the kernel, where it can be
/// caught; and a panic is remembered by where it happened.
pub fn install_hooks() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(set_hooks);
}

fn set_hooks() {
    std::alloc::set_alloc_error_hook(|l| {
        // Room for the panic's own message.
        LIMIT.set(isize::MAX);
        panic!("out of memory: an allocation of {} bytes", l.size());
    });
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        // A test's own panic is reported as usual.
        if !IN_CASE.get() {
            return usual(p);
        }
        LIMIT.set(isize::MAX);
        let at = p.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let what = p.payload().downcast_ref::<String>().cloned()
            .or_else(|| p.payload().downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        // An allocation fails inside alloc or the hook above: the kernel
        // function that asked is in the backtrace.
        let kernel = kernel_frame();
        LAST_PANIC.with_borrow_mut(|l| *l = Some(Panic { at: kernel.unwrap_or(at), what }));
    }));
}

/// How the kernel's files are named in a backtrace (lib.rs's #[path]s).
const KERNEL_PATH: &str = "hosttests/src/../../../";

struct Panic {
    at: String,
    what: String,
}

thread_local!(static IN_CASE: Cell<bool> = const { Cell::new(false) });
thread_local!(static LAST_PANIC: RefCell<Option<Panic>> = const { RefCell::new(None) });

/// The innermost frame in the kernel's own source.
fn kernel_frame() -> Option<String> {
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    let at = trace.lines().filter_map(|l| l.trim().strip_prefix("at ")).find(|l| l.contains(KERNEL_PATH))?;
    let path = at.rsplit("../").next().unwrap_or(at);
    // file:line:column
    Some(path.rsplit_once(':').map_or(path, |p| p.0).to_string())
}

// -----| a target |-----

pub struct Target {
    pub name: &'static str,
    /// The kernel files it tests, for the coverage report.
    pub files: &'static [&'static str],
    pub run: fn(&[u8]),
    /// Well-formed inputs to start from.
    pub seeds: fn() -> Vec<Vec<u8>>,
    /// Words a mutation may put in.
    pub words: &'static [&'static str],
    pub max_len: usize,
    /// Its input has things at fixed places (a disk): mutations keep them there.
    pub fixed: bool,
}

/// Run one input as the fuzzer does. Err: where and why it panicked.
pub fn run_case(t: &Target, input: &[u8]) -> Result<usize, (String, String)> {
    let base = LIVE.get();
    LAST_PANIC.with_borrow_mut(|l| *l = None);
    IN_CASE.set(true);
    let r = std::panic::catch_unwind(|| with_heap(KERNEL_HEAP, || (t.run)(input)));
    IN_CASE.set(false);
    match r {
        Ok(()) => Ok((PEAK.get() - base).max(0) as usize),
        Err(_) => {
            let p = LAST_PANIC.with_borrow_mut(|l| l.take());
            Err(p.map_or((String::from("?"), String::new()), |p| (p.at, p.what)))
        }
    }
}

// -----| the mutator |-----

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        ((self.next() >> 32) as usize) % n.max(1)
    }
}

const NUMBERS: [u64; 24] = [
    0, 1, 2, 3, 7, 8, 16, 0x1F, 0x20, 0x40, 0x7F, 0x80, 0xFF, 0x100, 0x1FF, 0x200, 0xFFF, 0x1000, 0x7FFF, 0xFFFF, 0x7FFF_FFFF, 0xFFFF_FFF0, 0xFFFF_FFFF,
    0x7FFF_FFFF_FFFF_FFFF,
];

fn put(d: &mut [u8], at: usize, v: u64, width: usize, big: bool) {
    let b = if big { v.to_be_bytes()[8 - width..].to_vec() } else { v.to_le_bytes()[..width].to_vec() };
    let end = (at + width).min(d.len());
    if at < end {
        d[at..end].copy_from_slice(&b[..end - at]);
    }
}

fn mutate(d: &mut Vec<u8>, t: &Target, corpus: &[Vec<u8>], r: &mut Rng) {
    // Mostly a few changes; now and then many.
    let most = if r.below(8) == 0 { 7 } else { 3 };
    let rounds = 1 << r.below(most);
    for _ in 0..rounds {
        if d.is_empty() {
            d.push(r.next() as u8);
        }
        let at = r.below(d.len());
        let what = r.below(14);
        if t.fixed && matches!(what, 5 | 6 | 8..=11) {
            continue;
        }
        match what {
            0 => d[at] ^= 1 << r.below(8),
            1 => d[at] = r.next() as u8,
            2 | 3 => {
                let width = 1 << r.below(4);
                let n = NUMBERS[r.below(NUMBERS.len())];
                put(d, at, n, width, r.below(2) == 0);
            }
            4 => {
                // A little more or less than what is there.
                let width = 1 << r.below(3);
                if at + width <= d.len() {
                    let big = r.below(2) == 0;
                    let mut v = 0u64;
                    for i in 0..width {
                        v |= (d[at + i] as u64) << (8 * if big { width - 1 - i } else { i });
                    }
                    let by = r.below(35) as u64;
                    put(d, at, if r.below(2) == 0 { v.wrapping_add(by) } else { v.wrapping_sub(by) }, width, big);
                }
            }
            5 => {
                let n = (1 + r.below(64)).min(d.len() - at);
                d.drain(at..at + n);
            }
            6 => {
                // Repeat a piece (nesting, runs).
                let n = (1 + r.below(32)).min(d.len() - at);
                let piece = d[at..at + n].to_vec();
                let times = 1 << r.below(8);
                if d.len() + n * times <= t.max_len {
                    let all = piece.repeat(times);
                    d.splice(at..at, all);
                }
            }
            7 => {
                let from = r.below(d.len());
                let n = (1 + r.below(64)).min(d.len() - at.max(from));
                d.copy_within(from..from + n, at);
            }
            8 => {
                // Join with another.
                let o = &corpus[r.below(corpus.len())];
                if !o.is_empty() {
                    d.truncate(at);
                    d.extend_from_slice(&o[r.below(o.len())..]);
                }
            }
            9 => {
                let o = &corpus[r.below(corpus.len())];
                if !o.is_empty() {
                    let from = r.below(o.len());
                    let n = (1 + r.below(128)).min(o.len() - from);
                    d.splice(at..at, o[from..from + n].iter().copied());
                }
            }
            10 | 11 if !t.words.is_empty() => {
                let w = t.words[r.below(t.words.len())];
                d.splice(at..at, w.bytes());
            }
            // Where a compared value is in the input, what it was compared with.
            _ => {
                if let Some((a, b, width)) = compared(r) {
                    let (from, to) = if r.below(2) == 0 { (a, b) } else { (b, a) };
                    let big = r.below(2) == 0;
                    let want = if big { from.to_be_bytes()[8 - width..].to_vec() } else { from.to_le_bytes()[..width].to_vec() };
                    let places: Vec<usize> = d.windows(width).enumerate().filter(|(_, w)| *w == want).map(|(i, _)| i).take(64).collect();
                    if !places.is_empty() {
                        let p = places[r.below(places.len())];
                        let to = match r.below(4) {
                            0 => to.wrapping_add(1),
                            1 => to.wrapping_sub(1),
                            _ => to,
                        };
                        put(d, p, to, width, big);
                    }
                }
            }
        }
    }
    d.truncate(t.max_len);
}

// -----| one target's child process |-----

/// The input being run, in memory the parent can read after a crash: its
/// length, then its bytes.
struct Shared(*mut u8, usize);

// Used by the one thread that fuzzes.
unsafe impl Send for Shared {}

impl Shared {
    fn open(path: &Path, len: usize) -> Shared {
        use std::os::fd::AsRawFd;
        let f = std::fs::OpenOptions::new().read(true).write(true).open(path).expect("the shared file");
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, f.as_raw_fd(), 0) };
        assert_ne!(p, libc::MAP_FAILED, "mmap");
        Shared(p as *mut u8, len)
    }
    fn set(&self, d: &[u8]) {
        assert!(d.len() + 8 <= self.1);
        unsafe {
            std::ptr::copy_nonoverlapping(d.as_ptr(), self.0.add(8), d.len());
            (self.0 as *mut u64).write_volatile(d.len() as u64);
        }
    }
}

fn read_shared(path: &Path) -> Vec<u8> {
    let d = std::fs::read(path).unwrap_or_default();
    let n = d.get(..8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()) as usize);
    d.get(8..8 + n).unwrap_or_default().to_vec()
}

pub struct Options {
    pub secs: u64,
    pub seed: u64,
    /// Where the corpus and what is found go: DIR/corpus/NAME, DIR/found/NAME.
    pub dir: PathBuf,
}

fn at_unknown(why: &str) -> bool {
    why.starts_with('?')
}

fn verdict(at: &str) -> String {
    crate::targets::known(at).map_or("FOUND".into(), |pr| format!("KNOWN ({pr})"))
}

pub fn hash(d: &[u8]) -> String {
    blake3::hash(d).to_hex()[..16].to_string()
}

/// The child: fuzz `t`, printing one line per new finding and a summary.
pub fn child(t: &'static Target, o: &Options) {
    install_hooks();
    let shared = Shared::open(&o.dir.join(format!("{}.now", t.name)), t.max_len + 8);
    let corpus_dir = o.dir.join("corpus").join(t.name);
    let found_dir = o.dir.join("found").join(t.name);
    let (secs, seed) = (o.secs, o.seed);
    let work = move || {
        let mut corpus: Vec<Vec<u8>> = (t.seeds)();
        assert!(!corpus.is_empty(), "{}: no seeds", t.name);
        for s in &corpus {
            assert!(s.len() <= t.max_len, "{}: a seed of {} bytes", t.name, s.len());
        }
        let mut names: Vec<_> = std::fs::read_dir(&corpus_dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        names.sort();
        corpus.extend(names.iter().filter_map(|p| std::fs::read(p).ok()).filter(|d| d.len() <= t.max_len));
        let first = corpus.len();
        let mut rng = Rng::new(seed);
        let mut seen = Seen::default();
        let mut found: BTreeMap<String, u32> = BTreeMap::new();
        let (mut runs, mut peak, mut slowest) = (0u64, 0usize, Duration::ZERO);
        let start = Instant::now();
        let mut queue = 0;
        while queue < first || start.elapsed() < Duration::from_secs(secs) {
            let input = if queue < first {
                queue += 1;
                corpus[queue - 1].clone()
            } else {
                // The newest found more often.
                let n = corpus.len();
                let k = if rng.below(2) == 0 { n - 1 - rng.below(n.min(64)) } else { rng.below(n) };
                let mut d = corpus[k].clone();
                mutate(&mut d, t, &corpus, &mut rng);
                d
            };
            shared.set(&input);
            clear_coverage();
            unsafe { libc::alarm(CASE_SECS) };
            let t0 = Instant::now();
            let r = run_case(t, &input);
            unsafe { libc::alarm(0) };
            slowest = slowest.max(t0.elapsed());
            runs += 1;
            match r {
                Ok(p) => {
                    peak = peak.max(p);
                    if seen.new_coverage() && queue >= first {
                        let _ = std::fs::write(corpus_dir.join(hash(&input)), &input);
                        corpus.push(input);
                    }
                }
                Err((at, what)) => {
                    let n = found.entry(at.clone()).or_default();
                    *n += 1;
                    if *n == 1 {
                        let p = found_dir.join(hash(&input));
                        let _ = std::fs::write(&p, &input);
                        std::println!("{} {} | {} | {} | {}", verdict(&at), t.name, at, what.lines().next().unwrap_or(""), p.display());
                    }
                }
            }
        }
        std::println!(
            "DONE {:<12} {:>9} runs {:>6}/s  {:>6} edges  {:>5} inputs kept  peak heap {:>5} KiB  slowest {:>4} ms  {} finding(s)",
            t.name, runs, runs / start.elapsed().as_secs().max(1), seen.edges(), corpus.len(), peak >> 10, slowest.as_millis(), found.len()
        );
    };
    // AddressSanitizer's frames are several times the kernel's; tests/stack.rs
    // measures the stack without it.
    std::thread::Builder::new().stack_size(4 * KERNEL_STACK).spawn(work).unwrap().join().unwrap();
}

/// The parent: a child for each target, `jobs` at a time. Returns how many
/// findings there were.
pub fn parent(targets: &[&'static Target], o: &Options, jobs: usize) -> usize {
    let queue = std::sync::Mutex::new(targets.to_vec());
    let total = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..jobs.max(1) {
            s.spawn(|| loop {
                let Some(t) = ({ let mut q = queue.lock().unwrap(); if q.is_empty() { None } else { Some(q.remove(0)) } }) else { return };
                total.fetch_add(supervise(t, o), std::sync::atomic::Ordering::Relaxed);
            });
        }
    });
    total.into_inner()
}

/// Run `t`'s child for its time, starting it again after an input kills it.
fn supervise(t: &Target, o: &Options) -> usize {
    let found_dir = o.dir.join("found").join(t.name);
    std::fs::create_dir_all(o.dir.join("corpus").join(t.name)).unwrap();
    std::fs::create_dir_all(&found_dir).unwrap();
    let now = o.dir.join(format!("{}.now", t.name));
    let start = Instant::now();
    let mut n = 0;
    let mut kills = BTreeMap::<String, u32>::new();
    let mut seed = o.seed;
    loop {
        std::fs::File::create(&now).and_then(|f| f.set_len(t.max_len as u64 + 8)).unwrap();
        let left = o.secs.saturating_sub(start.elapsed().as_secs());
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--child", t.name, "--secs", &left.to_string(), "--seed", &seed.to_string(), "--dir"]).arg(&o.dir)
            // A fault in the kernel's code is reported by AddressSanitizer.
            .env("ASAN_OPTIONS", "detect_leaks=0:allocator_may_return_null=1:handle_abort=1:symbolize=1:allow_addr2line=1")
            .output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        std::print!("{text}");
        n += text.lines().filter(|l| l.starts_with("FOUND")).count(); // KNOWN ones don't count
        if out.status.success() {
            return n;
        }
        // Killed by its last input.
        let input = read_shared(&now);
        let file = found_dir.join(format!("{}-killed", hash(&input)));
        std::fs::write(&file, &input).unwrap();
        use std::os::unix::process::ExitStatusExt;
        let err = String::from_utf8_lossy(&out.stderr);
        std::fs::write(file.with_extension("txt"), err.as_bytes()).unwrap();
        let why = if out.status.signal() == Some(libc::SIGALRM) {
            format!("hang: over {CASE_SECS} s")
        } else {
            let sum = err.lines().find(|l| l.contains("ERROR: AddressSanitizer")).or(err.lines().last()).unwrap_or("").trim();
            let at = err.lines().find(|l| l.trim_start().starts_with('#') && l.contains(KERNEL_PATH)).and_then(|l| l.rsplit("/../").next()).unwrap_or("?").trim().to_string();
            // Its kind only: the addresses differ each time.
            let kind = sum.split_once("AddressSanitizer: ").map_or(sum, |s| s.1).split(' ').next().unwrap_or("?").to_string();
            format!("{at} | {}", if kind.is_empty() { out.status.to_string() } else { kind })
        };
        // Each place once, as for a panic.
        let times = kills.entry(why.clone()).or_default();
        *times += 1;
        if *times == 1 {
            // The fault may be in what a known one called (the block layer).
            // With no symbolizer there are no names: then by the target's own files.
            let blind = if at_unknown(&why) { t.files.join(" ") } else { String::new() };
            let v = verdict(&(blind + &err.lines().filter(|l| l.contains(KERNEL_PATH)).collect::<String>() + &why));
            n += (v == "FOUND") as usize;
            std::println!("{v} {} | {} | {}", t.name, why, file.display());
        }
        if start.elapsed().as_secs() >= o.secs {
            // Its seeds and kept inputs run first: one of those kills it
            // every time, so there is no summary line.
            std::println!("DONE {:<12} stopped by its last finding", t.name);
            return n;
        }
        seed = seed.wrapping_add(1);
    }
}

// -----| what the compiler's coverage calls |-----

const MAX_MODULES: usize = 4096;
static mut MODULES: [(usize, usize); MAX_MODULES] = [(0, 0); MAX_MODULES];
static mut MODULE_COUNT: usize = 0;

const COMPARES: usize = 1024;
static mut COMPARED: [(u64, u64, u8); COMPARES] = [(0, 0, 0); COMPARES];
static mut COMPARE_NEXT: usize = 0;
/// Set while this file's own code runs, whose compares are not the target's.
static mut COMPARE_BUSY: bool = true;

fn counters() -> impl Iterator<Item = &'static mut [u8]> {
    unsafe { (0..MODULE_COUNT).map(|i| std::slice::from_raw_parts_mut(MODULES[i].0 as *mut u8, MODULES[i].1 - MODULES[i].0)) }
}

fn clear_coverage() {
    for c in counters() {
        c.fill(0);
    }
    unsafe { COMPARE_BUSY = false };
}

/// A compare the last run made with two different values.
fn compared(r: &mut Rng) -> Option<(u64, u64, usize)> {
    let (a, b, w) = unsafe { COMPARED[r.below(COMPARE_NEXT.min(COMPARES))] };
    (w != 0).then_some((a, b, w as usize))
}

/// How often each edge has been taken, in classes, over all inputs.
#[derive(Default)]
struct Seen(Vec<u8>);

impl Seen {
    fn new_coverage(&mut self) -> bool {
        unsafe { COMPARE_BUSY = true };
        let mut new = false;
        let mut i = 0;
        for c in counters() {
            if self.0.len() < i + c.len() {
                self.0.resize(i + c.len(), 0);
            }
            for (n, s) in c.iter().zip(&mut self.0[i..]) {
                if *n != 0 {
                    let class = 1u8 << match n { 1 => 0, 2 => 1, 3 => 2, 4..=7 => 3, 8..=15 => 4, 16..=31 => 5, 32..=127 => 6, _ => 7 };
                    if *s & class == 0 {
                        *s |= class;
                        new = true;
                    }
                }
            }
            i += c.len();
        }
        new
    }
    fn edges(&self) -> usize {
        self.0.iter().filter(|&&s| s != 0).count()
    }
}

#[unsafe(no_mangle)]
extern "C" fn __sanitizer_cov_8bit_counters_init(start: *mut u8, stop: *mut u8) {
    unsafe {
        let (a, b) = (start as usize, stop as usize);
        let mut i = 0;
        while i < MODULE_COUNT {
            if MODULES[i].0 == a {
                return;
            }
            i += 1;
        }
        if MODULE_COUNT < MAX_MODULES && a != b {
            MODULES[MODULE_COUNT] = (a, b);
            MODULE_COUNT += 1;
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn __sanitizer_cov_pcs_init(_start: *const usize, _stop: *const usize) {}

macro_rules! compare {
    ($($name:ident $t:ty),*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name(a: $t, b: $t) {
            unsafe {
                if a != b && !COMPARE_BUSY {
                    COMPARED[COMPARE_NEXT % COMPARES] = (a as u64, b as u64, (<$t>::BITS / 8) as u8);
                    COMPARE_NEXT = COMPARE_NEXT.wrapping_add(1);
                }
            }
        }
    )*};
}

compare!(__sanitizer_cov_trace_cmp1 u8, __sanitizer_cov_trace_cmp2 u16, __sanitizer_cov_trace_cmp4 u32, __sanitizer_cov_trace_cmp8 u64,
    __sanitizer_cov_trace_const_cmp1 u8, __sanitizer_cov_trace_const_cmp2 u16, __sanitizer_cov_trace_const_cmp4 u32, __sanitizer_cov_trace_const_cmp8 u64);

#[unsafe(no_mangle)]
extern "C" fn __sanitizer_cov_trace_switch(v: u64, cases: *const u64) {
    unsafe {
        if COMPARE_BUSY {
            return;
        }
        // The number of cases, the value's bits, then the cases.
        let (n, bits) = (*cases as usize, *cases.wrapping_add(1));
        if n == 0 {
            return;
        }
        let k = COMPARE_NEXT % n;
        COMPARED[COMPARE_NEXT % COMPARES] = (v, *cases.wrapping_add(2 + k), (bits / 8) as u8);
        COMPARE_NEXT = COMPARE_NEXT.wrapping_add(1);
    }
}

#[unsafe(no_mangle)]
extern "C" fn __sanitizer_cov_trace_pc_indir(_callee: usize) {}
