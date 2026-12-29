// =============================================================================
// VEILOS: resting — no timer tick on a CPU with nothing to do
// =============================================================================
//
// Every CPU used to take a timer interrupt every millisecond, busy or not, so
// none stayed asleep long enough to reach (and gain from) a deep C-state. Now
// a CPU about to sleep in its idle loop (the BSP's executor, an AP's
// `park_and_wait_for_work`) asks here how long nothing needs it:
//
//   * `Now`: something came in meanwhile. Don't sleep.
//   * `Tick`: something here is only found by looking, so the 1 ms tick stays.
//   * `Until(t)`: nothing before `t` (TICKS). The LAPIC timer is set to go off
//     once, then, instead of every millisecond.
//
// Any interrupt ends the rest. The 1 ms tick is back, and the clocks are right
// (`catch_up`), before anything but the interrupt's own handler runs: code
// outside the idle loops never sees a CPU without its tick.
//
// What a resting CPU must be woken for, by whoever does it (an interrupt sent
// to it stays pending while interrupts are off, so none is missed between the
// look here and the sleep):
//
//   * a thread of its own made ready: kthread::unblock, kill_where, spawn_*
//   * a batch for every CPU: workers::for_each
//   * a task of the executor: TaskWaker
//   * a thread that waits behind another on a busy CPU, which an idle AP is
//     to take over: kthread's lookout
//
// It needs a timer that runs on in every C-state (ARAT, CPUID.06H:EAX[2]) and
// a TSC and LAPIC timer whose rates are known. The BSP then ticks from its
// LAPIC timer too, rather than the PIT. Without them every CPU keeps ticking.

use core::sync::atomic::{AtomicBool, Ordering};

use super::{interrupts, smp, time};
use crate::sched::kthread::{self, Next};

/// The longest the BSP rests: it looks here for the power button, for USB
/// events whose interrupt was missed, and for serial output other CPUs queued.
const BSP_MAX_MS: u64 = 20;
/// The longest an AP rests: its temperature is read twice a second, from its
/// own timer interrupt (cpupower::sample).
pub const AP_MAX_MS: u64 = 501;

/// CPUs may rest.
static ALLOWED: AtomicBool = AtomicBool::new(false);
/// The BSP rests: its tick doesn't keep the clocks going.
static BSP_RESTS: AtomicBool = AtomicBool::new(false);

pub enum Rest {
    Now,
    Tick,
    Until(u64),
}

/// The timer keeps running in deep C-states (ARAT).
fn timer_always_runs() -> bool {
    use core::arch::x86_64::__cpuid;
    __cpuid(0).eax >= 6 && __cpuid(6).eax & (1 << 2) != 0
}

/// On the BSP, once its tick runs: let CPUs rest, if this PC's timers allow it.
pub fn init() {
    let why = if option_env!("VEILOS_NO_REST") == Some("1") {
        "turned off in this build"
    } else if !timer_always_runs() {
        "the CPU's timer may stop in deep sleep"
    } else if !time::is_calibrated() || !smp::lapic_timer_calibrated() {
        "a clock's rate isn't known"
    } else if !interrupts::tick_from_lapic() {
        "the first CPU's own timer doesn't tick"
    } else {
        ALLOWED.store(true, Ordering::Release);
        crate::serial_println!("[REST] CPUs with nothing to do stop their timer tick");
        return;
    };
    crate::serial_println!("[REST] every CPU keeps its 1 ms tick: {}", why);
}

/// CPUs rest on this PC.
pub fn allowed() -> bool {
    ALLOWED.load(Ordering::Acquire)
}

/// How long this CPU, about to sleep in its idle loop, may do so. Interrupts
/// are off, and stay so until it sleeps. `soonest`: when the caller has
/// something of its own to do (TICKS).
pub fn how_long(soonest: Option<u64>) -> Rest {
    if !allowed() {
        return Rest::Tick;
    }
    let cpu = smp::cpu_index();
    // Windows drivers count on the BSP's tick for their timers, and on CPU 1's
    // for the clocks they read while they hold the BSP's off (sys/watchdog).
    if cpu <= 1 && crate::nt::ntos::image::any_started() {
        return Rest::Tick;
    }
    let needs_tick = match cpu {
        0 => {
            crate::serial_waiting()
                || crate::sys::sampler::running()
                || crate::sys::debugger::profiling()
                || crate::drivers::audio::needs_tick()
                || crate::drivers::usb::needs_tick()
        }
        1 => crate::sys::watchdog::suspicious(),
        _ => false,
    };
    if needs_tick {
        return Rest::Tick;
    }
    interrupts::catch_up();
    let now = interrupts::TICKS.load(Ordering::Relaxed);
    let mut until = now + if cpu == 0 { BSP_MAX_MS } else { AP_MAX_MS };
    if let Some(t) = soonest {
        until = until.min(t);
    }
    match kthread::next_on(cpu, until) {
        Next::Now => return Rest::Now,
        Next::Look => return Rest::Tick,
        Next::At(t) => until = until.min(t),
    }
    if cpu != 0 {
        match kthread::keep_lookout(cpu, until) {
            Next::Now => return Rest::Now,
            Next::Look => return Rest::Tick,
            Next::At(t) => until = until.min(t),
        }
    }
    // The tick is due by then anyway.
    if until <= now + 1 { Rest::Tick } else { Rest::Until(until) }
}

/// Stop this CPU's tick: one interrupt, at `until` (TICKS). Interrupts off.
pub fn begin(until: u64) {
    if smp::cpu_index() == 0 {
        BSP_RESTS.store(true, Ordering::Release);
    }
    let us = (until * 1000).saturating_sub(time::now_us()).max(1);
    smp::timer_once(us);
}

/// The tick runs again and the clocks are right. Before anything else runs.
pub fn end() {
    smp::timer_every_ms();
    if smp::cpu_index() == 0 {
        BSP_RESTS.store(false, Ordering::Release);
        interrupts::catch_up();
    } else {
        keep_clocks();
    }
}

/// From the other CPUs' ticks: while the BSP rests, whoever is awake keeps the
/// clocks going that programs read.
pub fn keep_clocks() {
    if BSP_RESTS.load(Ordering::Acquire) {
        interrupts::catch_up();
    }
}
