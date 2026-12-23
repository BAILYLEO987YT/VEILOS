// -----| what each CPU is: core type, caches, features |-----
//
// The hardware view's CPU part (NATIVE_ABI_DESIGN.md §9, step N8). Each CPU
// describes itself, by CPUID run on that CPU, as it starts (`record`, from
// main.rs for the BSP and smp::ap_entry for each AP, before anything is
// allocated on it): on a hybrid CPU the answers differ from core to core
// (leaf 0x1A gives the core's type, and an efficiency-core cluster shares an
// L2 that a performance core doesn't), so the BSP can't ask for the others.
//
// - Core type: CPUID.7.0:EDX bit 15 says the CPU is hybrid; leaf 0x1A's
//   EAX[31:24] is then the type of the core it runs on (0x20 Intel Atom: an
//   efficiency core; 0x40 Intel Core: a performance core). Intel only:
//   AMD's mixed Zen/Zen-c parts report no core type this way, and their
//   cores run the same instructions, so they count as one kind here.
// - Caches: the deterministic cache leaf (4 on Intel, 0x8000001D on AMD
//   with TOPOEXT) gives each level's size and how many APIC ids share it;
//   CPUs whose APIC ids agree above that many bits share it.
// - Features: what a program on the CPU can use, so AVX and AVX-512 count
//   only where VEILOS saves their registers on a thread switch
//   (smp::XSAVE_MASK).
//
// No virtual machine in QEMU reports a hybrid CPU. To try placement on
// efficiency cores there, an admin can mark CPUs as efficiency cores with
// `HW SIMULATE` (terminal): every answer made from that map is flagged
// SIMULATED (veil_abi::hw_flags), in the list an app reads and in HW.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

use super::smp::MAX_CPUS;
use veil_abi::{power_class, cpu_feature};

/// What `record` found on one CPU.
struct Record {
    done: AtomicBool,
    /// A veil_abi::power_class value, from CPUID (never simulated).
    kind: AtomicU8,
    /// Leaf 0x1A EAX[23:0]: the core's native model id (0 if none).
    native_model: AtomicU32,
    /// Low APIC-id bits that CPUs sharing the cache differ in; 0xFF: no
    /// such cache.
    l2_shift: AtomicU8,
    l3_shift: AtomicU8,
    l2_kib: AtomicU32,
    l3_kib: AtomicU32,
    features: AtomicU64,
}

static RECORDS: [Record; MAX_CPUS] = [const {
    Record {
        done: AtomicBool::new(false),
        kind: AtomicU8::new(power_class::UNIFORM),
        native_model: AtomicU32::new(0),
        l2_shift: AtomicU8::new(0xFF),
        l3_shift: AtomicU8::new(0xFF),
        l2_kib: AtomicU32::new(0),
        l3_kib: AtomicU32::new(0),
        features: AtomicU64::new(0),
    }
}; MAX_CPUS];

/// `HW SIMULATE`: on, and the CPUs it marks as efficiency cores.
static SIMULATED: AtomicBool = AtomicBool::new(false);
static SIMULATED_EFFICIENCY: AtomicU64 = AtomicU64::new(0);

fn cpuid(leaf: u32, sub: u32) -> core::arch::x86_64::CpuidResult {
    core::arch::x86_64::__cpuid_count(leaf, sub)
}

fn vendor_regs() -> [u8; 12] {
    let v = cpuid(0, 0);
    let mut out = [0u8; 12];
    out[0..4].copy_from_slice(&v.ebx.to_le_bytes());
    out[4..8].copy_from_slice(&v.edx.to_le_bytes());
    out[8..12].copy_from_slice(&v.ecx.to_le_bytes());
    out
}

/// The number of low bits that `n` ids differ in (ceil(log2 n)).
fn bits_for(n: u32) -> u8 {
    if n <= 1 { 0 } else { (32 - (n - 1).leading_zeros()) as u8 }
}

