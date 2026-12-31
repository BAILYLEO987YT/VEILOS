// =============================================================================
// VEILOS: the power meter — watts, and how long the processor really sleeps
// =============================================================================
//
// Only reads. Intel processors count the energy they have used (RAPL): the
// whole package, its cores, and its graphics part; and for how long the whole
// package was in each of its sleep states (C2 to C10), which it reaches only
// once every core sleeps. The graphics part of the 6th to 10th generations
// counts how long it was in its own (RC6).
//
// `tick` reads them all every 2 s (sys/cooling.rs) and keeps a minute's, so
// that CPU can say what it was before anybody typed: typing wakes the PC.
//
// Which of these registers a processor has depends on its model, and reading
// one it lacks is a fault. `try_rdmsr` makes that None (the general protection
// handler resumes at `fixup_for`), so there is no list of models here to be
// wrong. They all read 0 in an emulator: no unit, no meter.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use spin::Mutex;

const MSR_RAPL_POWER_UNIT: u32 = 0x606;
/// The package, its cores, its graphics part.
const ENERGY: [u32; 3] = [0x611, 0x639, 0x641];
/// The package's time in each sleep state, at the TSC's rate.
const PACKAGE_SLEEP: [(u8, u32); 7] = [(2, 0x60D), (3, 0x3F8), (6, 0x3F9), (7, 0x3FA), (8, 0x630), (9, 0x631), (10, 0x632)];
/// The graphics part's time in RC6, in 1.28 us, on the models below.
const RC6_TIME: u64 = 0x13_8108;
const GEN9: [u32; 6] = [0x4E, 0x5E, 0x8E, 0x9E, 0xA5, 0xA6];
/// Silvermont Atoms count energy in other units.
const OTHER_UNITS: [u32; 5] = [0x37, 0x4A, 0x4D, 0x5A, 0x5D];

/// How long readings are kept, and the longest gap between two: the 32-bit
/// counters must not go round in it, and across a sleep they start again.
const KEPT_MS: u64 = 60_000;
const GAP_MS: u64 = 20_000;

/// RDMSR; 0, or 1 if the processor has no such register.
#[unsafe(naked)]
unsafe extern "C" fn rdmsr_raw(_msr: u32, _out: *mut u64) -> u64 {
    core::arch::naked_asm!(
        "mov ecx, edi",
        // The test's: a fault like a missing register's, which QEMU never gives.
        #[cfg(feature = "power-test")]
        "mov rcx, 0x8000000000000000",
        ".globl veil_try_rdmsr",
        "veil_try_rdmsr:",
        #[cfg(not(feature = "power-test"))]
        "rdmsr",
        #[cfg(feature = "power-test")]
        "mov rax, qword ptr [rcx]",
        "shl rdx, 32",
        "or rax, rdx",
        "mov qword ptr [rsi], rax",
        "xor eax, eax",
        "ret",
        ".globl veil_try_rdmsr_fixup",
        "veil_try_rdmsr_fixup:",
        "mov eax, 1",
        "ret",
    )
}

unsafe extern "C" {
    static veil_try_rdmsr: u8;
    static veil_try_rdmsr_fixup: u8;
}

/// Where a general protection fault at `rip` goes on, if it's `try_rdmsr`'s.
pub fn fixup_for(rip: u64) -> Option<u64> {
    (rip == &raw const veil_try_rdmsr as u64).then_some(&raw const veil_try_rdmsr_fixup as u64)
}

/// A model-specific register, if this processor has it.
pub fn try_rdmsr(msr: u32) -> Option<u64> {
    #[cfg(feature = "power-test")]
    if let Some(v) = made_up(msr) {
        return Some(v);
    }
    let mut v = 0u64;
    // SAFETY: reading changes nothing, and a missing one is caught.
    (unsafe { rdmsr_raw(msr, &mut v) } == 0).then_some(v)
}

/// A processor at 5 W, 1.5 of it the cores', which sleeps 85% of the time.
#[cfg(feature = "power-test")]
fn made_up(msr: u32) -> Option<u64> {
    let ms = crate::arch::time::now_ms();
    let tsc = crate::arch::time::rdtsc();
    Some(match msr {
        MSR_RAPL_POWER_UNIT => 0xA_0E03,
        0x611 => (ms * 5 * 16384 / 1000) as u32 as u64,
        0x639 => (ms * 3 * 16384 / 2000) as u32 as u64,
        0x60D => tsc / 100 * 3,
        0x3F9 | CORE_C6 => tsc / 100 * 82,
        _ => return None,
    })
}

/// Family 6's model number; 0 for others and other makers.
pub(super) fn intel_model() -> u32 {
    if cfg!(feature = "power-test") {
        return 0x5E;
    }
    use core::arch::x86_64::__cpuid;
    let v = __cpuid(0);
    let a = __cpuid(1).eax;
    if v.ebx != 0x756E_6547 || (a >> 8) & 0xF != 6 {
        return 0;
    }
    (a >> 4) & 0xF | (a >> 12) & 0xF0
}

