// -----| Sleep: ACPI S3 (suspend to RAM) |-----
//
// In S3 only memory keeps power: every CPU, the interrupt controllers, the
// IOMMU and every PCI device lose their state, and the firmware starts the
// boot CPU at the wake address in the FACS, in real mode. `suspend` runs on
// CPU 0 and does, in order:
//
//   1. saves what power-off saves (users, profiles, the disk cache);
//   2. asks each bound driver to stop its device (`hal::suspend_devices`)
//      and reads every device's PCI configuration;
//   3. stops the other CPUs where they hold nothing: at the top of their
//      worker loop (smp::park_and_wait_for_work), each saves its registers
//      and spins until power goes;
//   4. saves CPU 0's own state, the I/O APIC routes and the 8259 masks,
//      puts the trampoline back at 0x8000 with a far jump at the wake
//      address, and writes SLP_TYP/SLP_EN (power.rs).
//
// On wake the firmware jumps to 0x81F0 -> the trampoline (the one APs boot
// through) -> `wake_entry` on a stack of its own, which puts back the
// control registers, MSRs, GDT/TSS/IDT, segment bases and the LAPIC, moves
// the TSC on by the time asleep (read from the RTC), and returns into
// `suspend` as if the register save had returned again. `suspend` then
// restores the 8259s, PIT and I/O APIC, ACPI's status bits and VT-d, the
// devices' configuration and drivers (`hal::resume_devices`), and finally
// starts each other CPU the same way, which returns into its worker loop.
//
// The firmware's own steps are run too (acpi.rs): \_PTS once the devices
// have stopped, \_WAK before they start again. On Intel chipsets the part of
// \_PTS the firmware's resume depends on, SLP_SMI_EN, is also set here
// (power::arm_sleep_smi): without it the test PC's firmware never came back
// to the wake address. Devices whose driver has no `resume` stay dead until a
// restart; Wi-Fi is off until WIFI UP. A display the firmware set up (GOP/VBE) comes back
// through its video BIOS (wakevga.rs) or, on a laptop with Intel graphics,
// gfx/intel_wake.rs; with neither, `unavailable` says so.

