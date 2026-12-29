//! What the kernel holds right now, in numbers: the `COUNTERS` command, for
//! finding leaks (tools/soak).
//!
//! `COUNTERS` prints one line to the terminal and the serial port:
//!
//!     [COUNT] ms=81234 heap=20214016 ... frames=171003 threads=31 ...
//!
//! `COUNTERS HEAP` prints how many heap blocks of each size are in use, and
//! `COUNTERS IDLE` how often each CPU has woken from idle. `COUNTERS EVERY ms`
//! prints all three lines on the serial port that often, until `COUNTERS OFF`. Repeat some work, and a number that grows with each
//! repetition is something never given back.
//!
//! Nothing here costs anything until asked, but for the heap's block counts
//! (one addition with the class's lock held, or one atomic for a large
//! block) and `Counted`.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Processes in memory, whether or not the process list still has them: a
/// reference never let go of keeps an ended one here.
static PROCESSES: AtomicUsize = AtomicUsize::new(0);

/// A field that counts the processes it is in.
pub struct Counted(());

impl Counted {
    pub fn new() -> Self {
        PROCESSES.fetch_add(1, Ordering::Relaxed);
        Counted(())
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        PROCESSES.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The counters, by name. Takes each table's lock in turn, one at a time.
pub fn read() -> Vec<(&'static str, u64)> {
    let heap = crate::mm::allocator::heap_blocks();
    let (procs, handles, next_pid) = {
        let pm = crate::sched::process::PROCESSOR.lock();
        (pm.all(), 0usize, pm.pids_given())
    };
    let handles = procs.iter().fold(handles, |n, p| n + p.handles.lock().count());
    let listed = procs.len();
    drop(procs);
    let (sockets, tcp) = crate::net::network::NETWORK.lock().as_ref().map_or((0, 0), |n| (n.sockets.iter().count(), n.socket_meta.len()));
    let (uwin, queues) = crate::nt::user::counts();
    let windows = crate::gui::desktop::DESKTOP_WM.lock().windows.len();
    // Something is drawing with it: as it was last time.
    static GLYPHS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    if let Some(g) = crate::gfx::render2d_kernel::GLYPHS.try_lock() {
        let (n, bytes) = g.heap_use();
        GLYPHS[0].store(n as u64, Ordering::Relaxed);
        GLYPHS[1].store(bytes as u64, Ordering::Relaxed);
    }
    alloc::vec![
        ("ms", crate::arch::time::now_ms()),
        // Bytes in use, slabs counted by block rather than by chunk.
        ("heap", heap.live_bytes() as u64),
        ("blocks", heap.live_blocks() as u64),
        // The pages that are in (slab chunks whole), and the memory the heap
        // has: those, and what it keeps for the next few seconds.
        ("heappages", heap.pages_used as u64),
        ("heapmem", heap.memory as u64),
        // Those free, or kept only until someone needs them, and how many
        // of the latter there are.
        ("frames", crate::mm::memory::available_frame_count() as u64),
        ("filepages", crate::fs::file_cache::kept() as u64),
        ("threads", crate::sched::kthread::thread_count() as u64),
        ("ended", crate::sched::kthread::ended_count() as u64),
        ("pids", next_pid as u64),
        ("procs", listed as u64),
        ("procmem", PROCESSES.load(Ordering::Relaxed) as u64),
        ("handles", handles as u64),
        ("spaces", crate::nt::demand::space_count() as u64),
        ("windows", windows as u64),
        ("uwin", uwin as u64),
        ("queues", queues as u64),
        ("sockets", sockets as u64),
        ("sockmeta", tcp as u64),
        ("files", crate::nt::file::open_count() as u64),
        ("vfsfiles", crate::fs::vfs::open_count() as u64),
        ("named", crate::nt::ipc::named_count() as u64),
        ("pipes", crate::nt::pipe::count() as u64),
        ("streams", crate::drivers::audio::stream_count() as u64),
        ("sleepers", crate::arch::interrupts::sleeper_count() as u64),
        ("cached", crate::fs::block::cached_sectors() as u64),
        // The most one disk's cache keeps in the mode it is in now.
        ("cachemax", crate::fs::block::cache_limit() as u64),
        // The bitmaps of drawn characters kept (font.rs, up to 2 MB).
        ("glyphs", GLYPHS[0].load(Ordering::Relaxed)),
        ("glyphmem", GLYPHS[1].load(Ordering::Relaxed)),
    ]
}

pub fn line() -> String {
    let mut s = String::from("[COUNT]");
    for (name, v) in read() {
        let _ = write!(s, " {}={}", name, v);
    }
    s
}

/// How often each CPU has woken from idle: over a while, wakes a second.
pub fn idle_line() -> String {
    let mut s = alloc::format!("[IDLE] ms={}", crate::arch::time::now_ms());
    for (cpu, n) in crate::arch::cpupower::wakes() {
        let _ = write!(s, " cpu{}={}", cpu, n);
    }
    s
}

/// Blocks in use by size: `16:1234` is 1234 of 9 to 16 bytes.
pub fn heap_line() -> String {
    let h = crate::mm::allocator::heap_blocks();
    let mut s = String::from("[HEAP]");
    for (bytes, n) in h.by_size() {
        if n != 0 {
            let _ = write!(s, " {}:{}", bytes, n);
        }
    }
    s
}

/// How often the lines are printed (ms; 0: not), and which COUNTERS EVERY
/// the printing task belongs to, so a new one ends the old.
static EVERY: AtomicU64 = AtomicU64::new(0);
static TURN: AtomicU64 = AtomicU64::new(0);

/// The `COUNTERS` command. `args`: the words after it, in capitals.
pub fn command(args: &[&str]) -> Vec<String> {
    match args {
        [] => {
            let l = line();
            crate::serial_println!("{}", l);
            l.split(' ').skip(1).collect::<Vec<_>>().chunks(4).map(|c| alloc::format!("  {}", c.join("  "))).collect()
        }
        ["HEAP"] => {
            let l = heap_line();
            crate::serial_println!("{}", l);
            l.split(' ').skip(1).collect::<Vec<_>>().chunks(5).map(|c| alloc::format!("  {}", c.join("  "))).collect()
        }
        #[cfg(feature = "heap-trace")]
        ["TRACE"] => {
            crate::mm::heap_trace::start();
            alloc::vec![String::from("  noting who allocates")]
        }
        #[cfg(feature = "heap-trace")]
        ["SITES", n, age] => {
            crate::mm::heap_trace::print(n.parse().unwrap_or(1), age.parse().unwrap_or(0));
            alloc::vec![String::from("  on the serial port")]
        }
        ["IDLE"] => {
            let l = idle_line();
            crate::serial_println!("{}", l);
            l.split(' ').skip(1).collect::<Vec<_>>().chunks(5).map(|c| alloc::format!("  {}", c.join("  "))).collect()
        }
        ["OFF"] => {
            EVERY.store(0, Ordering::Relaxed);
            TURN.fetch_add(1, Ordering::Relaxed);
            alloc::vec![String::from("  COUNTERS: off")]
        }
        ["EVERY", ms] if ms.parse::<u64>().is_ok_and(|n| (50..=3_600_000).contains(&n)) => {
            EVERY.store(ms.parse().unwrap_or(1000), Ordering::Relaxed);
            let turn = TURN.fetch_add(1, Ordering::Relaxed) + 1;
            // On the executor, like the desktop: never in the middle of its
            // work, and silent if it hangs.
            crate::task::PENDING_SPAWNS.lock().push(crate::task::Task::new(async move {
                while TURN.load(Ordering::Relaxed) == turn {
                    let (a, b, c) = (line(), heap_line(), idle_line());
                    crate::serial_println!("{}\n{}\n{}", a, b, c);
                    crate::arch::interrupts::SleepFuture::new(EVERY.load(Ordering::Relaxed)).await;
                }
            }));
            alloc::vec![alloc::format!("  COUNTERS: on the serial port every {} ms", ms)]
        }
        _ => alloc::vec![String::from("Usage: COUNTERS [HEAP | IDLE | EVERY ms | OFF]")],
    }
}
