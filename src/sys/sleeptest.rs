//! SLEEP TEST: which of the signals allowed to wake this PC does so when it
//! shouldn't.
//!
//! The PC sleeps a few times by itself, each time with other signals let
//! through, and the clock wakes it. A sleep that ends before the clock's
//! time was ended by something let through in that round. The answer goes on
//! the screen, to the log and to /sleeptest.txt.

use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

/// What a round lets through.
#[derive(Clone, Copy)]
pub struct Allow {
    /// The network card listens for a magic packet, and may ask for a wake.
    pub card: bool,
    /// The chipset's event for that.
    pub event: bool,
    /// PCI Express's wake line.
    pub line: bool,
    /// The mesh is told that this PC goes to sleep.
    pub tell: bool,
}

struct Round {
    what: &'static str,
    allow: Allow,
}

const ROUNDS: [Round; 6] = [
    Round { what: "everything off", allow: Allow { card: false, event: false, line: false, tell: true } },
    Round { what: "network card on, its signals held off", allow: Allow { card: true, event: false, line: false, tell: true } },
    Round { what: "network card on, wake line only", allow: Allow { card: true, event: false, line: true, tell: true } },
    Round { what: "network card on, wake event only", allow: Allow { card: true, event: true, line: false, tell: true } },
    Round { what: "as in normal use, the mesh not told", allow: Allow { card: true, event: true, line: true, tell: false } },
    Round { what: "as in normal use", allow: Allow { card: true, event: true, line: true, tell: true } },
];

/// How long each sleep is, and how long it must last to count as slept.
const SLEEP_S: u32 = 25;
const ENOUGH_S: u64 = 18;
/// Between two sleeps: for the desktop, and for the cable's link.
const REST_MS: u64 = 8_000;
const LINK_MS: u64 = 30_000;
const FILE: &str = "/sleeptest.txt";
/// The same in the shared folder, so a paired PC has it too.
const SHARED: &str = "/mesh/sleeptest.txt";

struct Test {
    next: usize,
    /// When the last sleep ended (TICKS).
    since: u64,
}

static TEST: Mutex<Option<Test>> = Mutex::new(None);
static ROUND: Mutex<Option<Allow>> = Mutex::new(None);
static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static RUNNING: AtomicBool = AtomicBool::new(false);

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

/// The round being slept through; None: a normal sleep.
pub fn round() -> Option<Allow> {
    *ROUND.lock()
}

/// Seconds until the clock should wake the PC, in a test.
pub fn alarm() -> Option<u32> {
    round().map(|_| SLEEP_S)
}

pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Start (SLEEP TEST). What to tell the user.
pub fn start() -> String {
    if let Some(why) = crate::sys::sleep::unavailable() {
        return format!("Can't sleep: {}", why);
    }
    if RUNNING.swap(true, Ordering::Relaxed) {
        return String::from("The test is already running.");
    }
    LINES.lock().clear();
    *TEST.lock() = Some(Test { next: 0, since: now() });
    format!(
        "The PC will now sleep and wake by itself {} times, about {} minutes in all. Leave it alone until it says it's done.",
        ROUNDS.len(), ROUNDS.len() as u32 * (SLEEP_S + 20) / 60 + 1
    )
}

/// The last test's results.
pub fn lines() -> Vec<String> {
    LINES.lock().iter().flat_map(|l| l.lines().map(String::from).collect::<Vec<_>>()).collect()
}

/// From the main loop (CPU 0), with no lock held: the next round when due.
pub fn service() {
    if !running() {
        return;
    }
    let Some((i, since)) = TEST.lock().as_ref().map(|t| (t.next, t.since)) else { return };
    let waited = now().saturating_sub(since);
    if waited < REST_MS {
        return;
    }
    let Some(r) = ROUNDS.get(i) else {
        finish();
        return;
    };
    let link = !crate::net::network::wake_macs().is_empty();
    if r.allow.card && !link && waited < LINK_MS {
        return;
    }
    let line = if r.allow.card && !link {
        format!("{}. {}: skipped, no cable with a link in a card that can wake the PC", i + 1, r.what)
    } else {
        *ROUND.lock() = Some(r.allow);
        let slept = crate::sys::sleep::suspend();
        *ROUND.lock() = None;
        match slept {
            Err(e) => format!("{}. {}: didn't sleep: {}", i + 1, r.what, e),
            Ok(_) => {
                let s = crate::sys::sleep::slept_s();
                let how = if s >= ENOUGH_S { "ok, stayed asleep" } else { "WOKE ITSELF" };
                format!("{}. {}: {} ({} s)\n   {}", i + 1, r.what, how, s, crate::hal::wake::last().replace('\n', "\n   "))
            }
        }
    };
    crate::serial_println!("[SLEEPTEST] {}", line);
    LINES.lock().push(line);
    if let Some(t) = TEST.lock().as_mut() {
        t.next += 1;
        t.since = now();
    }
    save(FILE);
}

fn save(path: &str) {
    let mut text = String::new();
    for l in LINES.lock().iter() {
        text += l;
        text += "\n";
    }
    if crate::fs::vfs::VFS.write_file(path, text.as_bytes()).is_ok() {
        crate::fs::block::flush_all();
    }
}

fn finish() {
    save(SHARED);
    *TEST.lock() = None;
    RUNNING.store(false, Ordering::Relaxed);
    let bad = LINES.lock().iter().filter(|l| l.contains("WOKE ITSELF")).count();
    crate::serial_println!("[SLEEPTEST] done: {} of {} woke by themselves", bad, ROUNDS.len());
    crate::gui::desktop::notify(
        crate::gui::desktop::NotifCategory::Info,
        "Sleep test",
        &format!("Done: the PC woke itself in {} of {} rounds. Type SLEEP STATUS to see them.", bad, ROUNDS.len()),
    );
}
