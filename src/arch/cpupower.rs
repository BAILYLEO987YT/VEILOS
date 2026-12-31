// =============================================================================
// VEILOS: CPU power — speed (P-states), idle sleep (C-states), temperature
// =============================================================================
//
// Speed. On a CPU with hardware P-states (Intel Speed Shift, CPUID.06H:EAX[7],
// Skylake on), `init_cpu` turns them on (IA32_PM_ENABLE) and lets the CPU
// pick its own speed across the whole range IA32_HWP_CAPABILITIES gives,
// from the lowest ratio to the highest turbo one. How eager it is to speed up
// is a hint for each CPU (the energy preference), which the scheduler changes
// with what the CPU runs (`running`) and the power mode gives
// (powermode.rs). Without it the firmware's setting stays (no governor yet).
//
// Idle. `idle` replaces `sti; hlt` where a CPU has nothing to run: with
// MONITOR/MWAIT (CPUID.01H:ECX[3]) and an APIC timer that keeps running in
// deep C-states (ARAT, CPUID.06H:EAX[2]), MWAIT asks for the deepest core
// C-state up to C6 the CPU lists in CPUID leaf 5 (hint 0x20 on Skylake); the
// CPU demotes it itself when the firmware has capped C-states. ECX bit 0
// lets an interrupt wake it with interrupts masked, so the caller's
// cli-check-sleep stays race free: the interrupt is taken after the sti.
// HLT (C1) otherwise. A write to the line MONITOR watches ends the sleep too,
// so nothing else may be in it (`Watched`).
//
// Temperature. IA32_THERM_STATUS (per core) and IA32_PACKAGE_THERM_STATUS
// read degrees below TjMax (MSR_TEMPERATURE_TARGET); each CPU records its
// core's reading, and its APERF/MPERF speed, from its idle path at most
// twice a second. sys/cooling.rs warns when it is near TjMax (the CPU
// throttles there), and turns the PC off when the CPU says it can't go on.
// AMD's processors: amdtemp.rs.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use x86_64::registers::model_specific::Msr;

use crate::sys::heat::{Limits, Reading};

const IA32_MPERF: u32 = 0xE7;
const IA32_APERF: u32 = 0xE8;
const MSR_PLATFORM_INFO: u32 = 0xCE;
const IA32_THERM_STATUS: u32 = 0x19C;
const MSR_TEMPERATURE_TARGET: u32 = 0x1A2;
const IA32_PACKAGE_THERM_STATUS: u32 = 0x1B1;
const IA32_PM_ENABLE: u32 = 0x770;
const IA32_HWP_CAPABILITIES: u32 = 0x771;
const IA32_HWP_REQUEST: u32 = 0x774;

/// In both status registers: too hot to go on.
const CRITICAL: u64 = 1 << 4;

const MAX_CPUS: usize = 64;

/// What the CPUs that sleep watch (MONITOR), which nothing ever writes to: a
/// write anywhere in its cache line wakes them all. It fills whole lines of
/// its own, or the linker puts other variables beside it. (`WAKES` was, which
/// a CPU counts in as it goes to sleep: the CPUs woke each other 300 000 times
/// a second, and an idle PC ran at 70 degrees.)
#[repr(C, align(128))]
struct Watched([u8; WATCHED]);
const WATCHED: usize = 128;
const _: () = assert!(core::mem::size_of::<Watched>() == core::mem::align_of::<Watched>());
static LINE: Watched = Watched([0; WATCHED]);

/// What the BSP found (the same on every CPU).
static HWP: AtomicBool = AtomicBool::new(false);
/// It takes an energy preference (CPUID.06H:EAX[10]).
static PREFERENCE: AtomicBool = AtomicBool::new(false);
/// Per CPU: its IA32_HWP_CAPABILITIES (0: not started), whether it runs work
/// that can be gentle, and the IA32_HWP_REQUEST it was last given.
static CAPABILITIES: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static GENTLE: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
static REQUEST: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// MWAIT hint for idle, or u32::MAX for HLT.
static MWAIT_HINT: AtomicU32 = AtomicU32::new(u32::MAX);
static THERMAL: AtomicBool = AtomicBool::new(false);
static PACKAGE_THERMAL: AtomicBool = AtomicBool::new(false);
static TJMAX: AtomicI32 = AtomicI32::new(100);
/// Base (non-turbo) speed in MHz, from MSR_PLATFORM_INFO.
static BASE_MHZ: AtomicU32 = AtomicU32::new(0);
static APERF_MPERF: AtomicBool = AtomicBool::new(false);