use alloc::{boxed::Box, format, string::String, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use x86_64::registers::model_specific::Msr;

use crate::arch::smp::MAX_CPUS;

/// Callee-saved registers, the stack pointer and the return address at
/// `save_regs` (setjmp). The return address is kept here, not only on the
/// stack: the caller's next call overwrites that stack slot.
#[repr(C)]
#[derive(Clone, Copy)]
struct Regs {
    rsp: u64,
    rbx: u64,
    rbp: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    rflags: u64,
    rip: u64,
}

/// What a CPU loses in S3 that VEILOS set up.
#[derive(Clone, Copy)]
struct CpuState {
    regs: Regs,
    cr0: u64,
    cr3: u64,
    cr4: u64,
    xcr0: u64,
    efer: u64,
    star: u64,
    lstar: u64,
    cstar: u64,
    sfmask: u64,
    fs_base: u64,
    gs_base: u64,
    kernel_gs: u64,
    pat: u64,
    gdtr: [u8; 10],
    idtr: [u8; 10],
    tr: u16,
    cs: u16,
    ss: u16,
    lapic: [u32; 10],
}

const ZERO: CpuState = CpuState {
    regs: Regs { rsp: 0, rbx: 0, rbp: 0, r12: 0, r13: 0, r14: 0, r15: 0, rflags: 0, rip: 0 },
    cr0: 0,
    cr3: 0,
    cr4: 0,
    xcr0: 0,
    efer: 0,
    star: 0,
    lstar: 0,
    cstar: 0,
    sfmask: 0,
    fs_base: 0,
    gs_base: 0,
    kernel_gs: 0,
    pat: 0,
    gdtr: [0; 10],
    idtr: [0; 10],
    tr: 0,
    cs: 0,
    ss: 0,
    lapic: [0; 10],
};

struct States(core::cell::UnsafeCell<[CpuState; MAX_CPUS]>);
// Each CPU writes only its own entry, and CPU 0 reads them only while the
// others are stopped.
unsafe impl Sync for States {}
static STATES: States = States(core::cell::UnsafeCell::new([ZERO; MAX_CPUS]));

fn state(cpu: usize) -> *mut CpuState {
    unsafe { (STATES.0.get() as *mut CpuState).add(cpu) }
}

/// CPUs the other CPUs should stop for sleep.
static FREEZE: AtomicBool = AtomicBool::new(false);
/// Sleep called off: stopped CPUs go on.
static THAW: AtomicBool = AtomicBool::new(false);
/// CPUs stopped, and CPUs back after waking (bit per CPU).
static FROZEN: AtomicU64 = AtomicU64::new(0);
static WOKEN: AtomicU64 = AtomicU64::new(0);
/// The TSC and the RTC (seconds) just before sleeping; the TSC moves on by
/// the time asleep (`TSC_SHIFT` is what each CPU adds to its own).
static TSC_BEFORE: AtomicU64 = AtomicU64::new(0);
static RTC_BEFORE: AtomicU64 = AtomicU64::new(0);
static TSC_SHIFT: AtomicU64 = AtomicU64::new(0);
/// How long the last sleep lasted (s), and how many sleeps.
static SLEPT_S: AtomicU64 = AtomicU64::new(0);

/// How long the last sleep was, in seconds.
pub fn slept_s() -> u64 {
    SLEPT_S.load(Ordering::Relaxed)
}
static SLEEPS: AtomicU64 = AtomicU64::new(0);

/// The stacks `wake_entry` runs on (one per CPU), from `suspend` to the end
/// of the wake.
static WAKE_STACKS: spin::Mutex<Vec<Box<[u8]>>> = spin::Mutex::new(Vec::new());
const WAKE_STACK: usize = 16 * 1024;

/// CPU 0's MTRRs, which APs started after waking get if theirs differ.
const MTRR_MAX: usize = 40;
struct Mtrrs(core::cell::UnsafeCell<[(u32, u64); MTRR_MAX]>);
unsafe impl Sync for Mtrrs {}
static MTRRS: Mtrrs = Mtrrs(core::cell::UnsafeCell::new([(0, 0); MTRR_MAX]));
static MTRR_N: AtomicUsize = AtomicUsize::new(0);

// -----| registers |-----

/// Save the callee-saved registers, RSP and RFLAGS; returns 0. `load_regs`
/// later returns from this same call again, with 1.
#[unsafe(naked)]
unsafe extern "C" fn save_regs(r: *mut Regs) -> u64 {
    core::arch::naked_asm!(
        // The caller's stack pointer after the return, and where to return.
        "lea rax, [rsp + 8]",
        "mov [rdi], rax",
        "mov rax, [rsp]",
        "mov [rdi + 64], rax",
        "mov [rdi + 8], rbx",
        "mov [rdi + 16], rbp",
        "mov [rdi + 24], r12",
        "mov [rdi + 32], r13",
        "mov [rdi + 40], r14",
        "mov [rdi + 48], r15",
        "pushfq",
        "pop qword ptr [rdi + 56]",
        "xor eax, eax",
        "ret",
    )
}

#[unsafe(naked)]
unsafe extern "C" fn load_regs(r: *const Regs) -> ! {
    core::arch::naked_asm!(
        "mov rsp, [rdi]",
        "mov rbx, [rdi + 8]",
        "mov rbp, [rdi + 16]",
        "mov r12, [rdi + 24]",
        "mov r13, [rdi + 32]",
        "mov r14, [rdi + 40]",
        "mov r15, [rdi + 48]",
        "push qword ptr [rdi + 56]",
        "popfq",
        "mov eax, 1",
        "jmp qword ptr [rdi + 64]",
    )
}

fn rdmsr(m: u32) -> u64 {
    unsafe { Msr::new(m).read() }
}

fn wrmsr(m: u32, v: u64) {
    unsafe { Msr::new(m).write(v) }
}

const EFER: u32 = 0xC000_0080;
const STAR: u32 = 0xC000_0081;
const LSTAR: u32 = 0xC000_0082;
const CSTAR: u32 = 0xC000_0083;
const SFMASK: u32 = 0xC000_0084;
const FS_BASE: u32 = 0xC000_0100;
const GS_BASE: u32 = 0xC000_0101;
const KERNEL_GS_BASE: u32 = 0xC000_0102;
const PAT: u32 = 0x277;
const TSC: u32 = 0x10;

/// This CPU's state into its entry (all but `regs`).
fn capture(cpu: usize) {
    let s = unsafe { &mut *state(cpu) };
    unsafe {
        core::arch::asm!("mov {}, cr0", out(reg) s.cr0, options(nomem, nostack));
        core::arch::asm!("mov {}, cr3", out(reg) s.cr3, options(nomem, nostack));
        core::arch::asm!("mov {}, cr4", out(reg) s.cr4, options(nomem, nostack));
        if s.cr4 & (1 << 18) != 0 {
            let (lo, hi): (u32, u32);
            core::arch::asm!("xgetbv", in("ecx") 0, out("eax") lo, out("edx") hi, options(nomem, nostack));
            s.xcr0 = lo as u64 | (hi as u64) << 32;
        }
        core::arch::asm!("sgdt [{}]", in(reg) s.gdtr.as_mut_ptr(), options(nostack));
        core::arch::asm!("sidt [{}]", in(reg) s.idtr.as_mut_ptr(), options(nostack));
        core::arch::asm!("str {0:x}", out(reg) s.tr, options(nomem, nostack));
        core::arch::asm!("mov {0:x}, cs", out(reg) s.cs, options(nomem, nostack));
        core::arch::asm!("mov {0:x}, ss", out(reg) s.ss, options(nomem, nostack));
    }
    s.efer = rdmsr(EFER);
    s.star = rdmsr(STAR);
    s.lstar = rdmsr(LSTAR);
    s.cstar = rdmsr(CSTAR);
    s.sfmask = rdmsr(SFMASK);
    s.fs_base = rdmsr(FS_BASE);
    s.gs_base = rdmsr(GS_BASE);
    s.kernel_gs = rdmsr(KERNEL_GS_BASE);
    s.pat = if core::arch::x86_64::__cpuid(1).edx & (1 << 16) != 0 { rdmsr(PAT) } else { 0 };
    s.lapic = crate::arch::smp::lapic_save();
}

/// Put back what `capture` saved. On the wake stack, interrupts off, with
/// the trampoline's CR3, GDT and bare CR0/CR4.
fn restore(cpu: usize) {
    let s = unsafe { &*state(cpu) };
    unsafe {
        core::arch::asm!("mov cr0, {}", in(reg) s.cr0, options(nostack));
        core::arch::asm!("mov cr4, {}", in(reg) s.cr4, options(nostack));
        if s.cr4 & (1 << 18) != 0 {
            core::arch::asm!("xsetbv", in("ecx") 0, in("eax") s.xcr0 as u32, in("edx") (s.xcr0 >> 32) as u32, options(nomem, nostack));
        }
    }
    wrmsr(EFER, s.efer);
    wrmsr(STAR, s.star);
    wrmsr(LSTAR, s.lstar);
    wrmsr(CSTAR, s.cstar);
    wrmsr(SFMASK, s.sfmask);
    if s.pat != 0 {
        wrmsr(PAT, s.pat);
    }
    unsafe {
        core::arch::asm!("lgdt [{}]", in(reg) s.gdtr.as_ptr(), options(nostack));
        // CS through a far return; the data segments directly.
        core::arch::asm!(
            "push {sel}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            sel = in(reg) s.cs as u64,
            tmp = out(reg) _,
        );
        core::arch::asm!(
            "mov ss, {0:x}",
            "mov ds, {0:x}",
            "mov es, {0:x}",
            in(reg) s.ss,
            options(nostack),
        );
        core::arch::asm!("mov fs, {0:x}", "mov gs, {0:x}", in(reg) 0u16, options(nostack));
        // The TSS descriptor is marked busy from boot: ltr wants it free.
        let gdt = u64::from_le_bytes([s.gdtr[2], s.gdtr[3], s.gdtr[4], s.gdtr[5], s.gdtr[6], s.gdtr[7], s.gdtr[8], s.gdtr[9]]);
        if s.tr != 0 {
            let access = (gdt + (s.tr & !7) as u64 + 5) as *mut u8;
            access.write_volatile(access.read_volatile() & !0x02);
            core::arch::asm!("ltr {0:x}", in(reg) s.tr, options(nostack));
        }
        core::arch::asm!("lidt [{}]", in(reg) s.idtr.as_ptr(), options(nostack));
    }
    wrmsr(FS_BASE, s.fs_base);
    wrmsr(GS_BASE, s.gs_base);
    wrmsr(KERNEL_GS_BASE, s.kernel_gs);
    unsafe {
        core::arch::asm!("mov cr3, {}", in(reg) s.cr3, options(nostack));
        core::arch::asm!("wbinvd", options(nostack));
    }
    crate::arch::smp::enter_x2apic_if_needed();
    crate::arch::smp::lapic_restore(&s.lapic);
}

// -----| MTRRs |-----

fn save_mtrrs() {
    MTRR_N.store(0, Ordering::Relaxed);
    if core::arch::x86_64::__cpuid(1).edx & (1 << 12) == 0 {
        return;
    }
    let cap = rdmsr(0xFE);
    let mut list: Vec<u32> = Vec::new();
    if cap & (1 << 8) != 0 {
        list.extend_from_slice(&[0x250, 0x258, 0x259, 0x268, 0x269, 0x26A, 0x26B, 0x26C, 0x26D, 0x26E, 0x26F]);
    }
    for i in 0..(cap & 0xFF) as u32 {
        list.push(0x200 + 2 * i);
        list.push(0x201 + 2 * i);
    }
    list.push(0x2FF); // MTRR_DEF_TYPE last: it turns them on
    let n = list.len().min(MTRR_MAX);
    let arr = unsafe { &mut *MTRRS.0.get() };
    for (i, &m) in list.iter().take(n).enumerate() {
        arr[i] = (m, rdmsr(m));
    }
    MTRR_N.store(n, Ordering::Release);
}

/// An AP started after waking: CPU 0's MTRRs if its own differ (the
/// firmware sets the boot CPU's on wake; APs' depend on the firmware). The
/// SDM's sequence: caches off and flushed, MTRRs off, written, back on.
fn sync_mtrrs() {
    let n = MTRR_N.load(Ordering::Acquire);
    let arr = unsafe { &*MTRRS.0.get() };
    if n == 0 || arr[..n].iter().all(|&(m, v)| rdmsr(m) == v) {
        return;
    }
    unsafe {
        let cr0: u64;
        core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack));
        core::arch::asm!("mov cr0, {}", in(reg) (cr0 | 1 << 30) & !(1 << 29), options(nostack));
        core::arch::asm!("wbinvd", options(nostack));
        x86_64::instructions::tlb::flush_all();
        wrmsr(0x2FF, rdmsr(0x2FF) & !(1 << 11));
        for &(m, v) in &arr[..n] {
            wrmsr(m, v);
        }
        core::arch::asm!("wbinvd", options(nostack));
        x86_64::instructions::tlb::flush_all();
        core::arch::asm!("mov cr0, {}", in(reg) cr0, options(nostack));
    }
}