#[derive(Clone, Copy, Default)]
pub struct Sample {
    ms: u64,
    tsc: u64,
    energy: [Option<u32>; 3],
    asleep: [Option<u64>; 7],
    rc6: Option<u32>,
}

/// What this processor has, found at the first reading.
struct Meter {
    /// Energy is counted in 1/2^unit joules.
    unit: u32,
    energy: [bool; 3],
    asleep: [bool; 7],
    /// Where RC6_TIME is mapped (0: not on this PC).
    rc6: u64,
    kept: VecDeque<Sample>,
}

static METER: Mutex<Option<Meter>> = Mutex::new(None);

fn find() -> Meter {
    let mut m = Meter { unit: 0, energy: [false; 3], asleep: [false; 7], rc6: 0, kept: VecDeque::new() };
    let model = intel_model();
    if model == 0 || OTHER_UNITS.contains(&model) {
        return m;
    }
    m.unit = try_rdmsr(MSR_RAPL_POWER_UNIT).map_or(0, |v| (v >> 8) as u32 & 0x1F);
    if m.unit == 0 {
        return m;
    }
    m.energy = ENERGY.map(|r| try_rdmsr(r).is_some());
    m.asleep = PACKAGE_SLEEP.map(|(_, r)| try_rdmsr(r).is_some());
    if GEN9.contains(&model) {
        m.rc6 = rc6_address().unwrap_or(0);
    }
    m
}

/// The built-in graphics' RC6 counter, if the device is there and on.
fn rc6_address() -> Option<u64> {
    use crate::hal::pci::PowerState;
    let devices = crate::hal::devices();
    let d = devices.iter().find(|d| {
        d.class == crate::hal::DeviceClass::Display && d.pci.vendor_id == 0x8086 && d.pci.bus == 0 && d.state != crate::hal::DeviceState::Removed
    })?;
    let command = d.pci.command();
    if command == 0xFFFF || command & 2 == 0 || d.pci.power_state().is_some_and(|p| p != PowerState::D0) {
        return None;
    }
    let bar = d.pci.bar(0);
    if bar.size <= RC6_TIME + 4 {
        return None;
    }
    let at = crate::mm::memory::get_phys_mem_offset().as_u64() + bar.mem_base()? + RC6_TIME;
    crate::mm::memory::is_mapped(at).then_some(at)
}

impl Meter {
    fn read(&self) -> Sample {
        let mut s = Sample { ms: crate::arch::time::now_ms(), tsc: crate::arch::time::rdtsc(), ..Default::default() };
        for (i, r) in ENERGY.iter().enumerate().filter(|(i, _)| self.energy[*i]) {
            s.energy[i] = try_rdmsr(*r).map(|v| v as u32);
        }
        for (i, (_, r)) in PACKAGE_SLEEP.iter().enumerate().filter(|(i, _)| self.asleep[*i]) {
            s.asleep[i] = try_rdmsr(*r);
        }
        if self.rc6 != 0 {
            // SAFETY: `rc6_address` checked it; reading it changes nothing.
            s.rc6 = Some(unsafe { core::ptr::read_volatile(self.rc6 as *const u32) });
        }
        s
    }
}

/// Take a reading (every 2 s, sys/cooling.rs).
pub fn tick() {
    let mut meter = METER.lock();
    let m = meter.get_or_insert_with(find);
    if m.unit == 0 {
        return;
    }
    let s = m.read();
    if m.kept.back().is_some_and(|l| s.ms.saturating_sub(l.ms) > GAP_MS || s.tsc < l.tsc) {
        m.kept.clear();
    }
    while m.kept.front().is_some_and(|f| s.ms.saturating_sub(f.ms) > KEPT_MS) {
        m.kept.pop_front();
    }
    m.kept.push_back(s);
}

/// A reading now, if there is a meter.
pub fn now() -> Option<Sample> {
    METER.lock().as_ref().filter(|m| m.unit != 0).map(|m| m.read())
}

/// Between two of `now`'s: "8.2 W, asleep 71% (C2 71%)".
pub fn brief(a: &Sample, b: &Sample) -> Option<String> {
    let unit = METER.lock().as_ref()?.unit;
    let s = between(a, b, unit)?;
    let mut out = s.mw[0].map_or_else(String::new, |mw| format!("{}, ", watts(mw)));
    out += &format!("asleep {}%", s.asleep.iter().flatten().sum::<u64>().min(100));
    let states = sleep_states(&s);
    if !states.is_empty() {
        out += &format!(" ({})", states.join(", "));
    }
    Some(out)
}

fn sleep_states(s: &Span) -> Vec<String> {
    PACKAGE_SLEEP.iter().zip(s.asleep).filter_map(|((c, _), p)| p.filter(|&p| p > 0).map(|p| format!("C{} {}%", c, p))).collect()
}