/// Per CPU: core temperature (degrees C, i32::MIN unknown), its average
/// speed while running over the last sample (MHz), and the sample state.
static CORE_TEMP: [AtomicI32; MAX_CPUS] = [const { AtomicI32::new(i32::MIN) }; MAX_CPUS];
/// The CPUs that say they are too hot to go on (a bit each).
static CORE_CRITICAL: AtomicU64 = AtomicU64::new(0);
static CORE_MHZ: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
static LAST_SAMPLE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static LAST_APERF: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static LAST_MPERF: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static LAST_TSC: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// Percent of the time each CPU was running (not asleep), last half second.
static CORE_BUSY: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
/// And its core was in deep sleep (C6 or deeper); u32::MAX: it doesn't say.
static CORE_DEEP: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(u32::MAX) }; MAX_CPUS];
static LAST_DEEP: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

fn cpuid(leaf: u32) -> core::arch::x86_64::CpuidResult {
    unsafe { core::arch::x86_64::__cpuid_count(leaf, 0) }
}

fn rdmsr(msr: u32) -> u64 {
    unsafe { Msr::new(msr).read() }
}

fn wrmsr(msr: u32, v: u64) {
    unsafe { Msr::new(msr).write(v) }
}

/// Give the processor its hint.
fn hint(cpu: usize, wanted: u64) {
    if cfg!(feature = "power-test") {
        crate::serial_println!("[HINT] CPU {} {:#x}", cpu, wanted);
    } else {
        wrmsr(IA32_HWP_REQUEST, wanted);
    }
}

/// The test's processor (Cargo.toml, power-test): 100 to 3400 MHz, 4000 with
/// the turbo, as the test PC's.
#[cfg(feature = "power-test")]
fn made_up(cpu: usize) {
    HWP.store(true, Ordering::Relaxed);
    PREFERENCE.store(true, Ordering::Relaxed);
    CAPABILITIES[cpu].store(0x010C_2228, Ordering::Relaxed);
    tell(cpu);
}

fn is_intel() -> bool {
    let v = cpuid(0);
    (v.ebx, v.edx, v.ecx) == (0x756E_6547, 0x4965_6E69, 0x6C65_746E) // "GenuineIntel"
}

/// Every CPU, early (the BSP first, before the heap): find what the CPU
/// offers, turn on hardware P-states. Allocates nothing.
pub fn init_cpu(bsp: bool) {
    #[cfg(feature = "power-test")]
    made_up(if bsp { 0 } else { crate::arch::smp::cpu_index() });
    let max = cpuid(0).eax;
    if max < 6 || !is_intel() {
        return;
    }
    let pm = cpuid(6).eax;
    let ecx1 = cpuid(1).ecx;
    if bsp {
        THERMAL.store(pm & 1 != 0, Ordering::Relaxed);
        PACKAGE_THERMAL.store(pm & (1 << 6) != 0, Ordering::Relaxed);
        APERF_MPERF.store(cpuid(6).ecx & 1 != 0, Ordering::Relaxed);
        if pm & 1 != 0 {
            let t = ((rdmsr(MSR_TEMPERATURE_TARGET) >> 16) & 0xFF) as i32;
            if t > 0 {
                TJMAX.store(t, Ordering::Relaxed);
            }
        }
        // Family 6: MSR_PLATFORM_INFO's maximum non-turbo ratio, 100 MHz bus.
        let ratio = ((rdmsr(MSR_PLATFORM_INFO) >> 8) & 0xFF) as u32;
        BASE_MHZ.store(ratio * 100, Ordering::Relaxed);
        // Idle: the deepest core C-state up to C6 that leaf 5 lists.
        let arat = pm & (1 << 2) != 0;
        // (And if the line it watches, EBX bytes at most, is no longer than ours.)
        if ecx1 & (1 << 3) != 0 && arat && max >= 5 && (cpuid(5).ebx & 0xFFFF) as usize <= WATCHED {
            let substates = cpuid(5).edx;
            // Nibble n: sub-states of C(n); hint (n - 1) << 4.
            let deepest = (1..=3).rev().find(|&n| (substates >> (4 * n)) & 0xF != 0);
            if let Some(n) = deepest {
                MWAIT_HINT.store(((n - 1) << 4) as u32, Ordering::Relaxed);
            }
        }
    }
    if pm & (1 << 7) != 0 {
        // Hardware P-states: once on, only a reset turns them off.
        wrmsr(IA32_PM_ENABLE, 1);
        if bsp {
            HWP.store(true, Ordering::Relaxed);
            PREFERENCE.store(pm & (1 << 10) != 0, Ordering::Relaxed);
        }
        let cpu = if bsp { 0 } else { crate::arch::smp::cpu_index() };
        if cpu < MAX_CPUS {
            CAPABILITIES[cpu].store(rdmsr(IA32_HWP_CAPABILITIES), Ordering::Relaxed);
            // Waking from sleep, it has forgotten what it was told.
            REQUEST[cpu].store(0, Ordering::Relaxed);
            tell(cpu);
        }
    }
}

