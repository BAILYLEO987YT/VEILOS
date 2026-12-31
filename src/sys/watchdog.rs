// -----| The hang watchdog |-----
//
// The BSP (CPU 0) runs the desktop: the executor's loop (the mouse,
// keyboard and windows) and the 1 ms timer interrupt (the scheduler, USB,
// sleeps, the clocks drivers read). Two things there freeze the whole PC,
// with nothing on the screen and nothing in a log, as a vendor driver
// starting its GPU did on the test PC:
//
//   * Code on CPU 0 that never gives the CPU back. Kernel threads aren't
//     preempted (kthread.rs), so a driver busy-polling its device in its
//     own thread keeps the executor from running, timer or no timer.
//   * Code that holds the timer off: interrupts off, or a Windows driver
//     at DISPATCH_LEVEL or above (CR8 masks the timer's vector there).
//
// CPU 1 watches both from its own tick:
//
//   * While the BSP misses timer ticks, CPU 1 keeps KUSER_SHARED_DATA's
//     clocks going, as Windows' clock interrupt (above DISPATCH_LEVEL)
//     would: a driver waiting with a timeout reads its time there, and
//     with the clock stopped its wait would never time out.
//   * After 20 s with no timer tick, it sends the BSP an NMI, which no
//     interrupt flag or IRQL holds off, and the BSP panics, saying where it
//     was stuck.
//   * After 20 s with no pass of the executor's loop, it samples where the
//     BSP is every 5 s (an NMI the BSP answers without taking any lock) and
//     logs it. After 60 s, if the BSP is in a driver, the NMI panics it.
//     Elsewhere (VEILOS's own long work) it only goes on logging.
//
// The panic shows the crash screen and saves /var/log/crash.log (crash.rs),
// with the kernel log's end (the samples too) and, while DRIVER TRACE is
// on, the driver's last calls. One CPU has no one to watch it.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Time without a BSP timer tick that counts as a hang.
const HANG_MS: u64 = 20_000;
/// Time without one before CPU 1 keeps the shared clocks going.
const CLOCK_MS: u64 = 5;
/// Time without a pass of the executor before sampling starts, between
/// samples, and before one in a driver ends it.
const STARVED_MS: u64 = 20_000;
const SAMPLE_EVERY_MS: u64 = 5_000;
const STARVED_STOP_MS: u64 = 60_000;

/// Passes of the executor's loop (`executor_beat`).
static BEATS: AtomicU64 = AtomicU64::new(0);

/// What CPU 1 last saw of each (the count, and when it changed by CPU 1's
/// clock in ms).
static SEEN: AtomicU64 = AtomicU64::new(0);
static CHANGED: AtomicU64 = AtomicU64::new(0);
static BEAT_SEEN: AtomicU64 = AtomicU64::new(0);
static BEAT_CHANGED: AtomicU64 = AtomicU64::new(0);
/// When the last sample was asked for, and how many were logged in this
/// stall.
static SAMPLED_AT: AtomicU64 = AtomicU64::new(0);
static SAMPLES: AtomicU64 = AtomicU64::new(0);

/// The NMI was sent to stop the BSP (its NMI handler checks it), and why:
/// false for no timer tick, true for a driver keeping the CPU.
static HUNG: AtomicBool = AtomicBool::new(false);
static IN_DRIVER: AtomicBool = AtomicBool::new(false);

/// A sample asked for, and the BSP's answer: where it was, the interrupted
/// RFLAGS, its IRQL and the driver addresses on its stack.
static SAMPLE_ASKED: AtomicBool = AtomicBool::new(false);
static SAMPLE_SEQ: AtomicU64 = AtomicU64::new(0);
static SAMPLE_SHOWN: AtomicU64 = AtomicU64::new(0);
static SAMPLE_RIP: AtomicU64 = AtomicU64::new(0);
static SAMPLE_FLAGS: AtomicU64 = AtomicU64::new(0);
static SAMPLE_IRQL: AtomicU64 = AtomicU64::new(0);
const STACK_N: usize = 12;
#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);
static SAMPLE_STACK: [AtomicU64; STACK_N] = [ZERO; STACK_N];
static SAMPLE_STACK_N: AtomicU64 = AtomicU64::new(0);
/// The sampled stack itself, from the interrupted RSP up: what a stalled
/// driver keeps in its callee-saved registers (pointers to what it's
/// polling) is in there.
const RAW_N: usize = 160;
static SAMPLE_RSP: AtomicU64 = AtomicU64::new(0);
static SAMPLE_RAW: [AtomicU64; RAW_N] = [ZERO; RAW_N];
static SAMPLE_RAW_N: AtomicU64 = AtomicU64::new(0);