// -----| time |-----

/// Seconds since 2000 from the CMOS RTC (only differences are used).
fn rtc_seconds() -> u64 {
    let t = crate::vsh::shell::read_rtc();
    let (y, m, d) = (t.year as i64, t.month as i64, t.day as i64);
    // Days from civil (Howard Hinnant's algorithm), relative to 2000-03-01.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 730_485;
    (days.max(0) as u64) * 86_400 + t.hour as u64 * 3_600 + t.minute as u64 * 60 + t.second as u64
}

// -----| the other CPUs |-----

/// From each AP's worker loop: a sleep wants it stopped.
pub fn freeze_requested() -> bool {
    FREEZE.load(Ordering::Acquire)
}

/// Stop this AP for sleep: save its state and spin until the power goes
/// (it comes back here, through `wake_entry`, after waking) or the sleep is
/// called off.
pub fn freeze_here(cpu: usize) {
    x86_64::instructions::interrupts::disable();
    if !FREEZE.load(Ordering::Acquire) {
        x86_64::instructions::interrupts::enable();
        return;
    }
    capture(cpu);
    if unsafe { save_regs(&mut (*state(cpu)).regs) } == 0 {
        unsafe { core::arch::asm!("wbinvd", options(nostack)) };
        FROZEN.fetch_or(1 << cpu, Ordering::AcqRel);
        while !THAW.load(Ordering::Acquire) {
            core::hint::spin_loop();
        }
        FROZEN.fetch_and(!(1 << cpu), Ordering::AcqRel);
    } else {
        WOKEN.fetch_or(1 << cpu, Ordering::AcqRel);
    }
    x86_64::instructions::interrupts::enable();
}