/// The IA32_HWP_REQUEST for a CPU with these capabilities: any speed from its
/// lowest up to its highest, or without `turbo` the one it can keep up
/// (guaranteed performance), and the energy preference.
fn request(capabilities: u64, preference: u8, turbo: bool) -> u64 {
    let (highest, guaranteed, lowest) = (capabilities & 0xFF, (capabilities >> 8) & 0xFF, (capabilities >> 24) & 0xFF);
    let top = if turbo || !(lowest.max(1)..=highest).contains(&guaranteed) { highest } else { guaranteed };
    lowest | top << 8 | (preference as u64) << 24
}

/// Give this CPU, `cpu`, the hint for what it runs, if that isn't what it has.
/// Interrupts are off.
fn tell(cpu: usize) {
    let capabilities = CAPABILITIES[cpu].load(Ordering::Relaxed);
    if capabilities == 0 {
        return;
    }
    let (preference, turbo) = super::powermode::hint(GENTLE[cpu].load(Ordering::Relaxed));
    let preference = if PREFERENCE.load(Ordering::Relaxed) { preference } else { 0 };
    let wanted = request(capabilities, preference, turbo);
    if REQUEST[cpu].swap(wanted, Ordering::Relaxed) != wanted {
        hint(cpu, wanted);
    }
}

/// From the scheduler, interrupts off: this CPU, `cpu`, goes on with a thread
/// whose work can be `gentle`, or not.
pub fn running(cpu: usize, gentle: bool) {
    if cpu < MAX_CPUS && GENTLE[cpu].swap(gentle, Ordering::Relaxed) != gentle {
        tell(cpu);
    }
}

/// The processor picks its speed by the hints given here.
pub fn takes_hints() -> bool {
    HWP.load(Ordering::Relaxed) && PREFERENCE.load(Ordering::Relaxed)
}

/// The base (non-turbo) clock in MHz, from MSR_PLATFORM_INFO (0 if unknown).
pub fn base_mhz() -> u32 {
    BASE_MHZ.load(Ordering::Relaxed)
}

/// One line on speed and idle.
pub fn summary() -> alloc::string::String {
    let hint = MWAIT_HINT.load(Ordering::Relaxed);
    let speed = if HWP.load(Ordering::Relaxed) {
        let r = REQUEST[0].load(Ordering::Relaxed);
        alloc::format!("hardware P-states {}-{} MHz, energy preference {:#x}", (r & 0xFF) * 100, ((r >> 8) & 0xFF) * 100, (r >> 24) & 0xFF)
    } else {
        alloc::string::String::from("speed left to the firmware (no hardware P-states)")
    };
    let idle = if hint == u32::MAX {
        alloc::string::String::from("idle HLT (C1)")
    } else {
        alloc::format!("idle MWAIT hint {:#04x} (C{})", hint, [1, 3, 6][(hint >> 4) as usize % 3])
    };
    alloc::format!("{}; {}; base {} MHz, TjMax {} C", speed, idle, BASE_MHZ.load(Ordering::Relaxed), TJMAX.load(Ordering::Relaxed))
}