/// How deep the firmware lets the whole processor sleep. The names are the
/// 6th to 10th generations' (as Linux's turbostat has them).
pub fn firmware_limit() -> Option<String> {
    const MSR_PKG_CST_CONFIG_CONTROL: u32 = 0xE2;
    const DEEPEST: [&str; 9] = ["C0 (no sleep)", "C2", "C3", "C6", "C7", "C7", "C8", "C9", "no limit"];
    if !GEN9.contains(&intel_model()) {
        return None;
    }
    let v = try_rdmsr(MSR_PKG_CST_CONFIG_CONTROL)?;
    let deepest = DEEPEST.get(v as usize & 0xF).copied().unwrap_or("unknown");
    Some(format!("Firmware's limit on the whole processor's sleep: {}{} ({:#x})", deepest, if v & 1 << 15 != 0 { ", locked" } else { "" }, v))
}

/// Between two readings.
struct Span {
    ms: u64,
    /// Milliwatts, as `ENERGY`.
    mw: [Option<u64>; 3],
    /// Percent of the time, as `PACKAGE_SLEEP`.
    asleep: [Option<u64>; 7],
    rc6: Option<u64>,
}

fn between(a: &Sample, b: &Sample, unit: u32) -> Option<Span> {
    let ms = b.ms.checked_sub(a.ms).filter(|&ms| ms > 0)?;
    let tsc = b.tsc.checked_sub(a.tsc).filter(|&t| t > 0)?;
    let mut s = Span { ms, mw: [None; 3], asleep: [None; 7], rc6: None };
    for i in 0..3 {
        s.mw[i] = a.energy[i].zip(b.energy[i]).map(|(a, b)| ((b.wrapping_sub(a) as u128 * 1_000_000 >> unit) / ms as u128) as u64);
    }
    for i in 0..7 {
        s.asleep[i] = a.asleep[i].zip(b.asleep[i]).map(|(a, b)| (b.wrapping_sub(a) as u128 * 100 / tsc as u128).min(100) as u64);
    }
    s.rc6 = a.rc6.zip(b.rc6).map(|(a, b)| (b.wrapping_sub(a) as u64 * 128 / (ms * 1000)).min(100));
    Some(s)
}

fn watts(mw: u64) -> String {
    format!("{}.{} W", (mw + 50) / 1000, (mw + 50) / 100 % 10)
}

/// For CPU: the power now and over the last minute, and the sleep over that.
pub fn report() -> Vec<String> {
    let (first, before, last, unit) = {
        let meter = METER.lock();
        match meter.as_ref() {
            Some(m) if m.unit != 0 && m.kept.len() >= 2 => (m.kept[0], m.kept[m.kept.len() - 2], m.kept[m.kept.len() - 1], m.unit),
            Some(m) if m.unit != 0 => return alloc::vec![String::from("Power: measuring, ask again in a few seconds")],
            _ => return alloc::vec![String::from("Power: this processor has no meter VEILOS can read")],
        }
    };
    let (Some(all), Some(now)) = (between(&first, &last, unit), between(&before, &last, unit)) else { return Vec::new() };
    let over = format!("last {} s", (all.ms + 500) / 1000);
    let mut out = Vec::new();
    if let (Some(n), Some(a)) = (now.mw[0], all.mw[0]) {
        let mut line = format!("Power: {} now, {} over the {}", watts(n), watts(a), over);
        let parts: Vec<String> = [("cores", all.mw[1]), ("graphics part", all.mw[2])]
            .iter().filter_map(|(what, mw)| mw.map(|mw| format!("{} {}", what, watts(mw)))).collect();
        if !parts.is_empty() {
            line += &format!(" ({})", parts.join(", "));
        }
        out.push(line);
    }
    if all.asleep.iter().any(|p| p.is_some()) {
        let states = sleep_states(&all);
        let total: u64 = all.asleep.iter().flatten().sum::<u64>().min(100);
        let states = if states.is_empty() { String::new() } else { format!(": {}", states.join(", ")) };
        out.push(format!("Whole processor asleep {}% of the {}{}", total, over, states));
    }
    if let Some(p) = all.rc6 {
        out.push(format!("Built-in graphics asleep (RC6) {}% of the {}", p, over));
    }
    out
}

// -----| each CPU's own deep sleep |-----

const CORE_C6: u32 = 0x3FD;
const CORE_C7: u32 = 0x3FE;
/// Which of the two there are: bits 0 and 1; bit 7 once it was looked at.
static CORE_SLEEP: AtomicU32 = AtomicU32::new(0);

/// How long this CPU's core has been in C6 or deeper, at the TSC's rate.
/// None: it doesn't say. From its timer interrupt (cpupower::sample).
pub fn core_deep_sleep() -> Option<u64> {
    let mut has = CORE_SLEEP.load(Ordering::Relaxed);
    if has == 0 {
        has = 0x80;
        if intel_model() != 0 {
            has |= try_rdmsr(CORE_C6).is_some() as u32 | (try_rdmsr(CORE_C7).is_some() as u32) << 1;
        }
        CORE_SLEEP.store(has, Ordering::Relaxed);
    }
    if has & 3 == 0 {
        return None;
    }
    let read = |bit: u32, msr: u32| if has & bit != 0 { try_rdmsr(msr).unwrap_or(0) } else { 0 };
    Some(read(1, CORE_C6).wrapping_add(read(2, CORE_C7)))
}