/// CRASH BUSY DRIVER (terminal.rs): count CPU 0 as in a driver, to test
/// the stop.
pub static TEST_AS_DRIVER: AtomicBool = AtomicBool::new(false);

/// CRASH BUSY DEAF: CPU 0 ignores the watchdog's NMIs, as one stuck on a
/// device access can't take them, to test CPU 1 stopping the system.
pub static TEST_DEAF: AtomicBool = AtomicBool::new(false);

/// CPU 0 waits for a key with interrupts off, on purpose (power.rs): the
/// message it shows isn't to become a crash after `HANG_MS`.
static WAITING: AtomicBool = AtomicBool::new(false);

/// CPU 0, about to wait for a key and then restart.
pub fn waiting_for_key() {
    WAITING.store(true, Ordering::Relaxed);
}

/// From each pass of the executor's loop (the BSP).
pub fn executor_beat() {
    BEATS.fetch_add(1, Ordering::Relaxed);
}

/// When CPU 1 sent the NMI that stops the BSP, and when it asked for the
/// sample still unanswered (0: none).
static STOP_SENT: AtomicU64 = AtomicU64::new(0);
static ASKED_AT: AtomicU64 = AtomicU64::new(0);
/// An NMI the BSP doesn't answer in this long: it is stuck past what an
/// NMI reaches (a device read that never completes), and CPU 1 stops the
/// system itself.
const NO_ANSWER_MS: u64 = 2_000;
/// When the banner was last drawn.
static BANNER_AT: AtomicU64 = AtomicU64::new(0);

/// CPU 1, about to rest (arch/rest.rs): is it to keep looking every
/// millisecond, because the BSP seems stuck? A BSP that has nothing to do
/// still ticks every 20 ms.
pub fn suspicious() -> bool {
    const LATE_MS: u64 = 100;
    let now = crate::arch::time::now_ms();
    let late = |same: bool, since: &AtomicU64| same && now.saturating_sub(since.load(Ordering::Relaxed)) >= LATE_MS;
    HUNG.load(Ordering::Relaxed)
        || SAMPLE_ASKED.load(Ordering::Relaxed)
        || late(crate::arch::interrupts::bsp_timer_irqs() == SEEN.load(Ordering::Relaxed), &CHANGED)
        || late(BEATS.load(Ordering::Relaxed) == BEAT_SEEN.load(Ordering::Relaxed), &BEAT_CHANGED)
}