/// Where every CPU comes back after S3, from the trampoline in long mode
/// (its GDT, the kernel's CR3, a wake stack, interrupts off).
extern "C" fn wake_entry(cpu: u32) -> ! {
    let cpu = cpu as usize;
    if cpu == 0 {
        mark(STAGE_LONG_MODE);
    }
    restore(cpu);
    if cpu == 0 {
        mark(STAGE_CPU_RESTORED);
        // The TSC restarted from about 0: on by the time asleep.
        let slept = rtc_seconds().saturating_sub(RTC_BEFORE.load(Ordering::Relaxed));
        SLEPT_S.store(slept, Ordering::Relaxed);
        let target = TSC_BEFORE.load(Ordering::Relaxed) + slept * crate::arch::time::tsc_hz();
        TSC_SHIFT.store(target.wrapping_sub(crate::arch::time::rdtsc()), Ordering::Release);
    } else {
        sync_mtrrs();
    }
    wrmsr(TSC, crate::arch::time::rdtsc().wrapping_add(TSC_SHIFT.load(Ordering::Acquire)));
    crate::arch::cpupower::init_cpu(cpu == 0);
    crate::sys::mce::enable();
    unsafe { load_regs(&(*state(cpu)).regs) }
}

fn stack_top(cpu: usize) -> u64 {
    let stacks = WAKE_STACKS.lock();
    let s = &stacks[cpu];
    (s.as_ptr() as u64 + s.len() as u64) & !0xF
}

// -----| sleep |-----

/// Why sleep isn't possible now, if it isn't.
pub fn unavailable() -> Option<String> {
    if let Some(why) = crate::sys::power::s3_unavailable() {
        return Some(String::from(why));
    }
    if crate::arch::smp::real_mode_unavailable() {
        return Some(String::from("under Hyper-V/WHPX the 16-bit wake code can't run"));
    }
    let stuck: Vec<String> = crate::hal::bound(crate::hal::DeviceClass::Storage)
        .into_iter()
        .filter(|d| !crate::hal::can_resume(d))
        .map(|d| format!("{} ({})", d.location(), d.driver.unwrap_or("?")))
        .collect();
    if !stuck.is_empty() {
        return Some(format!("these disks' drivers can't wake them yet: {}", stuck.join(", ")));
    }
    if crate::sys::install::busy() {
        return Some(String::from("VEILOS is being installed or updated on another disk; wait for it to finish"));
    }
    if crate::nt::dxgk::adapters_running() {
        return Some(String::from("a Windows display driver is running; it can't be put to sleep yet"));
    }
    if !ANYWAY.load(Ordering::Relaxed) {
        if let Some(why) = crate::sys::wakevga::stays_dark() {
            return Some(format!("the screen would stay dark after waking: {} (SLEEP ANYWAY sleeps all the same)", why));
        }
    }
    None
}

/// Sleep even if the screen won't come back (SLEEP ANYWAY).
static ANYWAY: AtomicBool = AtomicBool::new(false);

pub fn suspend_anyway() -> Result<String, String> {
    ANYWAY.store(true, Ordering::Relaxed);
    let r = suspend();
    ANYWAY.store(false, Ordering::Relaxed);
    r
}

