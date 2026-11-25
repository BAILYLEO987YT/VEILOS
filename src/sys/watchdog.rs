// -----| The hang watchdog |-----
//
// The BSP (CPU 0) takes the 1 ms timer interrupt that drives everything
// interactive: the scheduler, the mouse and keyboard, USB, sleeps, the
// clocks drivers read. Code that stops it there (interrupts off, or a
// Windows driver spinning at DISPATCH_LEVEL or above, which CR8 masks the
// timer at) freezes the whole PC, with nothing on the screen and nothing
// in a log: a vendor driver waiting forever for its GPU did that on the
// test PC.
//
// CPU 1 watches the BSP's timer count from its own tick:
//
//   * While the BSP misses ticks, CPU 1 keeps KUSER_SHARED_DATA's clocks
//     going, as Windows' clock interrupt (above DISPATCH_LEVEL) would: a
//     driver waiting with a timeout reads its time there, and with the
//     clock stopped its wait would never time out.
//   * After 20 s without one, it sends the BSP an NMI, which no interrupt
//     flag or IRQL holds off. The BSP then panics, saying where it was
//     stuck (and in which driver): the crash screen and /var/log/crash.log
//     take it from there (crash.rs), with the kernel log's end and, while
//     DRIVER TRACE is on, the driver's last calls.
//
// One CPU has no one to watch it.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Time without a BSP tick that counts as a hang.
const HANG_MS: u64 = 20_000;
/// Time without one before CPU 1 keeps the shared clocks going.
const CLOCK_MS: u64 = 5;

/// The BSP's timer count CPU 1 last saw, and when it changed (CPU 1's
/// clock, in ms).
static SEEN: AtomicU64 = AtomicU64::new(0);
static CHANGED: AtomicU64 = AtomicU64::new(0);
/// The NMI was sent for a hang (the BSP's NMI handler checks it).
static HUNG: AtomicBool = AtomicBool::new(false);

/// From every AP's timer interrupt; only CPU 1 watches.
pub fn ap_tick() {
    if crate::arch::smp::cpu_index() != 1 || crate::sys::crash::stopping() {
        return;
    }
    let ticks = crate::arch::interrupts::bsp_timer_irqs();
    let now = crate::arch::time::now_ms();
    if ticks == 0 {
        return; // the BSP's timer hasn't started
    }
    if ticks != SEEN.load(Ordering::Relaxed) {
        SEEN.store(ticks, Ordering::Relaxed);
        CHANGED.store(now, Ordering::Relaxed);
        return;
    }
    let stalled = now.saturating_sub(CHANGED.load(Ordering::Relaxed));
    if stalled >= CLOCK_MS {
        crate::nt::kusd::tick(now);
    }
    if stalled >= HANG_MS && !HUNG.swap(true, Ordering::AcqRel) {
        crate::serial_println!("[WATCHDOG] CPU 0 has taken no timer interrupt for {} s: stopping it with an NMI", stalled / 1000);
        crate::arch::smp::nmi_bsp();
    }
}

/// From the NMI handler: true if this NMI is the watchdog's, for this CPU.
pub fn is_hang_nmi() -> bool {
    crate::arch::smp::cpu_index() == 0 && HUNG.load(Ordering::Acquire)
}

/// A line built without allocating (the NMI may have stopped the heap's
/// holder).
struct Line {
    b: [u8; 160],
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
        Line { b: [0; 160], len: 0 }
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
    panic!("hang: CPU 0 took no timer interrupt for {} s; it was at {} at IRQL {}", HANG_MS / 1000, at.as_str(), irql);
}