/// From every AP's timer interrupt; only CPU 1 watches.
pub fn ap_tick() {
    if crate::arch::smp::cpu_index() != 1 || crate::sys::crash::stopping() {
        return;
    }
    let ticks = crate::arch::interrupts::bsp_timer_irqs();
    let now = crate::arch::time::now_ms();
    crate::sys::update::watch(now);
    if ticks == 0 || WAITING.load(Ordering::Relaxed) {
        return; // the BSP's timer hasn't started, or it stopped on purpose
    }
    // Told to stop and hasn't: CPU 0 can't take the NMI. Stop from here.
    if HUNG.load(Ordering::Relaxed) {
        if now.saturating_sub(STOP_SENT.load(Ordering::Relaxed)) >= NO_ANSWER_MS {
            stuck_past_nmi(now);
        }
        return;
    }
    let asked = ASKED_AT.load(Ordering::Relaxed);
    if asked != 0 && SAMPLE_ASKED.load(Ordering::Acquire) && now.saturating_sub(asked) >= NO_ANSWER_MS {
        stuck_past_nmi(now);
    }
    show_sample();
    banner(now);

    // The timer.
    if ticks != SEEN.load(Ordering::Relaxed) {
        SEEN.store(ticks, Ordering::Relaxed);
        CHANGED.store(now, Ordering::Relaxed);
    } else {
        let stalled = now.saturating_sub(CHANGED.load(Ordering::Relaxed));
        if stalled >= CLOCK_MS {
            crate::nt::kusd::tick(now);
        }
        if stalled >= HANG_MS {
            crate::serial_println!("[WATCHDOG] CPU 0 has taken no timer interrupt for {} s: stopping it with an NMI", stalled / 1000);
            stop_bsp(false);
            return;
        }
    }

    // The executor.
    let beats = BEATS.load(Ordering::Relaxed);
    if beats == 0 {
        return; // not running yet
    }
    if beats != BEAT_SEEN.load(Ordering::Relaxed) {
        BEAT_SEEN.store(beats, Ordering::Relaxed);
        BEAT_CHANGED.store(now, Ordering::Relaxed);
        ASKED_AT.store(0, Ordering::Relaxed);
        if SAMPLES.swap(0, Ordering::Relaxed) > 0 {
            crate::serial_println!("[WATCHDOG] the desktop runs on CPU 0 again");
        }
        return;
    }
    let starved = now.saturating_sub(BEAT_CHANGED.load(Ordering::Relaxed));
    if starved < STARVED_MS {
        return;
    }
    // Stop it once a sample taken this late put it in a driver.
    // In a driver, or in VEILOS on a driver's behalf (one is on the stack:
    // the PC's hang sat in VEILOS functions NVIDIA called).
    let in_driver = crate::nt::ntos::seh::in_driver(SAMPLE_RIP.load(Ordering::Relaxed))
        || SAMPLE_STACK_N.load(Ordering::Relaxed) > 0
        || TEST_AS_DRIVER.load(Ordering::Relaxed);
    if starved >= STARVED_STOP_MS && SAMPLES.load(Ordering::Relaxed) > 0 && in_driver {
        crate::serial_println!("[WATCHDOG] CPU 0 has been in a driver for {} s without the desktop getting a turn: stopping it", starved / 1000);
        stop_bsp(true);
        return;
    }
    if now.saturating_sub(SAMPLED_AT.load(Ordering::Relaxed)) >= SAMPLE_EVERY_MS {
        SAMPLED_AT.store(now, Ordering::Relaxed);
        if SAMPLES.load(Ordering::Relaxed) == 0 {
            crate::serial_println!("[WATCHDOG] the desktop hasn't run on CPU 0 for {} s: sampling where CPU 0 is", starved / 1000);
        }
        ASKED_AT.store(now, Ordering::Relaxed);
        SAMPLE_ASKED.store(true, Ordering::Release);
        crate::arch::smp::nmi_bsp();
    }
}

fn stop_bsp(in_driver: bool) {
    IN_DRIVER.store(in_driver, Ordering::Relaxed);
    STOP_SENT.store(crate::arch::time::now_ms(), Ordering::Relaxed);
    HUNG.store(true, Ordering::Release);
    crate::arch::smp::nmi_bsp();
}