/// Sleep (S3) until the power button, or a device armed for it (a network
/// card hearing a magic packet: hal/wake.rs), wakes the PC. Returns a summary once awake, or why it didn't sleep.
/// CPU 0 only, from a kernel thread or the desktop's loop.
pub fn suspend() -> Result<String, String> {
    if let Some(why) = unavailable() {
        return Err(why);
    }
    if crate::arch::smp::cpu_index() != 0 {
        return Err(String::from("sleep is started from CPU 0 only"));
    }
    let mut firmware = crate::sys::acpi::hold_for_sleep()?;
    crate::serial_println!("[SLEEP] going to sleep (S3)");
    crate::serial_println!("[SLEEP] {}", crate::sys::power::facs_report());
    crate::sys::power::dump_tables();
    crate::serial_println!("[SLEEP] sleep SMI: {}", crate::sys::power::arm_sleep_smi());
    let (repost, note) = crate::sys::wakevga::prepare(crate::arch::smp::TRAMPOLINE_PAGE);
    crate::serial_println!("[SLEEP] screen: {}", note);
    // No video BIOS to run again: a laptop's own screen is started by
    // VEILOS (gfx/intel_wake.rs), from what the firmware set up.
    let panel = !repost
        && match crate::gfx::intel_wake::save() {
            Ok(note) => {
                crate::serial_println!("[SCREEN] {}", note);
                true
            }
            Err(why) => {
                crate::serial_println!("[SCREEN] {}", why);
                false
            }
        };
    save_log();
    crate::vsh::shell::save_for_power_off();
    if crate::sys::sleeptest::round().map_or(true, |a| a.tell) {
        crate::net::mesh_sleep::going_to_sleep();
    }
    #[cfg(feature = "wifi-test")]
    crate::drivers::net::wifi_test::suspend();
    let saved = crate::hal::suspend_devices();
    firmware.going();

    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire);
    let others = online & !1;
    {
        let mut stacks = WAKE_STACKS.lock();
        stacks.clear();
        for _ in 0..(64 - online.leading_zeros()) {
            stacks.push(vec![0u8; WAKE_STACK].into_boxed_slice());
        }
    }
    save_mtrrs();

    // The other CPUs stop in their worker loops.
    FROZEN.store(0, Ordering::Release);
    WOKEN.store(0, Ordering::Release);
    THAW.store(false, Ordering::Release);
    FREEZE.store(true, Ordering::Release);
    crate::arch::smp::wake_aps();
    if !crate::arch::time::spin_until(3_000_000, || FROZEN.load(Ordering::Acquire) & others == others) {
        let missing = others & !FROZEN.load(Ordering::Acquire);
        thaw();
        firmware.awake();
        let _ = crate::hal::resume_devices(&saved);
        crate::net::mesh_sleep::awake();
        crate::drivers::net::wifi::after_sleep();
        return Err(format!("CPU(s) {:#x} didn't stop for sleep", missing));
    }
    crate::drivers::storage::nvme::settle();

    x86_64::instructions::interrupts::disable();
    let routes = crate::arch::ioapic::save_routes();
    let chipset = crate::hal::save_chipset();
    let masks = crate::arch::interrupts::legacy_masks();
    RTC_BEFORE.store(rtc_seconds(), Ordering::Relaxed);
    TSC_SHIFT.store(0, Ordering::Relaxed);
    capture(0);
    let top = stack_top(0);
    let mut why = String::from("the PC stayed on after SLP_EN");
    TSC_BEFORE.store(crate::arch::time::rdtsc(), Ordering::Relaxed);
    let slept = if unsafe { save_regs(&mut (*state(0)).regs) } == 0 {
        if crate::arch::smp::prepare_trampoline(0, wake_entry as *const () as usize as u64, top) {
            if repost {
                crate::arch::smp::set_wake_jump(0x400);
            }
            arm_marks();
            if let Some(s) = crate::sys::sleeptest::alarm() {
                clock_alarm(s);
            }
            // Not kept in a variable: waking goes on in the other branch, and
            // whatever this one still owns is never freed.
            crate::serial_println!("[SLEEP] what wakes it: {}", crate::hal::wake::arm_events());
            crate::sys::power::enter_s3(crate::arch::smp::WAKE_VECTOR as u32);
            disarm_marks();
            let _ = crate::hal::wake::woke_by();
            clock_alarm_off();
        } else {
            why = String::from("the kernel's page tables are above 4 GiB");
        }
        false
    } else {
        true
    };

    if slept {
        crate::SERIAL_WRITER.lock().init();
        SLEEPS.fetch_add(1, Ordering::Relaxed);
        mark(STAGE_BACK_IN_SUSPEND);
        crate::serial_println!("[SLEEP] awake after {} s", SLEPT_S.load(Ordering::Relaxed));
        if repost {
            crate::serial_println!("[SLEEP] screen: {}", crate::sys::wakevga::report(crate::arch::smp::TRAMPOLINE_PAGE));
        }
        let n = crate::hal::restore_chipset(&chipset);
        mark(STAGE_CHIPSET);
        if n > 0 {
            crate::serial_println!("[SLEEP] {} chipset register(s) set again", n);
        }
        crate::arch::interrupts::restore_legacy(masks);
        crate::arch::ioapic::restore_routes(&routes);
        mark(STAGE_INTERRUPTS);
        crate::serial_println!("[SLEEP] woken by {}", crate::hal::wake::woke_by());
        clock_alarm_off();
        crate::sys::power::after_s3();
        mark(STAGE_ACPI);
        crate::hal::vtd::resume();
        mark(STAGE_VTD);
        crate::task::mouse::translate_keys_again();
    }
    x86_64::instructions::interrupts::enable();
    if slept {
        // The BSP's tick: the PIT, or its LAPIC timer if the PIT is quiet
        // now (as at boot).
        let before = crate::arch::interrupts::bsp_timer_irqs();
        crate::arch::time::delay_ms(50);
        let ticks = crate::arch::interrupts::bsp_timer_irqs() - before;
        let rte = crate::arch::ioapic::save_routes().get(2).copied().unwrap_or(0);
        let l = crate::arch::smp::lapic_save();
        crate::serial_println!(
            "[SLEEP] tick: {} in 50 ms; GSI2 {:#x}; PIC masks {:?}; LAPIC svr {:#x} tpr {:#x} lint0 {:#x}",
            ticks, rte, crate::arch::interrupts::legacy_masks(), l[0], l[1], l[6]
        );
        crate::arch::interrupts::check_tick_source();
        crate::serial_flush();
        mark(STAGE_TICK);
    }
    if slept {
        mark(STAGE_FIRMWARE);
    }
    firmware.awake();
    let lines = crate::hal::resume_devices(&saved);
    drop(firmware);
    if slept {
        crate::fs::block::woke_up();
        if repost && crate::sys::wakevga::reposted(crate::arch::smp::TRAMPOLINE_PAGE) {
            crate::serial_println!("[SLEEP] screen: {}", crate::sys::wakevga::adopt_mode(crate::arch::smp::TRAMPOLINE_PAGE));
        } else {
            mark(STAGE_SCREEN);
            let back = panel
                && match crate::gfx::intel_wake::restore() {
                    Ok(how) => {
                        crate::serial_println!("[SLEEP] screen: {}", how);
                        true
                    }
                    Err(why) => {
                        crate::serial_println!("[SLEEP] screen: not back: {}", why);
                        false
                    }
                };
            if !back {
                crate::serial_println!("[SLEEP] screen: {}", crate::gfx::graphics::park_firmware_head());
            }
        }
    }

    if slept {
        // The other CPUs, one at a time, back into their worker loops.
        mark(STAGE_CPUS);
        FREEZE.store(false, Ordering::Release);
        crate::sys::watchdog::reset();
        for cpu in 1..MAX_CPUS {
            if others & (1 << cpu) == 0 {
                continue;
            }
            if !crate::arch::smp::prepare_trampoline(cpu as u32, wake_entry as *const () as usize as u64, stack_top(cpu)) {
                break;
            }
            crate::arch::smp::start_cpu(cpu);
            if !crate::arch::time::spin_until(500_000, || WOKEN.load(Ordering::Acquire) & (1 << cpu) != 0) {
                crate::serial_println!("[SLEEP] CPU {} didn't come back", cpu);
                crate::arch::smp::CPU_ONLINE.fetch_and(!(1u64 << cpu), Ordering::AcqRel);
            }
        }
        crate::serial_println!("[SLEEP] CPUs back: {:#x} of {:#x}", WOKEN.load(Ordering::Acquire) | 1, online);
        crate::task::mouse::after_wake();
        crate::drivers::touchpad::after_wake();
        crate::serial_flush();
        mark(STAGE_LOG);
    } else {
        thaw();
    }
    WAKE_STACKS.lock().clear();
    crate::gui::ui::request_full_repaint();
    crate::net::mesh_sleep::awake();
    crate::drivers::net::wifi::after_sleep();

    crate::sys::power::disarm_sleep_smi();
    if !slept {
        crate::serial_println!("[SLEEP] didn't sleep: {}", why);
        return Err(why);
    }
    let back = (WOKEN.load(Ordering::Acquire) | 1).count_ones();
    let mut out = format!("Slept {} s; {} of {} CPUs back.", SLEPT_S.load(Ordering::Relaxed), back, online.count_ones());
    for l in lines {
        out += "\n  ";
        out += &l;
    }
    save_log();
    disarm_marks();
    save_log_later();
    Ok(out)
}