/// Times each CPU woke from having nothing to do.
static WAKES: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// How often each online CPU has woken from having nothing to do, for
/// COUNTERS: each time costs power, and keeps the CPU out of deep sleep.
pub fn wakes() -> alloc::vec::Vec<(usize, u64)> {
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire) | 1;
    (0..MAX_CPUS).filter(|&c| online & (1 << c) != 0).map(|c| (c, WAKES[c].load(Ordering::Relaxed))).collect()
}

/// Sleep until an interrupt, with this CPU's timer tick stopped if nothing
/// needs it (arch/rest.rs). Called with interrupts disabled, after the
/// caller found nothing to do; returns with them enabled, the interrupt
/// handled. `soonest`: when the caller has something to do itself (TICKS).
pub fn idle(soonest: Option<u64>) {
    use crate::arch::rest::{self, Rest};
    use x86_64::instructions::interrupts;
    let resting = match rest::how_long(soonest) {
        Rest::Now => {
            interrupts::enable();
            return;
        }
        Rest::Tick => false,
        Rest::Until(t) => {
            rest::begin(t);
            true
        }
    };
    WAKES[crate::arch::smp::cpu_index().min(MAX_CPUS - 1)].fetch_add(1, Ordering::Relaxed);
    let hint = MWAIT_HINT.load(Ordering::Relaxed);
    if hint == u32::MAX {
        interrupts::enable_and_hlt();
        if resting {
            interrupts::without_interrupts(rest::end);
        }
        crate::sched::kthread::woke();
        return;
    }
    unsafe {
        core::arch::asm!("monitor", in("rax") LINE.0.as_ptr(), in("ecx") 0u32, in("edx") 0u32, options(nostack));
        core::arch::asm!("mwait", in("eax") hint, in("ecx") 1u32, options(nostack));
    }
    if resting {
        rest::end();
    }
    interrupts::enable();
    crate::sched::kthread::woke();
}

/// How long this CPU has run (not slept) since it started, at the TSC's rate,
/// if it counts that.
pub fn ran() -> Option<u64> {
    APERF_MPERF.load(Ordering::Relaxed).then(|| rdmsr(IA32_MPERF))
}

/// This CPU's temperature, speed and how busy it was, at most twice a
/// second: from its timer tick, so a CPU that never idles is measured too.
///
/// Also where a CPU takes up another power mode, or the battery.
pub fn sample() {
    let cpu = crate::arch::smp::cpu_index();
    if cpu < MAX_CPUS {
        tell(cpu);
    }
    if !THERMAL.load(Ordering::Relaxed) {
        return;
    }
    if cpu >= MAX_CPUS {
        return;
    }
    let now = crate::arch::time::now_ms();
    if now.saturating_sub(LAST_SAMPLE[cpu].load(Ordering::Relaxed)) < 500 {
        return;
    }
    LAST_SAMPLE[cpu].store(now, Ordering::Relaxed);
    let s = rdmsr(IA32_THERM_STATUS);
    if s & CRITICAL != 0 {
        CORE_CRITICAL.fetch_or(1 << cpu, Ordering::Relaxed);
    } else {
        CORE_CRITICAL.fetch_and(!(1 << cpu), Ordering::Relaxed);
    }
    if s & (1 << 31) != 0 {
        CORE_TEMP[cpu].store(TJMAX.load(Ordering::Relaxed) - ((s >> 16) & 0x7F) as i32, Ordering::Relaxed);
    }
    if APERF_MPERF.load(Ordering::Relaxed) {
        let (a, m) = (rdmsr(IA32_APERF), rdmsr(IA32_MPERF));
        let (da, dm) = (a.wrapping_sub(LAST_APERF[cpu].swap(a, Ordering::Relaxed)), m.wrapping_sub(LAST_MPERF[cpu].swap(m, Ordering::Relaxed)));
        if dm > 0 {
            CORE_MHZ[cpu].store((da as u128 * BASE_MHZ.load(Ordering::Relaxed) as u128 / dm as u128) as u32, Ordering::Relaxed);
        }
        // MPERF counts at the TSC's rate, only while the CPU runs (C0).
        let tsc = unsafe { core::arch::x86_64::_rdtsc() };
        let dt = tsc.wrapping_sub(LAST_TSC[cpu].swap(tsc, Ordering::Relaxed));
        if dt > 0 {
            CORE_BUSY[cpu].store((dm as u128 * 100 / dt as u128).min(100) as u32, Ordering::Relaxed);
            if let Some(deep) = super::meter::core_deep_sleep() {
                let slept = deep.wrapping_sub(LAST_DEEP[cpu].swap(deep, Ordering::Relaxed));
                CORE_DEEP[cpu].store((slept as u128 * 100 / dt as u128).min(100) as u32, Ordering::Relaxed);
            }
        }
    }
}