/// CPU 1: CPU 0 didn't answer an NMI. Say what is known and panic here
/// (crash.rs stops the other CPUs, paints the screen, saves the report).
fn stuck_past_nmi(now: u64) -> ! {
    let mut at = Line::new();
    let seen = SAMPLE_SEQ.load(Ordering::Acquire) > 0;
    if seen {
        let _ = crate::nt::ntos::seh::write_address(&mut at, SAMPLE_RIP.load(Ordering::Relaxed));
    } else {
        let _ = core::fmt::Write::write_str(&mut at, "no sample");
    }
    let beat = now.saturating_sub(BEAT_CHANGED.load(Ordering::Relaxed)) / 1000;
    let tick = now.saturating_sub(CHANGED.load(Ordering::Relaxed)) / 1000;
    if seen {
        // The kernel's return addresses among the sample's stack words (the
        // report's log tail keeps them): who called what it was in.
        let mut l = Line::new();
        let _ = core::fmt::Write::write_str(&mut l, "[WATCHDOG] the sample's stack, kernel code:");
        let n = (SAMPLE_RAW_N.load(Ordering::Relaxed) as usize).min(RAW_N);
        let mut shown = 0;
        for w in SAMPLE_RAW[..n].iter().map(|w| w.load(Ordering::Relaxed)) {
            if (0xffff_ffff_8000_0000..0xffff_ffff_8100_0000).contains(&w) && shown < 14 {
                let _ = core::fmt::Write::write_fmt(&mut l, format_args!(" {:x}", w & 0xff_ffff));
                shown += 1;
            }
        }
        crate::serial_println!("{}", l.as_str());
    }
    panic!(
        "hang: CPU 0 doesn't answer an NMI (stuck on a device access?); the desktop last ran {} s ago, its timer {} s ago; its last sample was at {}",
        beat, tick, at.as_str()
    );
}

/// CPU 1, once a second while CPU 0 is stuck: a line across the top of the
/// screen, for a PC with no serial cable (a photo of it tells whether the
/// watchdog is alive and where CPU 0 is).
fn banner(now: u64) {
    let beat = now.saturating_sub(BEAT_CHANGED.load(Ordering::Relaxed));
    let tick = now.saturating_sub(CHANGED.load(Ordering::Relaxed));
    let stalled = beat.max(tick);
    if stalled < 5_000 || BEATS.load(Ordering::Relaxed) == 0 || now.saturating_sub(BANNER_AT.load(Ordering::Relaxed)) < 1_000 {
        return;
    }
    BANNER_AT.store(now, Ordering::Relaxed);
    let mut l = Line::new();
    use core::fmt::Write;
    let _ = write!(l, "WATCHDOG (CPU 1): desktop stalled {} s, CPU 0 timer stalled {} s", beat / 1000, tick / 1000);
    let mut l2 = Line::new();
    if SAMPLE_SEQ.load(Ordering::Relaxed) > 0 {
        let _ = l.write_str("; CPU 0 at ");
        let _ = crate::nt::ntos::seh::write_address(&mut l, SAMPLE_RIP.load(Ordering::Relaxed));
        let _ = write!(l, " IRQL {}", SAMPLE_IRQL.load(Ordering::Relaxed));
        // The driver frames nearest the top of its stack.
        let n = (SAMPLE_STACK_N.load(Ordering::Relaxed) as usize).min(3);
        if n > 0 {
            let _ = l2.write_str("driver on its stack:");
            for f in &SAMPLE_STACK[..n] {
                let _ = l2.write_str(" ");
                let _ = crate::nt::ntos::seh::write_address(&mut l2, f.load(Ordering::Relaxed));
            }
            let _ = l2.write_str("; ");
        }
    }
    // What the driver called last, and how many calls so far (two photos
    // a few seconds apart tell whether it is going round in a loop).
    crate::nt::ntos::calltrace::write_latest(&mut l2);
    crate::sys::crash::paint_banner(&[&l.b[..l.len], &l2.b[..l2.len]]);
}

/// CPU 1: log a sample the BSP took since the last one shown.
fn show_sample() {
    let seq = SAMPLE_SEQ.load(Ordering::Acquire);
    if seq == SAMPLE_SHOWN.swap(seq, Ordering::Relaxed) {
        return;
    }
    SAMPLES.fetch_add(1, Ordering::Relaxed);
    let mut at = Line::new();
    let _ = crate::nt::ntos::seh::write_address(&mut at, SAMPLE_RIP.load(Ordering::Relaxed));
    let flags = SAMPLE_FLAGS.load(Ordering::Relaxed);
    crate::serial_println!(
        "[WATCHDOG] sample {}: CPU 0 at {}, IRQL {}, interrupts {}",
        seq, at.as_str(), SAMPLE_IRQL.load(Ordering::Relaxed), if flags & (1 << 9) != 0 { "on" } else { "off" }
    );
    let n = (SAMPLE_STACK_N.load(Ordering::Relaxed) as usize).min(STACK_N);
    for f in &SAMPLE_STACK[..n] {
        let mut l = Line::new();
        let _ = crate::nt::ntos::seh::write_address(&mut l, f.load(Ordering::Relaxed));
        crate::serial_println!("[WATCHDOG]   on its stack: {}", l.as_str());
    }
}