/// Describe the CPU this runs on, CPU number `cpu`. Allocates nothing.
pub fn record(cpu: usize) {
    if cpu >= MAX_CPUS {
        return;
    }
    let r = &RECORDS[cpu];
    let max = cpuid(0, 0).eax;
    let max_ext = cpuid(0x8000_0000, 0).eax;
    let vendor = vendor_regs();
    let intel = &vendor == b"GenuineIntel";
    let amd = &vendor == b"AuthenticAMD" || &vendor == b"HygonGenuine";

    // Core type.
    let mut kind = power_class::UNIFORM;
    if intel && max >= 0x1A && max >= 7 && cpuid(7, 0).edx & (1 << 15) != 0 {
        let a = cpuid(0x1A, 0).eax;
        kind = match a >> 24 {
            0x20 => power_class::EFFICIENCY,
            0x40 => power_class::PERFORMANCE,
            _ => power_class::UNIFORM,
        };
        r.native_model.store(a & 0x00FF_FFFF, Ordering::Relaxed);
    }
    r.kind.store(kind, Ordering::Relaxed);

    // Caches.
    let cache_leaf = if intel && max >= 4 {
        Some(4)
    } else if amd && max_ext >= 0x8000_001D && cpuid(0x8000_0001, 0).ecx & (1 << 22) != 0 {
        Some(0x8000_001D)
    } else {
        None
    };
    if let Some(leaf) = cache_leaf {
        for sub in 0..16 {
            let c = cpuid(leaf, sub);
            let ty = c.eax & 0x1F;
            if ty == 0 {
                break;
            }
            // Data (1) or unified (3) caches only.
            if ty != 1 && ty != 3 {
                continue;
            }
            let level = (c.eax >> 5) & 7;
            let sharing = ((c.eax >> 14) & 0xFFF) + 1;
            let bytes = (((c.ebx >> 22) & 0x3FF) + 1) as u64
                * (((c.ebx >> 12) & 0x3FF) + 1) as u64
                * ((c.ebx & 0xFFF) + 1) as u64
                * (c.ecx as u64 + 1);
            let kib = (bytes / 1024) as u32;
            match level {
                2 => {
                    r.l2_shift.store(bits_for(sharing), Ordering::Relaxed);
                    r.l2_kib.store(kib, Ordering::Relaxed);
                }
                3 => {
                    r.l3_shift.store(bits_for(sharing), Ordering::Relaxed);
                    r.l3_kib.store(kib, Ordering::Relaxed);
                }
                _ => {}
            }
        }
    }

    r.features.store(features(), Ordering::Relaxed);
    r.done.store(true, Ordering::Release);
}

/// What a program on this CPU can use (veil_abi::cpu_feature bits).
fn features() -> u64 {
    let max = cpuid(0, 0).eax;
    let l1 = cpuid(1, 0);
    let (b7, c7, a71) = if max >= 7 {
        let l7 = cpuid(7, 0);
        let a71 = if l7.eax >= 1 { cpuid(7, 1).eax } else { 0 };
        (l7.ebx, l7.ecx, a71)
    } else {
        (0, 0, 0)
    };
    let xcr0 = super::smp::XSAVE_MASK.load(Ordering::Relaxed);
    let avx_on = xcr0 & 4 != 0;
    let avx512_on = avx_on && xcr0 & 0xE0 == 0xE0;
    let mut f = 0u64;
    let mut set = |bit: u64, on: bool| {
        if on {
            f |= bit;
        }
    };
    set(cpu_feature::SSE3, l1.ecx & 1 != 0);
    set(cpu_feature::SSSE3, l1.ecx & (1 << 9) != 0);
    set(cpu_feature::SSE4_1, l1.ecx & (1 << 19) != 0);
    set(cpu_feature::SSE4_2, l1.ecx & (1 << 20) != 0);
    set(cpu_feature::POPCNT, l1.ecx & (1 << 23) != 0);
    set(cpu_feature::AES, l1.ecx & (1 << 25) != 0);
    set(cpu_feature::PCLMULQDQ, l1.ecx & (1 << 1) != 0);
    set(cpu_feature::RDRAND, l1.ecx & (1 << 30) != 0);
    set(cpu_feature::AVX, avx_on && l1.ecx & (1 << 28) != 0);
    set(cpu_feature::F16C, avx_on && l1.ecx & (1 << 29) != 0);
    set(cpu_feature::FMA, avx_on && l1.ecx & (1 << 12) != 0);
    set(cpu_feature::AVX2, avx_on && b7 & (1 << 5) != 0);
    set(cpu_feature::BMI1, b7 & (1 << 3) != 0);
    set(cpu_feature::BMI2, b7 & (1 << 8) != 0);
    set(cpu_feature::ADX, b7 & (1 << 19) != 0);
    set(cpu_feature::RDSEED, b7 & (1 << 18) != 0);
    set(cpu_feature::SHA, b7 & (1 << 29) != 0);
    set(cpu_feature::AVX512F, avx512_on && b7 & (1 << 16) != 0);
    set(cpu_feature::AVX512BW, avx512_on && b7 & (1 << 30) != 0);
    set(cpu_feature::AVX512VL, avx512_on && b7 & (1 << 31) != 0);
    set(cpu_feature::AVX512_VNNI, avx512_on && c7 & (1 << 11) != 0);
    set(cpu_feature::AVX_VNNI, avx_on && a71 & (1 << 4) != 0);
    set(cpu_feature::VAES, avx_on && c7 & (1 << 9) != 0);
    set(cpu_feature::GFNI, c7 & (1 << 8) != 0);
    f
}