/// After a wake: the log saved again 10, 30 and 60 s later, from another
/// CPU's thread, so a dump shows whether the PC carried on (and what it did)
/// even when the screen stayed dark.
fn save_log_later() {
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire);
    let cpu = if online & !1 != 0 { 63 - (online & !1).leading_zeros() as usize } else { 0 };
    crate::sched::kthread::spawn_on(cpu, "sleep log", || {
        let ticks = || crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        let start = ticks();
        for s in [10u64, 30, 60] {
            // Blocked, not polling: the PC may have been woken to work.
            while ticks() < start + s * 1000 {
                crate::sched::kthread::block(Some(start + s * 1000));
            }
            crate::serial_println!(
                "[SLEEP] {} s after waking: still running; xHCI interrupts so far: {}",
                s,
                crate::drivers::usb::xhci::status().first().cloned().unwrap_or_default().trim()
            );
            save_log();
        }
    });
}

/// The kernel log to /var/log/sleep.log (before sleeping, and after
/// waking): readable later even if the screen stays dark after a wake.
fn save_log() {
    let text = crate::sys::klog::text();
    match crate::fs::vfs::VFS.write_file(LOG, text.as_bytes()) {
        Ok(()) => {
            crate::fs::block::flush_all();
        }
        Err(e) => crate::serial_println!("[SLEEP] {} not saved: {:?}", LOG, e),
    }
}

const LOG: &str = "/var/log/sleep.log";

