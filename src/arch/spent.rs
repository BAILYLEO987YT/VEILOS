// =============================================================================
// VEILOS: what the first CPU spends its time on, and why a PC doesn't sleep deep
// =============================================================================
//
// The desktop, the drivers' looks and most interrupts run on the first CPU,
// so an idle PC is as busy as that one. `on(part)` counts the time until what
// it returns goes; a part inside another, or an interrupt in it, counts only
// as itself.
//
// CPU WHY measures an idle PC as it is, and with the sound card's stream
// stopped (it plays silence all the time, and reads memory for it).
// And it says what else is known to keep the whole processor out of its
// deeper sleeps: the firmware's limit, PCI Express links that don't rest, what
// the chipset's parts ask for (ltr.rs), and how the screen reads memory.
//
// Two of those are also tried without, 10 s each, then put back as they were:
// the screen of a laptop allowed to wait longer for memory, and the SATA
// links of the disks allowed to rest.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::future::Future;
use core::pin::Pin;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use core::task::{Context, Poll};

use super::{cpupower, meter, time::rdtsc};
use crate::arch::interrupts::SleepFuture;

#[derive(Clone, Copy)]
pub enum Part {
    Desktop,
    Network,
    Scripts,
    Drawing,
    Sound,
    Usb,
    Heat,
    Timer,
    UsbInterrupt,
}

const NAMES: [&str; 9] = ["the desktop's loop", "network", "VSH and windows", "drawing", "sound", "USB", "heat and power readings", "timer interrupts", "USB interrupts"];
const PARTS: usize = NAMES.len();

/// TSC cycles, and how many times.
static SPENT: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
static TIMES: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
/// What parts that have ended took in all: the one around them takes it off.
static INNER: AtomicU64 = AtomicU64::new(0);

pub struct On {
    part: Part,
    from: u64,
    inner: u64,
}

/// Time counts as `part`'s until the answer is dropped. On other CPUs than
/// the first: nothing.
pub fn on(part: Part) -> Option<On> {
    (super::smp::cpu_index() == 0).then(|| On { part, from: rdtsc(), inner: INNER.load(Relaxed) })
}

impl Drop for On {
    fn drop(&mut self) {
        let took = rdtsc().wrapping_sub(self.from);
        let inside = INNER.load(Relaxed).wrapping_sub(self.inner);
        INNER.store(self.inner.wrapping_add(took), Relaxed);
        SPENT[self.part as usize].fetch_add(took.saturating_sub(inside), Relaxed);
        TIMES[self.part as usize].fetch_add(1, Relaxed);
    }
}

/// A task of the executor whose time is `part`'s.
pub struct Counted<F>(Part, Pin<alloc::boxed::Box<F>>);

pub fn counted<F: Future<Output = ()>>(part: Part, task: F) -> Counted<F> {
    Counted(part, alloc::boxed::Box::pin(task))
}

impl<F: Future<Output = ()>> Future for Counted<F> {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let _t = on(self.0);
        self.1.as_mut().poll(cx)
    }
}

// -----| CPU WHY |-----

/// Until the desktop is calm after the command was typed, and each measuring.
const SETTLE_MS: u64 = 3_000;
const MEASURE_MS: u64 = 10_000;

static RUNNING: AtomicBool = AtomicBool::new(false);

struct Reading {
    meter: Option<meter::Sample>,
    tsc: u64,
    ran: Option<u64>,
    wakes: u64,
    spent: [u64; PARTS],
    times: [u64; PARTS],
}

/// On the first CPU.
fn read() -> Reading {
    Reading {
        meter: meter::now(),
        tsc: rdtsc(),
        ran: cpupower::ran(),
        wakes: cpupower::wakes().first().map_or(0, |w| w.1),
        spent: core::array::from_fn(|i| SPENT[i].load(Relaxed)),
        times: core::array::from_fn(|i| TIMES[i].load(Relaxed)),
    }
}

/// Tenths of a percent, as text.
fn percent(part: u64, of: u64) -> String {
    let t = part as u128 * 1000 / of.max(1) as u128;
    format!("{}.{}%", t / 10, t % 10)
}

fn describe(what: &str, a: &Reading, b: &Reading, parts: bool) -> Vec<String> {
    let all = b.tsc.wrapping_sub(a.tsc).max(1);
    let ms = MEASURE_MS;
    let mut line = format!("{}: ", what);
    if let Some(m) = a.meter.as_ref().zip(b.meter.as_ref()).and_then(|(a, b)| meter::brief(a, b)) {
        line += &format!("{}, ", m);
    }
    let counted: u64 = (0..PARTS).map(|i| b.spent[i].wrapping_sub(a.spent[i])).sum();
    let ran = a.ran.zip(b.ran).map(|(a, b)| b.wrapping_sub(a));
    line += &match ran {
        Some(r) => format!("CPU 0 {} busy", percent(r, all)),
        None => format!("CPU 0 at least {} busy", percent(counted, all)),
    };
    let mut out = alloc::vec![line];
    if !parts {
        return out;
    }
    out.push(String::from("CPU 0's time:"));
    let mut order: Vec<usize> = (0..PARTS).collect();
    order.sort_by_key(|&i| core::cmp::Reverse(b.spent[i].wrapping_sub(a.spent[i])));
    for i in order {
        out.push(format!("  {:>5}  {}, {} times a second", percent(b.spent[i].wrapping_sub(a.spent[i]), all), NAMES[i], (b.times[i].wrapping_sub(a.times[i]) * 1000 + ms / 2) / ms));
    }
    let wakes = (b.wakes.wrapping_sub(a.wakes) * 1000 + ms / 2) / ms;
    out.push(match ran {
        Some(r) => format!("  {:>5}  the rest: going to sleep and waking, {} times a second", percent(r.saturating_sub(counted), all), wakes),
        None => format!("  It woke {} times a second", wakes),
    });
    out
}