/// From the NMI handler: a sample CPU 1 asked for, on the BSP. Takes no
/// lock (the NMI may have stopped any holder): true if it was one.
pub fn take_sample(rip: u64, rsp: u64, flags: u64) -> bool {
    if crate::arch::smp::cpu_index() == 0 && TEST_DEAF.load(Ordering::Relaxed) && !crate::sys::crash::stopping() {
        return true; // CRASH BUSY DEAF: as if the NMI never got through
    }
    if crate::arch::smp::cpu_index() != SAMPLE_CPU.load(Ordering::Acquire) || !SAMPLE_ASKED.swap(false, Ordering::AcqRel) {
        return false;
    }
    SAMPLE_RIP.store(rip, Ordering::Relaxed);
    SAMPLE_FLAGS.store(flags, Ordering::Relaxed);
    SAMPLE_IRQL.store(crate::nt::ntos::ke::irql() as u64, Ordering::Relaxed);
    let mut frames = [0u64; STACK_N];
    let n = crate::nt::ntos::seh::scan_stack(rsp, &mut frames);
    for (i, f) in frames[..n].iter().enumerate() {
        SAMPLE_STACK[i].store(*f, Ordering::Relaxed);
    }
    SAMPLE_STACK_N.store(n as u64, Ordering::Relaxed);
    let mut raw = 0;
    let base = rsp & !7;
    while raw < RAW_N {
        let at = base + raw as u64 * 8;
        if (raw == 0 || at & 0xFFF == 0) && !crate::mm::memory::is_mapped(at) {
            break;
        }
        SAMPLE_RAW[raw].store(unsafe { core::ptr::read_volatile(at as *const u64) }, Ordering::Relaxed);
        raw += 1;
    }
    SAMPLE_RSP.store(base, Ordering::Relaxed);
    SAMPLE_RAW_N.store(raw as u64, Ordering::Relaxed);
    SAMPLE_SEQ.fetch_add(1, Ordering::Release);
    true
}

/// The CPU a sample is asked of: the BSP, or `sample_cpu`'s.
static SAMPLE_CPU: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Where CPU `cpu` is now (from another CPU, with interrupts on): an NMI
/// it answers in the NMI handler, as the BSP's samples. (rip, IRQL, the
/// interrupted RFLAGS, driver addresses on its stack), or None if it
/// didn't answer in 50 ms (or a sample of the BSP is under way). For
/// DRIVER LOAD's log: where a driver's start-up thread is.
pub fn sample_cpu(cpu: usize) -> Option<(u64, u64, u64, alloc::vec::Vec<u64>)> {
    if cpu == crate::arch::smp::cpu_index() || SAMPLE_ASKED.load(Ordering::Acquire) || SAMPLES.load(Ordering::Relaxed) > 0 {
        return None;
    }
    let seq = SAMPLE_SEQ.load(Ordering::Acquire);
    SAMPLE_CPU.store(cpu, Ordering::Release);
    SAMPLE_ASKED.store(true, Ordering::Release);
    if !crate::arch::smp::nmi_cpu(cpu) {
        SAMPLE_ASKED.store(false, Ordering::Release);
        SAMPLE_CPU.store(0, Ordering::Release);
        return None;
    }
    let end = crate::arch::time::now_ms() + 50;
    while SAMPLE_SEQ.load(Ordering::Acquire) == seq && crate::arch::time::now_ms() < end {
        core::hint::spin_loop();
    }
    let got = SAMPLE_SEQ.load(Ordering::Acquire) != seq;
    SAMPLE_ASKED.store(false, Ordering::Release);
    SAMPLE_CPU.store(0, Ordering::Release);
    // The watchdog's own log isn't for this one.
    SAMPLE_SHOWN.store(SAMPLE_SEQ.load(Ordering::Acquire), Ordering::Relaxed);
    if !got {
        return None;
    }
    let n = (SAMPLE_STACK_N.load(Ordering::Relaxed) as usize).min(STACK_N);
    Some((
        SAMPLE_RIP.load(Ordering::Relaxed),
        SAMPLE_IRQL.load(Ordering::Relaxed),
        SAMPLE_FLAGS.load(Ordering::Relaxed),
        SAMPLE_STACK[..n].iter().map(|f| f.load(Ordering::Relaxed)).collect(),
    ))
}