/// Sleep called off: stopped CPUs go on.
fn thaw() {
    FREEZE.store(false, Ordering::Release);
    THAW.store(true, Ordering::Release);
    crate::arch::time::spin_until(1_000_000, || FROZEN.load(Ordering::Acquire) == 0);
}

/// For the terminal: sleeps so far and the last one's length.
pub fn summary() -> String {
    match unavailable() {
        Some(why) => format!("Sleep (S3): unavailable: {}", why),
        None => format!(
            "Sleep (S3): available; {} sleep(s) so far{}",
            SLEEPS.load(Ordering::Relaxed),
            match SLEEPS.load(Ordering::Relaxed) {
                0 => String::new(),
                _ => format!(", the last {} s", SLEPT_S.load(Ordering::Relaxed)),
            }
        ),
    }
}

/// SLEEP INPUT's setting, in words.
pub fn wake_input_line() -> String {
    use crate::hal::wake::Input;
    String::from(match crate::net::mesh_config::wake_input() {
        Input::All => "  A USB keyboard or mouse wakes it.",
        Input::Keyboards => "  A USB keyboard wakes it; a mouse doesn't.",
        Input::Off => "  No keyboard or mouse wakes it.",
    })
}

// -----| wake progress marks |-----
//
// How far the last wake got, kept in the RTC's seconds-alarm (stage) and
// minutes-alarm (MARK) CMOS registers: they keep their value when the power
// button is held to turn the PC off, so the next boot can say where a wake
// stopped even with a dark screen. The alarm interrupt is left as it is (off
// unless the firmware set an RTC wake). A finished wake puts the two
// registers back as they were.

const MARK: u8 = 0xA5;
const ALARM_SECONDS: u8 = 0x01;
const ALARM_MINUTES: u8 = 0x03;
/// The hours alarm: the device being woken (PCI device << 3 | function).
const ALARM_HOURS: u8 = 0x05;
/// The alarm registers before sleeping, put back after a good wake.
static ALARM_BEFORE: AtomicU64 = AtomicU64::new(0);

/// Stage numbers (1 is written by the wake stub in the trampoline page).
const STAGE_SLEEPING: u8 = 0;
const STAGE_FIRMWARE_JUMPED: u8 = 1;
const STAGE_LONG_MODE: u8 = 2;
const STAGE_CPU_RESTORED: u8 = 3;
const STAGE_BACK_IN_SUSPEND: u8 = 4;
const STAGE_CHIPSET: u8 = 5;
const STAGE_INTERRUPTS: u8 = 6;
const STAGE_ACPI: u8 = 7;
const STAGE_VTD: u8 = 8;
const STAGE_TICK: u8 = 9;
const STAGE_FIRMWARE: u8 = 0x0A;
/// 0x40 | bus: waking a device (hal::resume_devices); its device and
/// function in the hours alarm.
const STAGE_DEVICE: u8 = 0x40;
const STAGE_CPUS: u8 = 0x10;
const STAGE_LOG: u8 = 0x11;
const STAGE_SCREEN: u8 = 0x12;

fn cmos_read(reg: u8) -> u8 {
    use x86_64::instructions::port::Port;
    // SAFETY: the CMOS index/data ports; NMI-disable (bit 7) left clear.
    unsafe {
        Port::<u8>::new(0x70).write(reg & 0x7F);
        Port::<u8>::new(0x71).read()
    }
}

fn cmos_write(reg: u8, v: u8) {
    use x86_64::instructions::port::Port;
    // SAFETY: as cmos_read; only the two RTC alarm registers are written.
    unsafe {
        Port::<u8>::new(0x70).write(reg & 0x7F);
        Port::<u8>::new(0x71).write(v);
    }
}

/// Record that a wake reached `stage`.
pub fn mark(stage: u8) {
    cmos_write(ALARM_SECONDS, stage);
}

/// Record that a wake is waking the PCI device at `bus:dev.func`.
pub fn mark_device(bus: u8, dev: u8, func: u8) {
    cmos_write(ALARM_HOURS, dev << 3 | func & 7);
    mark(STAGE_DEVICE | bus & 0x3F);
}

/// Before sleeping: keep the alarm registers, then arm the marks.
fn arm_marks() {
    let before = (cmos_read(ALARM_HOURS) as u64) << 16 | (cmos_read(ALARM_MINUTES) as u64) << 8 | cmos_read(ALARM_SECONDS) as u64;
    ALARM_BEFORE.store(before, Ordering::Relaxed);
    cmos_write(ALARM_MINUTES, MARK);
    mark(STAGE_SLEEPING);
}

const REG_B: u8 = 0x0B;
const REG_B_ALARM: u8 = 1 << 5;
/// `clock_alarm` set the alarm: the date it was limited to.
static ALARM_ON: spin::Mutex<Option<u8>> = spin::Mutex::new(None);