/// What keeps the whole processor from its deeper sleeps, that can be read.
fn limits() -> Vec<String> {
    let mut out = Vec::new();
    out.extend(meter::firmware_limit());
    let links = crate::hal::pci::links();
    let awake: Vec<&crate::hal::pci::Link> = links.iter().filter(|l| l.up && !l.rests && !l.off).collect();
    if links.is_empty() {
        out.push(String::from("Links: no PCI Express device tells"));
    } else if awake.is_empty() {
        out.push(format!("Links: all {} may rest (L1)", links.iter().filter(|l| l.up).count()));
    } else {
        out.push(String::from("Links that never rest (L1 is off):"));
        out.extend(awake.iter().map(|l| format!("  {} {}{}", l.location, l.name, if l.could { ", though it can" } else { ", and it can't" })));
    }
    out.extend(crate::drivers::net::r8169::about());
    out.extend(super::ltr::report());
    out.extend(crate::gfx::intel_wake::memory_waits());
    out
}

/// The SATA links: how they're set, and how much of a second they rested.
async fn sata_links() -> Vec<String> {
    use crate::drivers::storage::ahci::links_now;
    const LOOKS: usize = 50;
    let mut rested: Vec<(usize, usize)> = links_now().iter().map(|l| (l.port, 0)).collect();
    if rested.is_empty() {
        return Vec::new();
    }
    for _ in 0..LOOKS {
        SleepFuture::new(20).await;
        for l in links_now().iter().filter(|l| l.resting) {
            if let Some(r) = rested.iter_mut().find(|r| r.0 == l.port) {
                r.1 += 1;
            }
        }
    }
    links_now().iter().map(|l| {
        let set = match (l.asks, l.allowed) {
            (true, true) => "is told to rest",
            (true, false) => "is told to rest, but rest is forbidden",
            (false, _) => "isn't told to rest",
        };
        let n = rested.iter().find(|r| r.0 == l.port).map_or(0, |r| r.1);
        format!("SATA disk {}: its link {}, resting {}% of the time{}", l.port, set, n * 100 / LOOKS, l.refused.map_or_else(String::new, |w| format!("; {}", w)))
    }).collect()
}

/// The screen allowed to wait longer for memory.
async fn try_screen() -> Vec<String> {
    let (trial, said) = match crate::gfx::intel_wake::longer_waits() {
        None => return Vec::new(),
        Some(Err(why)) => return alloc::vec![format!("Screen allowed longer waits: not tried, {}", why)],
        Some(Ok(t)) => t,
    };
    let mut out = alloc::vec![said];
    SleepFuture::new(1_000).await;
    if trial.ran_out() {
        out.push(String::from("  The picture ran short of data at once, so it was put back"));
        trial.end();
        return out;
    }
    out.extend(measure("Screen allowed longer waits").await);
    out.push(String::from(if trial.end() { "  The picture ran short of data" } else { "  The picture never ran short of data" }));
    out
}

/// The disks' SATA links allowed to rest.
async fn try_sata() -> Vec<String> {
    let mut out = Vec::new();
    let mut resting = Vec::new();
    for d in crate::fs::block::disks().into_iter().filter(|d| d.name.starts_with('d')) {
        match d.link_may_rest(true) {
            Ok(()) => resting.push(d),
            Err(why) => out.push(format!("SATA link of {} allowed to rest: not tried, {}", d.name, why)),
        }
    }
    if resting.is_empty() {
        return out;
    }
    SleepFuture::new(1_000).await;
    out.extend(measure("SATA links allowed to rest").await);
    out.extend(sata_links().await.into_iter().map(|l| format!("  {}", l)));
    for d in resting {
        if let Err(e) = d.link_may_rest(false) {
            out.push(format!("  {}: {}", d.name, e));
        }
    }
    out
}

async fn measure(what: &str) -> Vec<String> {
    let a = read();
    SleepFuture::new(MEASURE_MS).await;
    describe(what, &a, &read(), false)
}

/// The command: what it says at once. The rest comes to the terminal later.
pub fn why() -> String {
    if RUNNING.swap(true, Relaxed) {
        return String::from("CPU WHY: measuring already");
    }
    crate::task::PENDING_SPAWNS.lock().push(crate::task::Task::new(async {
        SleepFuture::new(SETTLE_MS).await;
        let a = read();
        SleepFuture::new(MEASURE_MS).await;
        let b = read();
        let mut out = describe("As it is", &a, &b, true);
        if crate::drivers::audio::pause_silence() {
            out.extend(measure("Sound card stopped").await);
            crate::drivers::audio::resume_silence();
        } else {
            out.push(String::from("Sound card: there is none, or it plays something, so not tried without"));
        }
        out.extend(limits());
        out.extend(sata_links().await);
        out.extend(try_screen().await);
        out.extend(try_sata().await);
        for l in &out {
            crate::serial_println!("[WHY] {}", l);
        }
        crate::task::terminal::show_later(out.into_iter().map(|l| format!("  {}", l)).collect());
        crate::gui::pace::stir();
        RUNNING.store(false, Relaxed);
    }));
    // (Three trials, and the short looks between.)
    format!("CPU WHY: measuring for up to {} seconds. Leave the mouse and keyboard alone.", (SETTLE_MS + 4 * MEASURE_MS + 5_000) / 1000)
}