/// The package's temperature now (degrees C), if the CPU reports one;
/// else the hottest core's last reading, or an AMD processor's.
pub fn package_temp() -> Option<i32> {
    if PACKAGE_THERMAL.load(Ordering::Relaxed) {
        let s = rdmsr(IA32_PACKAGE_THERM_STATUS);
        return Some(TJMAX.load(Ordering::Relaxed) - ((s >> 16) & 0x7F) as i32);
    }
    CORE_TEMP.iter().map(|t| t.load(Ordering::Relaxed)).filter(|&t| t != i32::MIN).max().or_else(super::amdtemp::last)
}

/// Per CPU: (index, temperature, MHz while running, percent busy, percent in
/// deep sleep if it says) for those sampled.
pub fn cores() -> alloc::vec::Vec<(usize, i32, u32, u32, Option<u32>)> {
    (0..MAX_CPUS)
        .filter_map(|i| {
            let t = CORE_TEMP[i].load(Ordering::Relaxed);
            (t != i32::MIN).then(|| (i, t, CORE_MHZ[i].load(Ordering::Relaxed), CORE_BUSY[i].load(Ordering::Relaxed), Some(CORE_DEEP[i].load(Ordering::Relaxed)).filter(|&d| d != u32::MAX)))
        })
        .collect()
}

/// Whether the package is throttling now, or did since the last check (the
/// thermal status bit and its log, which is cleared by writing 0 to it; the
/// other log bits are written 1, which leaves them).
fn throttled() -> bool {
    if !PACKAGE_THERMAL.load(Ordering::Relaxed) {
        return false;
    }
    let s = rdmsr(IA32_PACKAGE_THERM_STATUS);
    if s & 2 != 0 {
        wrmsr(IA32_PACKAGE_THERM_STATUS, 0xAA8);
    }
    s & 3 != 0
}

/// Before the first `reading`: what `init_cpu` found, to the log (it runs
/// before the heap exists), and the CPU's own heat logs from before VEILOS
/// (the firmware, a previous boot) cleared.
pub fn start_watch() {
    crate::serial_println!("[CPUPOWER] {}", summary());
    if PACKAGE_THERMAL.load(Ordering::Relaxed) {
        wrmsr(IA32_PACKAGE_THERM_STATUS, 0);
    }
}

/// An Intel CPU's temperature for the heat watch (sys/cooling.rs), and its
/// limits: a warning from 10 degrees under TjMax, where it slows itself
/// down. It can stay at TjMax safely, and can't measure past it, so there is
/// no temperature to turn off at: it says itself when it is too hot to go on
/// (the critical temperature status, bit 4).
pub fn reading() -> Option<(Reading, Limits)> {
    if !THERMAL.load(Ordering::Relaxed) {
        return None;
    }
    let temp = package_temp()?;
    let critical = if PACKAGE_THERMAL.load(Ordering::Relaxed) {
        rdmsr(IA32_PACKAGE_THERM_STATUS) & CRITICAL != 0
    } else {
        CORE_CRITICAL.load(Ordering::Relaxed) != 0
    };
    let limits = Limits { warn: Some(TJMAX.load(Ordering::Relaxed) - 10), off: None };
    Some((Reading { temp, slowed: throttled(), critical }, limits))
}