/// Have the clock wake the PC in `s` seconds (under a minute's rounding, less
/// than an hour). The marks' registers are the alarm's: after `arm_marks`.
fn clock_alarm(s: u32) {
    while cmos_read(0x0A) & 0x80 != 0 {
        core::hint::spin_loop(); // the time is being updated
    }
    let binary = cmos_read(REG_B) & 1 << 2 != 0;
    let read = |r: u8| {
        let v = cmos_read(r) as u32;
        if binary { v } else { (v >> 4) * 10 + (v & 0xF) }
    };
    let write = |r: u8, v: u32| cmos_write(r, if binary { v } else { (v / 10) << 4 | v % 10 } as u8);
    let t = read(0x02) * 60 + read(0x00) + s;
    write(ALARM_SECONDS, t % 60);
    write(ALARM_MINUTES, t / 60 % 60);
    cmos_write(ALARM_HOURS, 0xC0); // any hour
    // Intel's chipsets keep a date for the alarm here: any date.
    let date = cmos_read(0x0D);
    if date & 0x3F != 0 {
        cmos_write(0x0D, date & !0x3F);
    }
    let _ = cmos_read(0x0C); // an old alarm, seen
    cmos_write(REG_B, cmos_read(REG_B) | REG_B_ALARM);
    crate::sys::power::clock_wake(true);
    *ALARM_ON.lock() = Some(date);
}

fn clock_alarm_off() {
    let Some(date) = ALARM_ON.lock().take() else { return };
    crate::sys::power::clock_wake(false);
    cmos_write(REG_B, cmos_read(REG_B) & !REG_B_ALARM);
    let _ = cmos_read(0x0C);
    if date & 0x3F != 0 {
        cmos_write(0x0D, date);
    }
}

/// After a wake that finished: the alarm registers as they were.
fn disarm_marks() {
    let before = ALARM_BEFORE.load(Ordering::Relaxed);
    cmos_write(ALARM_SECONDS, before as u8);
    cmos_write(ALARM_MINUTES, (before >> 8) as u8);
    cmos_write(ALARM_HOURS, (before >> 16) as u8);
}

fn stage_name(stage: u8) -> String {
    match stage {
        STAGE_SLEEPING => String::from("asleep: the firmware never ran the wake address (or the PC never slept)"),
        STAGE_FIRMWARE_JUMPED => String::from("the firmware ran the wake address; the trampoline didn't reach long mode"),
        0x20 => String::from("in the wake video routine: restoring the card's PCI registers"),
        0x21 => String::from("wake video routine: copying the video BIOS to C0000"),
        0x22 => String::from("wake video routine: running the video BIOS (C000:0003)"),
        0x23 => String::from("wake video routine: setting the VBE mode"),
        0x24 => String::from("wake video routine: mode set; jumping to the trampoline"),
        STAGE_LONG_MODE => String::from("in long mode; putting CPU 0's registers back"),
        STAGE_CPU_RESTORED => String::from("CPU 0's registers back; returning into suspend"),
        STAGE_BACK_IN_SUSPEND => String::from("back in suspend; setting the chipset's registers again"),
        STAGE_CHIPSET => String::from("chipset done; the 8259s, PIT and I/O APIC"),
        STAGE_INTERRUPTS => String::from("interrupt controllers done; ACPI mode"),
        STAGE_ACPI => String::from("ACPI done; VT-d"),
        STAGE_VTD => String::from("VT-d done; interrupts on, checking the timer tick"),
        STAGE_TICK => String::from("timer tick checked; the devices"),
        STAGE_FIRMWARE => String::from("the firmware's own wake steps (_WAK)"),
        STAGE_CPUS => String::from("devices done; starting the other CPUs"),
        STAGE_LOG => String::from("CPUs back; saving the log"),
        STAGE_SCREEN => String::from("devices done; the laptop's own screen"),
        s if s >= STAGE_DEVICE => {
            let (bus, devfn) = (s & 0x3F, cmos_read(ALARM_HOURS));
            let (dev, func) = (devfn >> 3, devfn & 7);
            let found = crate::hal::devices().into_iter().find(|d| d.pci.bus == bus && d.pci.device == dev && d.pci.function == func);
            match found {
                Some(d) => format!(
                    "waking {} ({:04x}:{:04x}, class {:02x}{:02x}, {})",
                    d.location(), d.pci.vendor_id, d.pci.device_id, d.pci.class, d.pci.subclass, d.driver.unwrap_or("no driver yet")
                ),
                None => format!("waking the PCI device at {:02x}:{:02x}.{}", bus, dev, func),
            }
        }
        s => format!("unknown stage {:#x}", s),
    }
}

/// At boot: if the last wake didn't finish, say how far it got, to the log
/// and /var/log/lastwake.log, then clear the marks.
pub fn report_previous() {
    if cmos_read(ALARM_MINUTES) != MARK {
        return;
    }
    let stage = cmos_read(ALARM_SECONDS);
    let text = format!("[SLEEP] the last wake didn't finish: stopped at stage {:#x}: {}\n", stage, stage_name(stage));
    crate::serial_println!("{}", text.trim_end());
    if let Err(e) = crate::fs::vfs::VFS.write_file("/var/log/lastwake.log", text.as_bytes()) {
        crate::serial_println!("[SLEEP] /var/log/lastwake.log not saved: {:?}", e);
    } else {
        crate::fs::block::flush_all();
    }
    cmos_write(ALARM_MINUTES, 0xFF);
    cmos_write(ALARM_SECONDS, 0xFF);
    cmos_write(ALARM_HOURS, 0xFF);
}