// -----| answers |-----

/// One online CPU, as the hardware view gives it.
#[derive(Clone, Copy, Default)]
pub struct Cpu {
    pub cpu: usize,
    pub apic_id: u32,
    pub package: u32,
    pub core: u32,
    pub thread: u32,
    /// veil_abi::power_class (the simulated one under HW SIMULATE).
    pub kind: u8,
    /// The kind came from HW SIMULATE, not the CPU.
    pub simulated: bool,
    pub native_model: u32,
    /// CPUs sharing its core (SMT), its L2 and its L3, itself included.
    pub smt_siblings: u64,
    pub l2_siblings: u64,
    pub l3_siblings: u64,
    pub l2_kib: u32,
    pub l3_kib: u32,
    pub features: u64,
}

/// Every online CPU, by CPU number (None: not online). The masks cover
/// online CPUs only.
pub fn cpus() -> [Option<Cpu>; MAX_CPUS] {
    let bits = super::smp::topology_bits();
    let mut ids = [None::<u32>; MAX_CPUS];
    for (cpu, id) in ids.iter_mut().enumerate() {
        *id = super::smp::apic_id_of(cpu);
    }
    let sim = SIMULATED.load(Ordering::Acquire);
    let sim_eff = SIMULATED_EFFICIENCY.load(Ordering::Acquire);
    let same = |a: u32, b: u32, shift: u32| shift >= 32 || (a >> shift) == (b >> shift);
    let mut out = [None; MAX_CPUS];
    for cpu in 0..MAX_CPUS {
        let Some(apic) = ids[cpu] else { continue };
        let r = &RECORDS[cpu];
        let recorded = r.done.load(Ordering::Acquire);
        let (l2s, l3s) = (r.l2_shift.load(Ordering::Relaxed), r.l3_shift.load(Ordering::Relaxed));
        let mut c = Cpu {
            cpu,
            apic_id: apic,
            package: if bits.package_shift >= 32 { 0 } else { apic >> bits.package_shift },
            core: ((apic as u64 >> bits.smt_bits) & ((1u64 << (bits.package_shift - bits.smt_bits).min(63)) - 1)) as u32,
            thread: apic & ((1u32 << bits.smt_bits) - 1),
            kind: if recorded { r.kind.load(Ordering::Relaxed) } else { power_class::UNIFORM },
            native_model: r.native_model.load(Ordering::Relaxed),
            l2_kib: if l2s == 0xFF { 0 } else { r.l2_kib.load(Ordering::Relaxed) },
            l3_kib: if l3s == 0xFF { 0 } else { r.l3_kib.load(Ordering::Relaxed) },
            features: r.features.load(Ordering::Relaxed),
            ..Default::default()
        };
        if sim {
            c.kind = if sim_eff & (1u64 << cpu) != 0 { power_class::EFFICIENCY } else { power_class::PERFORMANCE };
            c.simulated = true;
        }
        for (other, id) in ids.iter().enumerate() {
            let Some(id) = *id else { continue };
            let bit = 1u64 << other;
            if (apic >> bits.smt_bits) == (id >> bits.smt_bits) {
                c.smt_siblings |= bit;
            }
            if l2s != 0xFF && same(apic, id, l2s as u32) {
                c.l2_siblings |= bit;
            }
            if l3s != 0xFF && same(apic, id, l3s as u32) {
                c.l3_siblings |= bit;
            }
        }
        out[cpu] = Some(c);
    }
    out
}