/// The last sample's stack words: (the RSP they start at, the words).
pub fn sampled_stack() -> (u64, alloc::vec::Vec<u64>) {
    let n = (SAMPLE_RAW_N.load(Ordering::Relaxed) as usize).min(RAW_N);
    (SAMPLE_RSP.load(Ordering::Relaxed), SAMPLE_RAW[..n].iter().map(|w| w.load(Ordering::Relaxed)).collect())
}

/// From the NMI handler: true if this NMI is the watchdog's, for this CPU.
pub fn is_hang_nmi() -> bool {
    crate::arch::smp::cpu_index() == 0 && HUNG.load(Ordering::Acquire) && !TEST_DEAF.load(Ordering::Relaxed)
}

/// A line built without allocating (the NMI may have stopped the heap's
/// holder).
struct Line {
    b: [u8; 200],
    len: usize,
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let n = s.len().min(self.b.len() - self.len);
        self.b[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

impl Line {
    fn new() -> Self {
        Line { b: [0; 200], len: 0 }
    }
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("?")
    }
}

/// On the BSP, from the NMI handler: say where it was stuck and panic.
/// `flags` is the interrupted RFLAGS (bit 9: interrupts were on).
pub fn on_hang(rip: u64, rsp: u64, flags: u64) -> ! {
    crate::serial_sync();
    let irql = crate::nt::ntos::ke::irql();
    let mut at = Line::new();
    let _ = crate::nt::ntos::seh::write_address(&mut at, rip);
    crate::serial_println!(
        "[WATCHDOG] CPU 0 was at {}, IRQL {}, interrupts {}",
        at.as_str(), irql, if flags & (1 << 9) != 0 { "on" } else { "off" }
    );
    let mut frames = [0u64; 16];
    let n = crate::nt::ntos::seh::scan_stack(rsp, &mut frames);
    for &f in &frames[..n] {
        let mut l = Line::new();
        let _ = crate::nt::ntos::seh::write_address(&mut l, f);
        crate::serial_println!("[WATCHDOG]   on its stack: {}", l.as_str());
    }
    if IN_DRIVER.load(Ordering::Relaxed) {
        panic!("hang: a driver kept CPU 0 for {} s without the desktop getting a turn; it was at {} at IRQL {}", STARVED_STOP_MS / 1000, at.as_str(), irql);
    }
    panic!("hang: CPU 0 took no timer interrupt for {} s; it was at {} at IRQL {}", HANG_MS / 1000, at.as_str(), irql);
}

/// After S3: the clock jumped by the time asleep and the BSP's timer
/// stopped meanwhile; neither is a hang. Before CPU 1 runs again.
pub fn reset() {
    let now = crate::arch::time::now_ms();
    SEEN.store(crate::arch::interrupts::bsp_timer_irqs(), Ordering::Relaxed);
    CHANGED.store(now, Ordering::Relaxed);
    BEAT_SEEN.store(BEATS.load(Ordering::Relaxed), Ordering::Relaxed);
    BEAT_CHANGED.store(now, Ordering::Relaxed);
    ASKED_AT.store(0, Ordering::Relaxed);
    SAMPLED_AT.store(now, Ordering::Relaxed);
}