/// The online CPUs of each kind: (performance, efficiency). Both 0 when the
/// CPU isn't hybrid (every core the same kind, or the kind unknown).
pub fn kinds() -> (u64, u64) {
    let (mut p, mut e) = (0u64, 0u64);
    for c in cpus().into_iter().flatten() {
        match c.kind {
            power_class::PERFORMANCE => p |= 1u64 << c.cpu,
            power_class::EFFICIENCY => e |= 1u64 << c.cpu,
            _ => {}
        }
    }
    if p == 0 || e == 0 { (0, 0) } else { (p, e) }
}

/// The kinds are HW SIMULATE's.
pub fn simulated() -> bool {
    SIMULATED.load(Ordering::Acquire)
}

/// HW SIMULATE <cpus>: treat `efficiency` as efficiency cores and every
/// other CPU as a performance core; None: back to what the CPU says.
pub fn simulate(efficiency: Option<u64>) {
    match efficiency {
        Some(m) => {
            SIMULATED_EFFICIENCY.store(m, Ordering::Release);
            SIMULATED.store(true, Ordering::Release);
        }
        None => SIMULATED.store(false, Ordering::Release),
    }
}

/// The CPU's maker, as CPUID leaf 0 spells it ("GenuineIntel").
pub fn vendor() -> [u8; 12] {
    vendor_regs()
}

/// The CPU's name (CPUID 0x80000002-4), NUL-padded, leading spaces dropped.
pub fn brand() -> [u8; 48] {
    let mut out = [0u8; 48];
    if cpuid(0x8000_0000, 0).eax < 0x8000_0004 {
        return out;
    }
    let mut raw = [0u8; 48];
    for (i, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
        let r = cpuid(leaf, 0);
        for (j, v) in [r.eax, r.ebx, r.ecx, r.edx].into_iter().enumerate() {
            raw[i * 16 + j * 4..i * 16 + j * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    let start = raw.iter().position(|&b| b != b' ').unwrap_or(48);
    let len = 48 - start;
    out[..len].copy_from_slice(&raw[start..]);
    out
}

/// Display family and model (with the extended fields folded in), stepping.
pub fn signature() -> (u32, u32, u32) {
    let a = cpuid(1, 0).eax;
    let (base_family, base_model, stepping) = ((a >> 8) & 0xF, (a >> 4) & 0xF, a & 0xF);
    let family = if base_family == 0xF { base_family + ((a >> 20) & 0xFF) } else { base_family };
    let model = if base_family == 0x6 || base_family == 0xF { base_model | ((a >> 16) & 0xF) << 4 } else { base_model };
    (family, model, stepping)
}

/// Base and maximum clock in MHz from CPUID leaf 0x16 (Intel), else the
/// measured base clock cpupower has (0 for the maximum).
pub fn mhz() -> (u32, u32) {
    if cpuid(0, 0).eax >= 0x16 {
        let r = cpuid(0x16, 0);
        if r.eax & 0xFFFF != 0 {
            return (r.eax & 0xFFFF, r.ebx & 0xFFFF);
        }
    }
    (super::cpupower::base_mhz(), 0)
}

/// A CPU mask as the terminal and the user's policy write it: "0-3,6".
pub fn parse_cpus(s: &str) -> Option<u64> {
    let mut m = 0u64;
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim().parse::<usize>().ok()?, b.trim().parse::<usize>().ok()?),
            None => {
                let n = part.parse::<usize>().ok()?;
                (n, n)
            }
        };
        if a > b || b >= MAX_CPUS {
            return None;
        }
        for c in a..=b {
            m |= 1u64 << c;
        }
    }
    (m != 0).then_some(m)
}

/// `mask` written as `parse_cpus` reads it ("none" for 0).
pub fn format_cpus(mask: u64) -> alloc::string::String {
    let mut out = alloc::string::String::new();
    let mut c = 0;
    while c < MAX_CPUS {
        if mask & (1u64 << c) == 0 {
            c += 1;
            continue;
        }
        let start = c;
        while c + 1 < MAX_CPUS && mask & (1u64 << (c + 1)) != 0 {
            c += 1;
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == c {
            out.push_str(&alloc::format!("{}", c));
        } else {
            out.push_str(&alloc::format!("{}-{}", start, c));
        }
        c += 1;
    }
    if out.is_empty() {
        out.push_str("none");
    }
    out
}

/// The kind's name.
pub fn kind_name(kind: u8) -> &'static str {
    match kind {
        power_class::PERFORMANCE => "performance",
        power_class::EFFICIENCY => "efficiency",
        _ => "one kind",
    }
}
