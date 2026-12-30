// =====================================================================
// smp.rs — Symmetric Multi-Processing bootstrap
// =====================================================================
//
// Responsibilities:
//   1.  Discover how many logical CPUs the firmware reported (via CPUID).
//   2.  Identify the Local APIC base address and map it.
//   3.  For each Application Processor (AP, i.e. every CPU except core 0),
//       send the standard INIT → SIPI → SIPI startup sequence.
//   4.  Each AP executes `ap_entry()` which:
//         a) loads its own per-CPU GDT + TSS (unique stacks)
//         b) loads the shared IDT
//         c) enables its Local APIC and sets the timer vector
//         d) enables SYSCALL/SYSRET
//         e) parks in a lightweight run-loop ready for work
//
// ── Limitations & future work ─────────────────────────────────────────
// • AP scheduling: APs currently idle-halt.  The scheduler's SchedDomain
//   will be extended to N domains (one per CPU) in a follow-up.
// • CPU discovery: ACPI MADT is parsed for an authoritative CPU count and
//   the real APIC ID of each processor (see `parse_madt`).
//   CPUID leaf 0x1 EBX[23:16] is kept only as a fallback for the rare case
//   the MADT can't be found/parsed — that field is unreliable under some
//   hypervisors (notably it can reflect the host's topology rather than the
//   guest's requested `-smp N` under WHPX), which is why relying on it alone
//   previously reported "1 CPU" even when more were requested.
// • 16-bit trampoline: real hardware — and real QEMU, on every accelerator —
//   always starts an AP in 16-bit real mode after SIPI, regardless of the
//   guest CPU model string. There is no "start directly in long mode"
//   special case for `qemu64`. A previous version of this file assumed one
//   existed and pointed SIPI directly at `ap_entry` (a 64-bit function) with
//   no real-mode code ever placed at the SIPI vector — every AP jumped into
//   effectively-zeroed low memory and never came up, which is the actual
//   reason only the BSP ever appeared online. `AP_TRAMPOLINE` below is a
//   real, self-relocating 16→32→64-bit bootstrap copied to a fixed low page
//   before any SIPI is sent.

use core::sync::atomic::{AtomicU32, Ordering};
use x86_64::VirtAddr;
use x86_64::structures::paging::{
    Page, PhysFrame, Size4KiB, FrameAllocator, PageTableFlags, Mapper,
};
use x86_64::PhysAddr;

// ── LAPIC register offsets (relative to LAPIC base) ──────────────────
const LAPIC_ID:            usize = 0x020; // Local APIC ID
const LAPIC_EOI:           usize = 0x0B0; // End-of-interrupt
const LAPIC_SVR:           usize = 0x0F0; // Spurious vector register
const LAPIC_ICR_LOW:       usize = 0x300; // Interrupt Command Register (low)
const LAPIC_ICR_HIGH:      usize = 0x310; // Interrupt Command Register (high)
const LAPIC_TIMER_LVT:     usize = 0x320; // Timer LVT entry
const LAPIC_TIMER_INITIAL: usize = 0x380; // Timer initial count
const LAPIC_TIMER_CURRENT: usize = 0x390; // Timer current count
const LAPIC_TIMER_DIVIDE:  usize = 0x3E0; // Timer divide config

/// Number of logical CPUs detected at runtime.
pub static CPU_COUNT: AtomicU32 = AtomicU32::new(1);

/// LAPIC virtual base address (set once during init, read-only thereafter).
pub static LAPIC_BASE: AtomicU32 = AtomicU32::new(0);

/// Bitmask: bit N is set when CPU N has completed its AP startup sequence.
pub static CPU_ONLINE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1); // BSP (core 0) always online

/// The local APICs run in x2APIC mode: registers are MSRs (0x800 + offset/16)
/// rather than MMIO, IDs are 32-bit, and the ICR is one 64-bit MSR. Set when
/// the firmware handed over in that mode (it must be kept: going back to
/// xAPIC means disabling the APIC), or when an APIC ID doesn't fit in 8 bits.
static X2APIC: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

const IA32_APIC_BASE: u32 = 0x1B;
const APIC_BASE_EXTD: u64 = 1 << 10; // x2APIC mode
const APIC_BASE_EN: u64 = 1 << 11;   // APIC global enable
const X2APIC_MSR_BASE: u32 = 0x800;
const X2APIC_ICR: u32 = 0x830;

pub fn x2apic() -> bool {
    X2APIC.load(Ordering::Relaxed)
}

unsafe fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    unsafe { core::arch::asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nostack, preserves_flags)) };
    (hi as u64) << 32 | lo as u64
}

unsafe fn wrmsr(msr: u32, value: u64) {
    unsafe {
        core::arch::asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32,
            options(nostack, preserves_flags))
    };
}

/// CPUID.1:ECX[21]: the CPU has x2APIC mode.
fn x2apic_supported() -> bool {
    unsafe { core::arch::x86_64::__cpuid(1) }.ecx & (1 << 21) != 0
}

/// Put this CPU's APIC in x2APIC mode if the system runs in it (APs the
/// firmware left in xAPIC mode, when VEILOS switched the BSP itself).
pub(crate) fn enter_x2apic_if_needed() {
    if !x2apic() {
        return;
    }
    unsafe {
        let base = rdmsr(IA32_APIC_BASE);
        if base & APIC_BASE_EXTD == 0 {
            wrmsr(IA32_APIC_BASE, base | APIC_BASE_EN | APIC_BASE_EXTD);
        }
    }
}

// ── Per-CPU data ───────────────────────────────────────────────────────
//
// Each logical CPU owns one `PerCpu` block. `KERNEL_GS_BASE` points at it,
// so `syscall_entry` reaches it with `swapgs` + `gs:[offset]` without
// touching any general-purpose register or the (untrusted) user stack.
//
// Other kernel code must NOT use `gs:` to find its CPU: an interrupt that
// arrives in ring 3 does not `swapgs`, so GS still holds the user's TEB
// there. Use `cpu_index()` (LAPIC-ID lookup) instead.
//
// The block also has the Windows KPCR/KPRCB fields that Windows drivers
// read through GS without calling in (the WDK inlines them; ntos/): Self at
// 0x18, CurrentPrcb 0x20, Prcb.MxCsr 0x180, Prcb.Number 0x184,
// Prcb.CurrentThread 0x188, Prcb.ProcessorIndex 0x1A4. So kernel threads
// run with GS_BASE pointing here too (not only KERNEL_GS_BASE), and
// kthread keeps CurrentThread up to date on every switch.
//
// Each CPU also gets a dedicated 64 KiB syscall stack. It is used ONLY for
// syscalls — never as a boot or idle stack (APs get separate boot stacks
// in `init`). Sharing the two used to let the first syscall on an AP
// overwrite the frames `return_from_usermode()` later jumps back into.

pub const SYSCALL_STACK_SIZE: usize = 4096 * 16;   // 64 KiB per CPU
/// CPUs VEILOS starts. Each has static per-CPU state (syscall, IST and RSP0
/// stacks: about 144 KiB), so this is the kernel image's bss as much as a
/// limit. More than this are left halted, with a log line.
pub const MAX_CPUS:           usize = 64;

/// Size of each AP's boot/idle stack (heap-allocated in `init`).
const AP_BOOT_STACK_SIZE: usize = 4096 * 16;

/// Byte offsets into `PerCpu`, used by the naked `syscall_entry` asm.
pub const PERCPU_KERNEL_RSP: usize = 0;
pub const PERCPU_USER_RSP:   usize = 8;

#[repr(C, align(64))]
pub struct PerCpu {
    /// Top of this CPU's syscall stack. Offset 0 (`PERCPU_KERNEL_RSP`).
    pub kernel_rsp: u64,
    /// User RSP saved by `syscall_entry` for the syscall in progress.
    /// Offset 8 (`PERCPU_USER_RSP`).
    pub user_rsp: u64,
    pub cpu_index: u64,
    /// KPCR.Self (0x18): this block's address.
    pub kpcr_self: u64,
    /// KPCR.CurrentPrcb (0x20): the address of `prcb_mxcsr`.
    pub current_prcb: u64,
    pub apic_id: u64,
    _pad0: [u8; 0x180 - 0x30],
    /// KPRCB.MxCsr (0x180).
    pub prcb_mxcsr: u32,
    /// KPRCB.LegacyNumber (0x184): KeGetCurrentProcessorNumber.
    pub prcb_number: u8,
    _pad1: [u8; 3],
    /// KPRCB.CurrentThread (0x188): KeGetCurrentThread / PsGetCurrentThread.
    pub current_thread: u64,
    pub next_thread: u64,
    pub idle_thread: u64,
    _pad2: [u8; 4],
    /// KPRCB.ProcessorIndex (0x1A4): KeGetCurrentProcessorIndex.
    pub processor_index: u32,
    _pad3: [u8; 0x200 - 0x1A8],
}

const _: () = assert!(core::mem::offset_of!(PerCpu, kpcr_self) == 0x18);
const _: () = assert!(core::mem::offset_of!(PerCpu, current_prcb) == 0x20);
const _: () = assert!(core::mem::offset_of!(PerCpu, prcb_number) == 0x184);
const _: () = assert!(core::mem::offset_of!(PerCpu, current_thread) == 0x188);
const _: () = assert!(core::mem::offset_of!(PerCpu, processor_index) == 0x1A4);
const _: () = assert!(core::mem::size_of::<PerCpu>() == 0x200);

const PERCPU_ZERO: PerCpu = PerCpu {
    kernel_rsp: 0,
    user_rsp: 0,
    cpu_index: 0,
    kpcr_self: 0,
    current_prcb: 0,
    apic_id: 0,
    _pad0: [0; 0x180 - 0x30],
    prcb_mxcsr: 0,
    prcb_number: 0,
    _pad1: [0; 3],
    current_thread: 0,
    next_thread: 0,
    idle_thread: 0,
    _pad2: [0; 4],
    processor_index: 0,
    _pad3: [0; 0x200 - 0x1A8],
};

/// KPRCB.CurrentThread for `cpu`: what Windows drivers get as the current
/// thread (kthread sets it to the running thread's identity).
pub fn set_current_thread(cpu: usize, thread: u64) {
    unsafe { (*percpu_ptr(cpu)).current_thread = thread };
}

/// KPRCB.CurrentThread on this CPU: the running thread as Windows drivers
/// see it (KeGetCurrentThread).
pub fn current_thread() -> u64 {
    x86_64::instructions::interrupts::without_interrupts(|| unsafe { (*percpu_ptr(cpu_index())).current_thread })
}

#[repr(C, align(16))]
struct SyscallStack([u8; SYSCALL_STACK_SIZE]);

// Both tables are written through raw pointers (by `init_percpu`, and by
// the CPU itself when it uses a stack), so they need interior mutability.
// A plain immutable `static` written this way is UB and may even be placed
// in read-only memory.
struct PerCpuTable(core::cell::UnsafeCell<[PerCpu; MAX_CPUS]>);
unsafe impl Sync for PerCpuTable {}
struct StackTable(core::cell::UnsafeCell<[SyscallStack; MAX_CPUS]>);
unsafe impl Sync for StackTable {}

static PERCPU: PerCpuTable = PerCpuTable(core::cell::UnsafeCell::new(
    [const { PERCPU_ZERO }; MAX_CPUS]
));
static SYSCALL_STACKS: StackTable = StackTable(core::cell::UnsafeCell::new(
    [const { SyscallStack([0u8; SYSCALL_STACK_SIZE]) }; MAX_CPUS]
));

/// APIC ID → CPU index for IDs below 256. 0xFF = unknown. APIC IDs are not
/// dense on real hardware (e.g. 0, 2, 4, ... or > MAX_CPUS), so they can't
/// index tables directly. Larger (x2APIC) IDs are looked up in `PERCPU`.
static APIC_TO_CPU: [core::sync::atomic::AtomicU8; 256] =
    [const { core::sync::atomic::AtomicU8::new(0xFF) }; 256];

fn percpu_ptr(cpu_index: usize) -> *mut PerCpu {
    unsafe { (*PERCPU.0.get()).as_mut_ptr().add(cpu_index) }
}

/// Top (high address) of `cpu_index`'s syscall stack.
fn syscall_stack_top(cpu_index: usize) -> u64 {
    let base = unsafe { (*SYSCALL_STACKS.0.get())[cpu_index].0.as_ptr() } as u64;
    base + SYSCALL_STACK_SIZE as u64
}

fn write_kernel_gs_base(value: u64) {
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") 0xC0000102u32,  // MSR_KERNEL_GS_BASE
            in("eax") (value & 0xFFFF_FFFF) as u32,
            in("edx") (value >> 32) as u32,
            options(nostack, preserves_flags),
        );
    }
}

/// Address of `cpu`'s per-CPU block (what KERNEL_GS_BASE holds outside a
/// syscall).
pub fn percpu_base(cpu: usize) -> u64 {
    percpu_ptr(cpu) as u64
}

/// The stack `syscall_entry` switches to on `cpu`. The scheduler points it at
/// the kernel stack of the user thread it switches to (kthread).
pub fn set_syscall_stack(cpu: usize, top: u64) {
    unsafe { (*percpu_ptr(cpu)).kernel_rsp = top };
}

/// Set up the calling CPU's `PerCpu` block and point `KERNEL_GS_BASE` at it.
/// Must run on the CPU being initialised (called from `gdt::init`/`init_ap`).
pub fn init_percpu(cpu_index: usize) {
    assert!(cpu_index < MAX_CPUS, "CPU index out of range");
    let apic_id = current_apic_id();
    let p = percpu_ptr(cpu_index);
    unsafe {
        (*p).kernel_rsp = syscall_stack_top(cpu_index);
        (*p).user_rsp   = 0;
        (*p).cpu_index  = cpu_index as u64;
        (*p).apic_id    = apic_id as u64;
        (*p).kpcr_self = p as u64;
        (*p).current_prcb = core::ptr::addr_of!((*p).prcb_mxcsr) as u64;
        (*p).prcb_mxcsr = 0x1F80;
        (*p).prcb_number = cpu_index as u8;
        (*p).processor_index = cpu_index as u32;
        // Until kthread records a thread: this CPU's boot thread, as an
        // identity of its own.
        (*p).current_thread = core::ptr::addr_of!((*p).idle_thread) as u64;
        (*p).idle_thread = (*p).current_thread;
    }
    if apic_id < 256 {
        APIC_TO_CPU[apic_id as usize].store(cpu_index as u8, Ordering::Release);
    }
    write_kernel_gs_base(p as u64);
    // Kernel code runs with GS here too (Windows drivers read it).
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") 0xC0000101u32, // MSR_GS_BASE
            in("eax") (p as u64 & 0xFFFF_FFFF) as u32,
            in("edx") (p as u64 >> 32) as u32,
            options(nostack, preserves_flags),
        );
    }
    crate::serial_println!(
        "[SMP] CPU {} (APIC ID {}) per-CPU block at {:#x}, syscall stack top {:#x}",
        cpu_index, apic_id, p as u64, syscall_stack_top(cpu_index)
    );
}

/// Enable SSE/SSE2 on the calling CPU. CR4/CR0 are per-CPU registers, so
/// every CPU must run this — an AP without it raises #UD on the first SSE
/// instruction (e.g. the XMM save in `syscall_entry`, or MSVC code zeroing a
/// struct with XORPS).
///   • CR4.OSFXSR (bit 9): allow SSE + FXSAVE/FXRSTOR.
///   • CR4.OSXMMEXCPT (bit 10): deliver SIMD FP faults as #XM.
///   • CR0.EM (bit 2) clear: no x87 emulation; CR0.TS (bit 3) clear: no #NM.
pub fn enable_sse() {
    unsafe {
        core::arch::asm!(
            "mov rax, cr4",
            "or  rax, {cr4_bits}",
            "mov cr4, rax",
            "mov rax, cr0",
            "and rax, {cr0_mask}",
            "mov cr0, rax",
            cr4_bits = const (1u64 << 9) | (1u64 << 10),
            cr0_mask = const !((1u64 << 2) | (1u64 << 3)),
            out("rax") _,
            options(nostack),
        );
        core::arch::asm!("fninit", options(nostack, nomem));
    }
    enable_write_protect();
    enable_xsave();
    enable_smep();
    enable_smap();
}

/// CR0.WP: the kernel can't write to a read-only page either. The bootloader
/// turns it on for the first CPU alone, so on every other one a system call
/// given an address in read-only memory wrote there, in pages every program
/// shares (a DLL's code) too.
fn enable_write_protect() {
    use x86_64::registers::control::{Cr0, Cr0Flags};
    unsafe { Cr0::update(|f| f.insert(Cr0Flags::WRITE_PROTECT)) };
}

/// SMAP is on (every CPU that has it turns it on in `enable_sse`).
pub static SMAP_ON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// CR4.SMAP (bit 21), where the CPU has it (CPUID.7.EBX bit 20): kernel code
/// may touch user memory only with RFLAGS.AC set. System calls set it on
/// entry (interrupts.rs); the other places that write a program's memory
/// mark themselves with `user_access`. The page-fault handler catches the rest
/// (`smap_violation`).
fn enable_smap() {
    let ebx = unsafe { core::arch::x86_64::__cpuid_count(7, 0) }.ebx;
    if ebx & (1 << 20) == 0 {
        return;
    }
    unsafe {
        core::arch::asm!(
            "mov rax, cr4",
            "or  rax, {bit}",
            "mov cr4, rax",
            bit = const 1u64 << 21,
            out("rax") _,
            options(nostack),
        );
    }
    SMAP_ON.store(true, core::sync::atomic::Ordering::Relaxed);
}

/// Allow kernel access to user memory until `user_access_end` (STAC).
#[inline(always)]
pub fn user_access_begin() {
    if SMAP_ON.load(core::sync::atomic::Ordering::Relaxed) {
        unsafe { core::arch::asm!("stac", options(nomem, nostack)) };
    }
}

/// End `user_access_begin` (CLAC).
#[inline(always)]
pub fn user_access_end() {
    if SMAP_ON.load(core::sync::atomic::Ordering::Relaxed) {
        unsafe { core::arch::asm!("clac", options(nomem, nostack)) };
    }
}

/// `f` with access to user memory, as it was before afterwards.
pub fn user_access<R>(f: impl FnOnce() -> R) -> R {
    let ac = x86_64::registers::rflags::read().contains(x86_64::registers::rflags::RFlags::ALIGNMENT_CHECK);
    user_access_begin();
    let r = f();
    if !ac {
        user_access_end();
    }
    r
}

/// Kernel code at `rip` touched user memory at `addr` without asking.
/// Logged once per place (up to 64 places).
pub fn smap_violation(rip: u64, addr: u64) {
    use core::sync::atomic::{AtomicU64, Ordering};
    static SEEN: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
    for s in SEEN.iter() {
        match s.compare_exchange(0, rip, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => {
                crate::serial_println!("[SMAP] kernel code at {:#x} touched user memory at {:#x}", rip, addr);
                return;
            }
            Err(v) if v == rip => return,
            Err(_) => {}
        }
    }
}

/// CR4.SMEP (bit 20), where the CPU has it (CPUID.7.EBX bit 7): the kernel
/// can't execute a user page, so a kernel bug or exploit can't jump into code
/// a program supplied. Both modes: it costs nothing. (SMAP, which would also
/// stop the kernel touching user data outside marked windows, needs STAC/CLAC
/// around every user-memory access first.)
fn enable_smep() {
    let ebx = unsafe { core::arch::x86_64::__cpuid_count(7, 0) }.ebx;
    if ebx & (1 << 7) == 0 {
        return;
    }
    unsafe {
        core::arch::asm!(
            "mov rax, cr4",
            "or  rax, {bit}",
            "mov cr4, rax",
            bit = const 1u64 << 20,
            out("rax") _,
            options(nostack),
        );
    }
    crate::serial_println!("[SMP] SMEP on; SMAP {}", if ebx & (1 << 20) != 0 { "available" } else { "not available" });
}

/// The state components (XCR0) the kernel saves with XSAVE on a thread
/// switch, 0 when the CPU has no XSAVE (FXSAVE saves x87 + SSE instead).
/// The same on every CPU: the BSP sets it, and each AP loads it into XCR0.
pub static XSAVE_MASK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Room in a thread's saved state for its XSAVE area: x87, SSE, AVX and
/// AVX-512 in the standard layout (2688 bytes). A CPU whose CPUID says it
/// needs more for those runs without AVX-512.
pub const XSAVE_AREA: usize = 2688;

/// CR4.OSXSAVE (bit 18), where the CPU has XSAVE, with XCR0 = x87 + SSE,
/// plus AVX (YMM upper halves) where the CPU has it, plus AVX-512 (opmask,
/// ZMM upper halves, ZMM16-31) where it has that. `kthread` saves exactly
/// these on a thread switch, so programs that check CPUID and XGETBV (as
/// they must) use AVX and AVX-512. MPX, PKRU and AMX stay off.
fn enable_xsave() {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    use core::sync::atomic::Ordering;
    let ecx = __cpuid(1).ecx;
    if ecx & (1 << 26) == 0 {
        return; // no XSAVE
    }
    let set_xcr0 = |mask: u64| unsafe {
        core::arch::asm!(
            "xsetbv",
            in("ecx") 0u32, in("eax") mask as u32, in("edx") (mask >> 32) as u32,
            options(nostack),
        );
    };
    unsafe {
        core::arch::asm!(
            "mov rax, cr4",
            "or  rax, {bit}",
            "mov cr4, rax",
            bit = const 1u64 << 18,
            out("rax") _,
            options(nostack),
        );
    }
    let mut mask = XSAVE_MASK.load(Ordering::Relaxed);
    if mask == 0 {
        // The BSP: choose. CPUID.D.0 EAX lists the components XCR0 may hold.
        let supported = __cpuid_count(0xD, 0).eax as u64;
        mask = 3;
        if ecx & (1 << 28) != 0 && supported & 4 != 0 {
            mask |= 4; // AVX
            let avx512 = __cpuid_count(7, 0).ebx & (1 << 16) != 0;
            if avx512 && supported & 0xE0 == 0xE0 {
                mask |= 0xE0; // opmask, ZMM_Hi256, Hi16_ZMM
            }
        }
        set_xcr0(mask);
        // CPUID.D.0 EBX: the area XSAVE needs for what XCR0 now holds.
        if __cpuid_count(0xD, 0).ebx as usize > XSAVE_AREA && mask & 0xE0 != 0 {
            mask &= !0xE0;
            set_xcr0(mask);
        }
        if __cpuid_count(0xD, 0).ebx as usize > XSAVE_AREA {
            mask = 3;
            set_xcr0(mask);
        }
        XSAVE_MASK.store(mask, Ordering::Relaxed);
        crate::serial_println!(
            "[SMP] XSAVE on: x87 SSE{}{} ({} bytes per thread)",
            if mask & 4 != 0 { " AVX" } else { "" },
            if mask & 0xE0 != 0 { " AVX-512" } else { "" },
            __cpuid_count(0xD, 0).ebx,
        );
    } else {
        set_xcr0(mask);
    }
}

/// IA32_PAT with entry 1 changed from write-through to write-combining:
///   PA0 WB, PA1 WC, PA2 UC-, PA3 UC, PA4 WB, PA5 WT, PA6 UC-, PA7 UC.
/// A 4 KiB PTE with only PWT (`PageTableFlags::WRITE_THROUGH`) set therefore
/// maps write-combining, which is what framebuffers and VRAM want: writes
/// are batched into bursts instead of one bus transaction per pixel (UC).
/// PCD|PWT still selects UC for MMIO registers. Nothing in the kernel wanted
/// plain write-through, and NT's PAGE_WRITECOMBINE already set PWT alone.
const PAT_VALUE: u64 = 0x0007_0406_0007_0106;

/// Program the PAT. Per-CPU state, and every CPU must use the same value, so
/// call it on the BSP before any WC mapping exists and on each AP at bring-up.
pub fn init_pat() {
    use core::arch::x86_64::__cpuid;
    if __cpuid(1).edx & (1 << 16) == 0 {
        crate::serial_println!("[PAT] CPU has no PAT; WRITE_THROUGH mappings stay write-through");
        return;
    }
    unsafe {
        x86_64::registers::model_specific::Msr::new(0x277).write(PAT_VALUE);
        // SDM: flush caches and TLBs after changing memory types.
        core::arch::asm!("wbinvd", options(nostack));
    }
    x86_64::instructions::tlb::flush_all();
}

/// Re-point `KERNEL_GS_BASE` at this CPU's block. Called before every ring-3
/// launch: a long-jump out of a syscall (`return_from_usermode`) skips the
/// exit `swapgs`, leaving the user TEB in `KERNEL_GS_BASE`.
pub fn reset_kernel_gs_base() {
    write_kernel_gs_base(percpu_ptr(cpu_index()) as u64);
}

/// Index (0..MAX_CPUS) of the CPU executing this code. Safe from any context,
/// including interrupt handlers that interrupted ring 3.
#[inline]
pub fn cpu_index() -> usize {
    // Reading the APIC's ID is a trip to a device (and in a virtual machine,
    // out of it), and this is asked several times in every system call.
    if let Some(cpu) = crate::arch::gdt::loaded_cpu() {
        return cpu;
    }
    let id = current_apic_id();
    if id < 256 {
        let idx = APIC_TO_CPU[id as usize].load(Ordering::Relaxed);
        return if idx == 0xFF { 0 } else { idx as usize };
    }
    let online = CPU_ONLINE.load(Ordering::Acquire);
    (0..MAX_CPUS)
        .find(|&c| online & (1 << c) != 0 && unsafe { (*percpu_ptr(c)).apic_id } == id as u64)
        .unwrap_or(0)
}

/// User RSP of the syscall the running thread is in: what `syscall_entry`
/// pushed first on the thread's own kernel stack. (The CPU's `user_rsp` is
/// only that of the last syscall made on it: another thread's, once this one
/// has given way in its own.)
pub fn current_syscall_user_rsp() -> u64 {
    match unsafe { (*crate::sched::kthread::current_user()).kernel_rsp } {
        0 => 0,
        top => unsafe { *((top - 8) as *const u64) },
    }
}

// ── LAPIC access ──────────────────────────────────────────────────────

/// Read a 32-bit LAPIC register at `offset` bytes from the LAPIC base (in
/// x2APIC mode, its MSR).
#[inline(always)]
unsafe fn lapic_read(offset: usize) -> u32 {
    if x2apic() {
        return unsafe { rdmsr(X2APIC_MSR_BASE + (offset >> 4) as u32) } as u32;
    }
    let base = LAPIC_BASE.load(Ordering::Relaxed) as usize;
    unsafe { core::ptr::read_volatile((base + offset) as *const u32) }
}

/// Write a 32-bit value to a LAPIC register. Not for the ICR: `send_icr`.
#[inline(always)]
unsafe fn lapic_write(offset: usize, val: u32) {
    if x2apic() {
        unsafe { wrmsr(X2APIC_MSR_BASE + (offset >> 4) as u32, val as u64) };
        return;
    }
    let base = LAPIC_BASE.load(Ordering::Relaxed) as usize;
    unsafe { core::ptr::write_volatile((base + offset) as *mut u32, val); }
}

/// Send an IPI: `low` is the ICR's low word (vector, delivery mode,
/// shorthand), `dest` the target APIC ID. xAPIC: two MMIO writes, then wait
/// (bounded) for Delivery Status to clear. x2APIC: one MSR write, no status.
unsafe fn send_icr(dest: u32, low: u32) -> bool {
    if x2apic() {
        unsafe { wrmsr(X2APIC_ICR, (dest as u64) << 32 | low as u64) };
        return true;
    }
    unsafe {
        lapic_write(LAPIC_ICR_HIGH, (dest & 0xFF) << 24);
        lapic_write(LAPIC_ICR_LOW, low);
    }
    let mut spins = 0u32;
    while unsafe { lapic_read(LAPIC_ICR_LOW) } & (1 << 12) != 0 {
        core::hint::spin_loop();
        spins += 1;
        if spins >= 1_000_000 {
            return false;
        }
    }
    true
}

/// Read the APIC ID from CPUID leaf 1, EBX[31:24].
/// rbx is reserved by LLVM so we spill it manually around cpuid.
fn cpuid_apic_id() -> u32 {
    let result: u32;
    unsafe {
        core::arch::asm!(
            "push rbx",
            "mov eax, 1",
            "cpuid",
            "mov {out:e}, ebx",
            "pop rbx",
            out = out(reg) result,
            out("eax") _,
            out("ecx") _,
            out("edx") _,
            options(nostack),
        );
    }
    (result >> 24) & 0xFF
}

/// Read the current CPU's APIC ID from LAPIC register 0x20 (all 32 bits in
/// x2APIC mode, the top 8 in xAPIC mode).
#[inline(always)]
pub fn current_apic_id() -> u32 {
    if x2apic() {
        unsafe { lapic_read(LAPIC_ID) }
    } else if LAPIC_BASE.load(Ordering::Relaxed) == 0 {
        cpuid_apic_id()
    } else {
        unsafe { lapic_read(LAPIC_ID) >> 24 }
    }
}

/// LAPIC timer counts per millisecond at divide-by-16, measured on the BSP by
/// `calibrate_lapic_timer`. Every LAPIC timer in the system runs off the same
/// bus/crystal clock, so APs use the BSP's figure.
static LAPIC_TICKS_PER_MS: AtomicU32 = AtomicU32::new(0);

/// Count used if calibration fails: the old hard-coded value.
const LAPIC_TICKS_PER_MS_FALLBACK: u32 = 0x40000;

/// LAPIC timer divide-configuration value for divide-by-16.
const LAPIC_DIVIDE_16: u32 = 0x3;

/// LAPIC timer counts per millisecond (divide-by-16), for programming
/// periodic or one-shot timers.
pub fn lapic_timer_ticks_per_ms() -> u32 {
    match LAPIC_TICKS_PER_MS.load(Ordering::Relaxed) {
        0 => LAPIC_TICKS_PER_MS_FALLBACK,
        n => n,
    }
}

/// Measure the LAPIC timer rate against PIT channel 2. The BSP's LAPIC must
/// be mapped and enabled.
fn calibrate_lapic_timer() {
    let rate = unsafe {
        lapic_write(LAPIC_TIMER_DIVIDE, LAPIC_DIVIDE_16);
        // Masked one-shot: count down from the top, raise nothing.
        lapic_write(LAPIC_TIMER_LVT, (1 << 16) | crate::arch::interrupts::AP_TIMER_VECTOR as u32);
        lapic_write(LAPIC_TIMER_INITIAL, u32::MAX);
        let rate = crate::arch::time::calibrate(|| (u32::MAX - lapic_read(LAPIC_TIMER_CURRENT)) as u64);
        lapic_write(LAPIC_TIMER_INITIAL, 0); // stop
        rate
    };
    match rate.map(|hz| hz / 1_000).filter(|&per_ms| per_ms > 0 && per_ms <= u32::MAX as u64) {
        Some(per_ms) => {
            LAPIC_TICKS_PER_MS.store(per_ms as u32, Ordering::Relaxed);
            crate::serial_println!(
                "[SMP] LAPIC timer: {} ticks/ms at divide-by-16 ({} kHz bus)",
                per_ms, per_ms * 16
            );
        }
        None => crate::serial_println!(
            "[SMP] WARN: LAPIC timer calibration failed; using {:#x} ticks/ms",
            LAPIC_TICKS_PER_MS_FALLBACK
        ),
    }
}

/// Send a write to LAPIC ICR.  Waits for the Delivery Status bit to clear
/// (i.e. the IPI has been accepted by the bus) before returning.
unsafe fn lapic_send_ipi(apic_id: u32, delivery: u32) {
    if !unsafe { send_icr(apic_id, delivery) } {
        crate::serial_println!("[SMP] IPI delivery timeout for APIC ID {}", apic_id);
    }
}

// ── LAPIC discovery & mapping ─────────────────────────────────────────

/// Read the IA32_APIC_BASE MSR to get the physical base of the LAPIC.
fn read_lapic_phys_base_proper() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") 0x1Bu32,
            out("eax") lo,
            out("edx") hi,
        );
    }
    let full = ((hi as u64) << 32) | (lo as u64);
    full & 0xFFFF_FFFF_F000u64
}

// =====================================================================
// -----| Real-mode -> protected-mode -> long-mode AP trampoline |-----
// =====================================================================
//
// Pre-assembled x86 machine code blob for the AP startup trampoline.
//
// The blob is hand-encoded rather than produced by global_asm! because
// Rust's global_asm! on Windows uses the MSVC toolchain assembler (MASM),
// which does not understand GAS/AT&T directives (.code16, .quad, .org, etc.).
// The encoded bytes are identical to what a GAS invocation would produce.
//
// Layout (all offsets relative to the copy at AP_TRAMPOLINE_PHYS = 0x8000):
//   0x000  16-bit real-mode entry (SIPI lands here)
//   0x080  GDT: null(8) + code32(8) + data32(8) + code64(8)
//   0x0A0  GDTR (6 bytes: word limit + dword base, base patched at runtime)
//   0x0B0  PM far-jump ptr (dword offset + word selector, offset patched)
//   0x0C0  parameter block (written by write_ap_params before every SIPI):
//            +0x00 cr3 (u64), +0x08 entry (u64), +0x10 stack_top (u64),
//            +0x18 cpu_index (u32), +0x1C padding (u32)
//   0x0E0  LM far-jump ptr (dword offset + word selector, offset patched)
//   0x100  32-bit protected-mode code
//   0x180  64-bit long-mode code
//
// NOTE: the real-mode far jump at 0x04A MUST carry the 0x66 operand-size prefix
// (66 67 FF AE B0 00 00 00 = ljmpl *0xB0(%esi)). Without it the CPU reads a
// m16:16 pointer, takes selector 0x0000 from the high half of the offset,
// and triple-faults (QEMU then resets the whole VM -> boot loop).
// NOTE: the 32-bit stage writes EFER with LME *and* NXE (or eax,0x900). The kernel's
// page tables (built by bootloader 0.9) mark .data/.bss/.rodata NO_EXECUTE and the
// bootloader only enables EFER.NXE on the BSP. An AP that enables paging with NXE=0
// takes a reserved-bit #PF on the first NX-marked entry it touches (its own stack),
// and with no IDT yet that triple-faults. The 64-bit stub also does `sub rsp, 8`
// before `jmp rax` so ap_entry sees the SysV-expected RSP % 16 == 8.
// NOTE: GDT descriptor byte order is limit[15:0], base[23:0], ACCESS (byte 5), FLAGS|limit[19:16]
// (byte 6), base[31:24]. i.e. flat 32-bit code = FF FF 00 00 00 9A CF 00 (NOT ... CF 9A ...).
// To regenerate: tools/assemble_trampoline.py (requires Python).
#[allow(clippy::all)]
static AP_TRAMPOLINE_BYTES: [u8; 0x200] = [
    /* 0x000 */ 0xFA, 0x31, 0xC0, 0x8E, 0xD8, 0x8E, 0xC0, 0x8E, 0xD0, 0xBC, 0xF0, 0x0F, 0x8C, 0xC8, 0x66, 0x0F,
    /* 0x010 */ 0xB7, 0xF0, 0x66, 0xC1, 0xE6, 0x04, 0x67, 0x66, 0x8D, 0x86, 0x80, 0x00, 0x00, 0x00, 0x67, 0x66,
    /* 0x020 */ 0x89, 0x86, 0xA2, 0x00, 0x00, 0x00, 0x67, 0x66, 0x8D, 0x86, 0x00, 0x01, 0x00, 0x00, 0x67, 0x66,
    /* 0x030 */ 0x89, 0x86, 0xB0, 0x00, 0x00, 0x00, 0x67, 0x0F, 0x01, 0x96, 0xA0, 0x00, 0x00, 0x00, 0x66, 0x0F,
    /* 0x040 */ 0x20, 0xC0, 0x66, 0x83, 0xC8, 0x01, 0x66, 0x0F, 0x22, 0xC0, 0x66, 0x67, 0xFF, 0xAE, 0xB0, 0x00,
    /* 0x050 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x060 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x070 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x080 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x9A, 0xCF, 0x00,
    /* 0x090 */ 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x92, 0xCF, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x9A, 0xAF, 0x00,
    /* 0x0a0 */ 0x1F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x0b0 */ 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x0c0 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x0d0 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x0e0 */ 0x00, 0x00, 0x00, 0x00, 0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x0f0 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x100 */ 0x66, 0xB8, 0x10, 0x00, 0x8E, 0xD8, 0x8E, 0xC0, 0x8E, 0xE0, 0x8E, 0xE8, 0x8E, 0xD0, 0xBC, 0xF0,
    /* 0x110 */ 0x0F, 0x00, 0x00, 0x0F, 0x20, 0xE0, 0x83, 0xC8, 0x20, 0x0F, 0x22, 0xE0, 0x8B, 0x86, 0xC0, 0x00,
    /* 0x120 */ 0x00, 0x00, 0x0F, 0x22, 0xD8, 0xB9, 0x80, 0x00, 0x00, 0xC0, 0x0F, 0x32, 0x0D, 0x00, 0x09, 0x00,
    /* 0x130 */ 0x00, 0x0F, 0x30, 0x0F, 0x20, 0xC0, 0x0D, 0x00, 0x00, 0x00, 0x80, 0x0F, 0x22, 0xC0, 0x8D, 0x86,
    /* 0x140 */ 0x80, 0x01, 0x00, 0x00, 0x89, 0x86, 0xE0, 0x00, 0x00, 0x00, 0xFF, 0xAE, 0xE0, 0x00, 0x00, 0x00,
    /* 0x150 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x160 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x170 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x180 */ 0x48, 0x89, 0xF3, 0x48, 0x8B, 0x83, 0xC8, 0x00, 0x00, 0x00, 0x48, 0x8B, 0xA3, 0xD0, 0x00, 0x00,
    /* 0x190 */ 0x00, 0x8B, 0xBB, 0xD8, 0x00, 0x00, 0x00, 0x66, 0xB9, 0x10, 0x00, 0x8E, 0xD9, 0x8E, 0xC1, 0x8E,
    /* 0x1a0 */ 0xE1, 0x8E, 0xE9, 0x8E, 0xD1, 0x48, 0x83, 0xEC, 0x08, 0xFF, 0xE0, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x1b0 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x1c0 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x1d0 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x1e0 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* 0x1f0 */ 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Size of the trampoline page we install (full 4 KiB, zero-padded after the blob).
const AP_TRAMPOLINE_SIZE: usize = 4096;

/// Physical address the trampoline is copied to (must match SIPI vector 0x08 -> 0x8000).
const AP_TRAMPOLINE_PHYS: u64 = 0x8000;

const AP_TR_PARAMS_OFF: u64 = 0x0C0;

/// Copy the trampoline blob to its fixed physical address and identity-map the page.
/// The copy goes through the physical-memory map: low memory isn't
/// identity-mapped until the page is mapped below (bootloader 0.11 maps
/// nothing there; 0.9 did). The bootloader leaves the first MiB alone for
/// exactly this (SIPI), and memory.rs never hands it out.
fn install_ap_trampoline(mapper: &mut impl Mapper<Size4KiB>, frame_allocator: &mut impl FrameAllocator<Size4KiB>) {
    let copy = (crate::mm::memory::get_phys_mem_offset().as_u64() + AP_TRAMPOLINE_PHYS) as *mut u8;
    unsafe {
        core::ptr::copy_nonoverlapping(AP_TRAMPOLINE_BYTES.as_ptr(), copy, AP_TRAMPOLINE_BYTES.len());
        core::ptr::write_bytes(copy.add(AP_TRAMPOLINE_BYTES.len()), 0u8, AP_TRAMPOLINE_SIZE - AP_TRAMPOLINE_BYTES.len());
    }

    let page  = Page::<Size4KiB>::containing_address(VirtAddr::new(AP_TRAMPOLINE_PHYS));
    let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(AP_TRAMPOLINE_PHYS));
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
    unsafe {
        match mapper.map_to(page, frame, flags, frame_allocator) {
            Ok(tlb) => tlb.flush(),
            Err(_)  => {}
        }
    }
    crate::serial_println!("[SMP] AP trampoline installed at {:#X}", AP_TRAMPOLINE_PHYS);
    crate::serial_println!("[SMP] trampoline check: rm-ljmp={:02X?} efer-or={:02X?}",
        unsafe { core::slice::from_raw_parts((AP_TRAMPOLINE_PHYS + 0x4A) as *const u8, 8) },
        unsafe { core::slice::from_raw_parts((AP_TRAMPOLINE_PHYS + 0x12C) as *const u8, 5) });
}


/// Write this AP's launch parameters into the live trampoline copy.
/// Called once per AP, immediately before sending its SIPI — APs are
/// brought up strictly one at a time (the caller waits for CPU_ONLINE
/// before moving to the next), so reusing the same parameter block is safe.
fn write_ap_params(cpu_index: u32, stack_top: u64) {
    use x86_64::registers::control::Cr3;
    let (cr3_frame, _) = Cr3::read();
    let cr3 = cr3_frame.start_address().as_u64();
    debug_assert!(cr3 < (1u64 << 32), "kernel CR3 must be below 4GiB for the 32-bit trampoline stage");

    let entry = ap_entry as *const () as u64;
    let base = (AP_TRAMPOLINE_PHYS + AP_TR_PARAMS_OFF) as *mut u8;
    unsafe {
        core::ptr::write_unaligned(base.add(0x00) as *mut u64, cr3);
        core::ptr::write_unaligned(base.add(0x08) as *mut u64, entry);
        core::ptr::write_unaligned(base.add(0x10) as *mut u64, stack_top);
        core::ptr::write_unaligned(base.add(0x18) as *mut u32, cpu_index);
    }
}

/// Detect if we are running under Hyper-V (which includes WHPX on Windows).
///
/// Hyper-V advertises itself via CPUID leaf 0x40000000:
///   EBX:ECX:EDX = b"Microsoft Hv" (little-endian, 4 bytes each)
/// When this is detected, the 16-bit AP real-mode trampoline cannot be used
/// because WHPX does not support executing 16-bit guest code.
fn running_under_hyper_v() -> bool {
    // Leaf 0x40000000 means something only when CPUID.1:ECX[31] says a
    // hypervisor is present; on bare metal it returns whatever the CPU
    // returns for leaves past its last one.
    if unsafe { core::arch::x86_64::__cpuid(1) }.ecx & (1 << 31) == 0 {
        return false;
    }
    let ebx: u32;
    let ecx: u32;
    let edx: u32;
    unsafe {
        core::arch::asm!(
            "push rbx",
            "mov eax, 0x40000000",
            "cpuid",
            "mov {ebx:e}, ebx",
            "pop rbx",
            ebx = out(reg) ebx,
            out("eax") _,
            out("ecx") ecx,
            out("edx") edx,
            options(nostack),
        );
    }
    // "Microsoft Hv" as three little-endian u32s:
    //   EBX = 0x7263694D  ('M','i','c','r')
    //   ECX = 0x666F736F  ('o','s','o','f')
    //   EDX = 0x76482074  ('t',' ','H','v')
    ebx == 0x7263694D && ecx == 0x666F736F && edx == 0x76482074
}

fn cpuid_logical_cpu_count() -> u32 {
    let ebx: u32;
    unsafe {
        core::arch::asm!(
            "push rbx",
            "mov eax, 1",
            "cpuid",
            "mov {out:e}, ebx",
            "pop rbx",
            out = out(reg) ebx,
            out("eax") _,
            out("ecx") _,
            out("edx") _,
            options(nostack),
        );
    }
    let count = (ebx >> 16) & 0xFF;
    if count == 0 { 1 } else { count.min(MAX_CPUS as u32) }
}

// =====================================================================
// -----| ACPI MADT discovery |-----
// =====================================================================
//
// The MADT (Multiple APIC Description Table) is the authoritative,
// firmware/hypervisor-provided list of every logical processor and its real
// APIC ID. Unlike CPUID leaf 1's topology field, QEMU always populates the
// MADT correctly according to `-smp N` regardless of which accelerator
// (tcg, kvm, whpx, hvf) is backing the guest, because it's a static table
// built at VM construction time rather than something that has to be
// virtualized per-instruction.

/// An I/O APIC entry (MADT type 1).
#[derive(Clone, Copy, Debug)]
pub struct MadtIoApic {
    pub id:       u8,
    pub address:  u32,
    pub gsi_base: u32,
}

/// An interrupt source override (MADT type 2): ISA IRQ `source` arrives on
/// `gsi` with the given MPS INTI polarity/trigger `flags`.
#[derive(Clone, Copy, Debug)]
pub struct MadtOverride {
    pub bus:    u8,
    pub source: u8,
    pub gsi:    u32,
    pub flags:  u16,
}

/// What the kernel uses from the MADT.
pub struct Madt {
    /// APIC ID of every enabled processor (MADT types 0 and 9).
    pub apic_ids:  alloc::vec::Vec<u32>,
    pub ioapics:   alloc::vec::Vec<MadtIoApic>,
    pub overrides: alloc::vec::Vec<MadtOverride>,
}

/// Read `len` bytes from physical memory via the bootloader's physical
/// memory mapping (`map_physical_memory`), which covers all of low memory
/// and any ACPI tables the firmware reports.
unsafe fn read_phys<T: Copy>(phys_addr: u64) -> T {
    let virt = crate::mm::memory::get_phys_mem_offset().as_u64() + phys_addr;
    unsafe { core::ptr::read_unaligned(virt as *const T) }
}

unsafe fn read_phys_bytes(phys_addr: u64, len: usize) -> &'static [u8] {
    let virt = crate::mm::memory::get_phys_mem_offset().as_u64() + phys_addr;
    unsafe { core::slice::from_raw_parts(virt as *const u8, len) }
}

static RSDP: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The RSDP the bootloader found (main.rs, from BootInfo).
pub fn set_rsdp(phys: u64) {
    RSDP.store(phys, core::sync::atomic::Ordering::Release);
}

/// Locate the RSDP by scanning the two regions the ACPI spec guarantees it
/// lives in on a BIOS boot: the first 1 KiB of the Extended BIOS Data Area,
/// and the BIOS read-only memory space 0xE0000–0xFFFFF. Both are scanned on
/// 16-byte boundaries for the 8-byte signature "RSD PTR ".
fn find_rsdp() -> Option<u64> {
    const SIG: &[u8; 8] = b"RSD PTR ";
    // The bootloader's, when it has one: on UEFI the RSDP is found through
    // the firmware's configuration table, and there is no EBDA to scan.
    match RSDP.load(core::sync::atomic::Ordering::Acquire) {
        0 => {}
        addr => return Some(addr),
    }

    let checksum_ok = |addr: u64, len: usize| -> bool {
        let bytes = unsafe { read_phys_bytes(addr, len) };
        bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
    };

    let scan = |start: u64, end: u64| -> Option<u64> {
        let mut addr = start;
        while addr + 8 <= end {
            let sig = unsafe { read_phys_bytes(addr, 8) };
            if sig == SIG && checksum_ok(addr, 20) {
                return Some(addr);
            }
            addr += 16;
        }
        None
    };

    // EBDA base is a real-mode segment stored as a u16 at physical 0x40E.
    let ebda_seg: u16 = unsafe { read_phys(0x40E) };
    let ebda_base = (ebda_seg as u64) << 4;
    if ebda_base != 0 {
        if let Some(a) = scan(ebda_base, ebda_base + 1024) { return Some(a); }
    }
    scan(0xE0000, 0x100000)
}

/// The physical address of the ACPI table with signature `sig` ("APIC",
/// "FACP", ...), found through the RSDP's XSDT or RSDT.
pub fn acpi_table(sig: &[u8; 4]) -> Option<u64> {
    acpi_tables().into_iter().find(|&t| unsafe { read_phys_bytes(t, 4) } == sig)
}

/// The physical addresses of every table the XSDT (or RSDT) lists.
pub fn acpi_tables() -> alloc::vec::Vec<u64> {
    let mut out = alloc::vec::Vec::new();
    let Some(rsdp_addr) = find_rsdp() else { return out };

    let revision: u8 = unsafe { read_phys(rsdp_addr + 15) };

    // ACPI 2.0+: prefer the XSDT (64-bit pointers) when present and valid.
    let (sdt_addr, entry_size, is_xsdt): (u64, usize, bool) = if revision >= 2 {
        let xsdt_addr: u64 = unsafe { read_phys(rsdp_addr + 24) };
        if xsdt_addr != 0 { (xsdt_addr, 8, true) }
        else {
            let rsdt_addr: u32 = unsafe { read_phys(rsdp_addr + 16) };
            (rsdt_addr as u64, 4, false)
        }
    } else {
        let rsdt_addr: u32 = unsafe { read_phys(rsdp_addr + 16) };
        (rsdt_addr as u64, 4, false)
    };
    if sdt_addr == 0 { return out; }

    // Standard ACPI SDT header: sig[4] len[4] rev[1] checksum[1] oem_id[6]
    // oem_table_id[8] oem_rev[4] creator_id[4] creator_rev[4] = 36 bytes.
    let sdt_len: u32 = unsafe { read_phys(sdt_addr + 4) };
    if (sdt_len as usize) < 36 { return out; }
    let entry_count = (sdt_len as usize - 36) / entry_size;

    for i in 0..entry_count {
        let ptr_addr = sdt_addr + 36 + (i * entry_size) as u64;
        let table_addr: u64 = if is_xsdt {
            unsafe { read_phys::<u64>(ptr_addr) }
        } else {
            unsafe { read_phys::<u32>(ptr_addr) as u64 }
        };
        if table_addr != 0 {
            out.push(table_addr);
        }
    }
    out
}

/// Parse the MADT (signature "APIC") reachable from the RSDP: the APIC ID of
/// every enabled processor, plus the I/O APICs and ISA interrupt overrides.
/// Returns `None` if there is no MADT or it lists no enabled processor.
pub fn parse_madt() -> Option<Madt> {
    let madt_addr = acpi_table(b"APIC")?;

    let madt_len: u32 = unsafe { read_phys(madt_addr + 4) };
    if (madt_len as usize) < 44 { return None; }

    let mut apic_ids = alloc::vec::Vec::new();
    let mut ioapics = alloc::vec::Vec::new();
    let mut overrides = alloc::vec::Vec::new();
    let mut offset: u64 = madt_addr + 44; // past header + local_apic_addr + flags
    let end: u64 = madt_addr + madt_len as u64;

    while offset + 2 <= end {
        let entry_type: u8 = unsafe { read_phys(offset) };
        let entry_len: u8  = unsafe { read_phys(offset + 1) };
        if entry_len < 2 { break; } // malformed — avoid an infinite loop

        if entry_type == 0 && entry_len as u64 >= 8 {
            // Processor Local APIC: acpi_id[1] apic_id[1] flags[4]
            let apic_id: u8 = unsafe { read_phys(offset + 3) };
            let flags: u32  = unsafe { read_phys(offset + 4) };
            const ENABLED: u32 = 1 << 0;
            if flags & ENABLED != 0 && !apic_ids.contains(&(apic_id as u32)) {
                apic_ids.push(apic_id as u32);
            }
        } else if entry_type == 9 && entry_len as u64 >= 16 {
            // Processor Local x2APIC: reserved[2] x2apic_id[4] flags[4]
            // acpi_uid[4]. Firmware lists CPUs whose IDs don't fit in 8 bits
            // here (and, on some machines, every CPU).
            let apic_id: u32 = unsafe { read_phys(offset + 4) };
            let flags: u32   = unsafe { read_phys(offset + 8) };
            if flags & 1 != 0 && !apic_ids.contains(&apic_id) {
                apic_ids.push(apic_id);
            }
        } else if entry_type == 1 && entry_len as u64 >= 12 {
            // I/O APIC: id[1] reserved[1] address[4] gsi_base[4]
            ioapics.push(MadtIoApic {
                id:       unsafe { read_phys(offset + 2) },
                address:  unsafe { read_phys(offset + 4) },
                gsi_base: unsafe { read_phys(offset + 8) },
            });
        } else if entry_type == 2 && entry_len as u64 >= 10 {
            // Interrupt source override: bus[1] source[1] gsi[4] flags[2]
            overrides.push(MadtOverride {
                bus:    unsafe { read_phys(offset + 2) },
                source: unsafe { read_phys(offset + 3) },
                gsi:    unsafe { read_phys(offset + 4) },
                flags:  unsafe { read_phys(offset + 8) },
            });
        }
        // Types 4 and 10 (LINT NMI wiring, xAPIC and x2APIC) aren't used:
        // the LINT pins keep the firmware's setup.

        offset += entry_len as u64;
    }

    if apic_ids.is_empty() { None } else { Some(Madt { apic_ids, ioapics, overrides }) }
}

// ── AP entry point ─────────────────────────────────────────────────────

/// How many user-process threads each CPU runs. A CPU can run any number
/// (kthread switches between them); APs take new processes least-loaded first.
pub static USER_THREADS: [core::sync::atomic::AtomicU32; MAX_CPUS] =
    [const { core::sync::atomic::AtomicU32::new(0) }; MAX_CPUS];

/// The online AP that isn't reserved and runs the fewest user threads: where
/// a program's new thread goes. None: there's no such AP.
pub fn least_loaded_ap() -> Option<usize> {
    least_loaded_in(CPU_ONLINE.load(Ordering::Acquire) & !reserved_mask() & !1)
}

// -----| reserved CPUs (NATIVE_ABI_DESIGN.md §10, perf.cores) |-----
//
// A native app with the perf.cores grant can have CPUs to itself
// (native/hw.rs reserve): while one is reserved, no other process's thread
// starts there (nt::process::run_thread_on and start_thread), kernel threads
// asked for it go elsewhere (kthread::spawn_on), its park loop doesn't help
// with `workers` batches, and device interrupts are moved off it (nt::ntos::pnp; the I/O APIC and the USB controller already
// go to CPU 0, which is never reserved). Threads move only when
// another CPU takes them (kthread::take_waiting), so only a CPU nothing else
// runs on can be reserved: deciding that, and starting a thread on a CPU or moving
// one there, happen under `PLACING`, so neither can slip past the other.

/// Who each CPU is reserved for (a pid; 0: nobody).
static RESERVED_BY: [core::sync::atomic::AtomicU32; MAX_CPUS] = [const { core::sync::atomic::AtomicU32::new(0) }; MAX_CPUS];
/// The same as a mask.
static RESERVED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Held while a thread is put on a CPU (choosing it and adding it to the
/// CPU's list) and while CPUs are reserved. Kernel code isn't preempted, so
/// whoever holds it doesn't wait on a thread that can't run.
pub static PLACING: spin::Mutex<()> = spin::Mutex::new(());

/// The pid `cpu` is reserved for, 0 for none.
pub fn reserved_by(cpu: usize) -> u32 {
    if cpu < MAX_CPUS { RESERVED_BY[cpu].load(Ordering::Acquire) } else { 0 }
}

/// Every reserved CPU.
pub fn reserved_mask() -> u64 {
    RESERVED.load(Ordering::Acquire)
}

/// The online CPUs process `pid` may run threads on: not reserved for
/// another.
pub fn usable_by(pid: u32) -> u64 {
    let mut m = CPU_ONLINE.load(Ordering::Acquire);
    let r = reserved_mask();
    for c in 0..MAX_CPUS {
        if r & (1u64 << c) != 0 && RESERVED_BY[c].load(Ordering::Acquire) != pid {
            m &= !(1u64 << c);
        }
    }
    m
}

/// `cpu`, or where else work meant for it goes if it is reserved for
/// someone other than `pid` (0: kernel work): the least busy CPU nothing
/// reserved, an AP before CPU 0.
pub fn unreserved_or(cpu: usize, pid: u32) -> usize {
    let by = reserved_by(cpu);
    if by == 0 || by == pid {
        return cpu;
    }
    let free = CPU_ONLINE.load(Ordering::Acquire) & !reserved_mask();
    least_loaded_in(free & !1).or_else(|| least_loaded_in(free)).unwrap_or(0)
}

/// Reserve `cpu` for `pid` (PLACING held): false if it is reserved already.
pub fn reserve(_placing: &spin::MutexGuard<'_, ()>, cpu: usize, pid: u32) -> bool {
    if cpu == 0 || cpu >= MAX_CPUS || pid == 0 {
        return false;
    }
    if RESERVED_BY[cpu].compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return false;
    }
    RESERVED.fetch_or(1u64 << cpu, Ordering::AcqRel);
    true
}

/// Reserve for `pid` the CPUs of `cand` it may have (`one`: just one of
/// them), in place of those it has: a CPU that is online, not 0, not
/// another's, and where `free` says nothing else runs. At least one AP
/// is left to everyone else. Nothing changes if none qualifies. The CPUs
/// it has now; 0 if none qualified.
pub fn reserve_set(pid: u32, cand: u64, one: bool, free: impl Fn(usize) -> bool) -> u64 {
    if pid == 0 {
        return 0;
    }
    let g = PLACING.lock();
    let online = CPU_ONLINE.load(Ordering::Acquire);
    let mine = |c: usize| RESERVED_BY[c].load(Ordering::Acquire) == pid;
    let others = reserved_mask() & !(0..MAX_CPUS).filter(|&c| mine(c)).fold(0u64, |m, c| m | 1u64 << c);
    let mut picked = 0u64;
    for c in 1..MAX_CPUS {
        let bit = 1u64 << c;
        if cand & bit != 0 && online & bit != 0 && others & bit == 0 && free(c) {
            picked |= bit;
            if one {
                break;
            }
        }
    }
    // The APs nobody else holds: one of them stays unreserved.
    let aps = online & !1 & !others;
    if picked != 0 && picked == aps {
        picked &= !(1u64 << (63 - picked.leading_zeros()));
    }
    if picked == 0 {
        return 0;
    }
    for c in 0..MAX_CPUS {
        if mine(c) && picked & (1u64 << c) == 0 {
            RESERVED.fetch_and(!(1u64 << c), Ordering::AcqRel);
            RESERVED_BY[c].store(0, Ordering::Release);
        }
    }
    for c in 0..MAX_CPUS {
        if picked & (1u64 << c) != 0 && !mine(c) {
            reserve(&g, c, pid);
        }
    }
    picked
}

/// Give back every CPU reserved for `pid`; the mask of those it had.
pub fn release_reserved(pid: u32) -> u64 {
    if pid == 0 {
        return 0;
    }
    let _g = PLACING.lock();
    let mut freed = 0u64;
    for c in 0..MAX_CPUS {
        if RESERVED_BY[c].load(Ordering::Acquire) == pid {
            RESERVED.fetch_and(!(1u64 << c), Ordering::AcqRel);
            RESERVED_BY[c].store(0, Ordering::Release);
            freed |= 1u64 << c;
        }
    }
    freed
}

/// The online CPU in `mask` running the fewest user threads (ties: not CPU
/// 0, then the lowest number); None if none in it is online.
pub fn least_loaded_in(mask: u64) -> Option<usize> {
    let online = CPU_ONLINE.load(Ordering::Acquire) & mask;
    (0..MAX_CPUS)
        .filter(|&c| online & (1u64 << c) != 0)
        .min_by_key(|&c| (USER_THREADS[c].load(Ordering::Acquire), c == 0, c))
}

/// An AP's boot thread: the CPU's worker loop (HAL step 7B).
///
/// Each pass it helps with any posted `workers::for_each` batch, gives the
/// CPU to a thread that waits for it, takes over one that waits for its turn
/// on another CPU, and otherwise halts until an interrupt: its timer's, when
/// something is due (arch/rest.rs), or a wake IPI. A running process is preempted back to this loop every slice (the AP timer
/// handler calls `kthread::preempt_from_timer`), so batches never wait
/// behind it for long. APs used to run one process to completion here and
/// do nothing else.
pub fn park_and_wait_for_work() -> ! {
    let cpu = cpu_index();
    loop {
        // S3 sleep: stop here, where this CPU holds nothing (sleep.rs).
        if crate::sys::sleep::freeze_requested() {
            crate::sys::sleep::freeze_here(cpu);
            continue;
        }
        // A reserved CPU runs only its app's threads: no batches.
        let reserved = reserved_by(cpu) != 0;
        if !reserved && crate::sched::workers::pending() {
            crate::sched::kthread::leave_lookout(cpu);
            if crate::sched::workers::help() {
                continue;
            }
        }
        if crate::sched::kthread::idle_yield() {
            continue;
        }
        // (A reserved CPU takes nobody's threads: no use asking it to.)
        if !reserved {
            IDLE_APS.fetch_or(1u64 << cpu, Ordering::AcqRel);
        }
        if crate::sched::kthread::take_waiting(0) {
            IDLE_APS.fetch_and(!(1u64 << cpu), Ordering::AcqRel);
            continue;
        }
        x86_64::instructions::interrupts::disable();
        // With interrupts off, so that whoever asks something of this CPU from
        // here on wakes it from the sleep: what came before is looked for now.
        let asked = !reserved && (crate::sched::workers::pending() || IDLE_APS.load(Ordering::Acquire) & (1u64 << cpu) == 0);
        if asked || crate::sys::sleep::freeze_requested() {
            x86_64::instructions::interrupts::enable();
        } else {
            crate::sched::kthread::rest_counted(cpu, || crate::arch::cpupower::idle(None));
        }
        IDLE_APS.fetch_and(!(1u64 << cpu), Ordering::AcqRel);
    }
}

/// The APs with nothing to do: bit n is CPU n's.
static IDLE_APS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Wake an AP with nothing to do, if there is one: a thread that it may take
/// over waits on a busy CPU (kthread::take_waiting). Each is asked once.
pub fn wake_idle_ap() {
    let idle = IDLE_APS.load(Ordering::Acquire) & !(1u64 << cpu_index());
    if idle != 0 {
        let cpu = idle.trailing_zeros() as usize;
        if IDLE_APS.fetch_and(!(1u64 << cpu), Ordering::AcqRel) & (1u64 << cpu) != 0 {
            wake_cpu(cpu);
        }
    }
}

/// Is there an AP with nothing to do?
pub fn any_idle_ap() -> bool {
    IDLE_APS.load(Ordering::Acquire) != 0
}

/// Wake every other CPU from `hlt` (fixed IPI on the AP timer vector, whose
/// handler only acknowledges it). Used when work is posted for them.
pub fn wake_aps() {
    if LAPIC_BASE.load(Ordering::Relaxed) == 0 || CPU_ONLINE.load(Ordering::Acquire).count_ones() <= 1 {
        return;
    }
    // ICR: destination shorthand "all excluding self" (bits 18-19 = 11),
    // level assert, fixed delivery.
    let icr = 0x000C_4000 | crate::arch::interrupts::AP_TIMER_VECTOR as u32;
    x86_64::instructions::interrupts::without_interrupts(|| unsafe {
        send_icr(0, icr);
    });
}

/// Wake CPU `cpu` from `hlt` (the same IPI as `wake_aps`, to that CPU
/// only): a thread there has become ready to run (kthread::unblock).
pub fn wake_cpu(cpu: usize) {
    if cpu >= MAX_CPUS || LAPIC_BASE.load(Ordering::Relaxed) == 0 || CPU_ONLINE.load(Ordering::Acquire) & (1u64 << cpu) == 0 {
        return;
    }
    let id = unsafe { (*percpu_ptr(cpu)).apic_id } as u32;
    // Physical destination, level assert, fixed delivery.
    let icr = 0x0000_4000 | crate::arch::interrupts::AP_TIMER_VECTOR as u32;
    x86_64::instructions::interrupts::without_interrupts(|| unsafe {
        send_icr(id, icr);
    });
}

/// CPU `cpu`'s local APIC id, if it is online.
pub fn apic_id_of(cpu: usize) -> Option<u32> {
    (cpu < MAX_CPUS && CPU_ONLINE.load(Ordering::Acquire) & (1u64 << cpu) != 0)
        .then(|| unsafe { (*percpu_ptr(cpu)).apic_id } as u32)
}

/// How an APIC id splits into package, core and hardware thread: the low
/// `smt_bits` number the threads of a core, the bits up to `package_shift`
/// the core within its package, the rest the package. From CPUID leaf 0x1F
/// (V2 extended topology), else 0x0B; the widths are the same on every CPU.
/// Without either, each CPU counts as its own core of one package.
pub struct TopologyBits {
    pub smt_bits: u32,
    pub package_shift: u32,
    /// Neither leaf was there: the split is a guess.
    pub guessed: bool,
}

pub fn topology_bits() -> TopologyBits {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let max = __cpuid(0).eax;
    let leaf = [0x1Fu32, 0x0B].into_iter().find(|&l| max >= l && __cpuid_count(l, 0).ebx & 0xFFFF != 0);
    let Some(leaf) = leaf else {
        return TopologyBits { smt_bits: 0, package_shift: 32, guessed: true };
    };
    let (mut smt_bits, mut package_shift) = (0, 0);
    for sub in 0..8 {
        let r = __cpuid_count(leaf, sub);
        let kind = (r.ecx >> 8) & 0xFF;
        if kind == 0 {
            break;
        }
        let shift = r.eax & 0x1F;
        if kind == 1 {
            smt_bits = shift;
        }
        // The last level's shift is the package's.
        package_shift = shift;
    }
    TopologyBits { smt_bits, package_shift: package_shift.max(smt_bits), guessed: false }
}

/// At a kernel panic: an NMI to every other CPU, whose handler halts it for
/// good once `crash::stopping()` (interrupts.rs). Waits a little at most.
pub fn stop_others() {
    if LAPIC_BASE.load(Ordering::Relaxed) == 0 || CPU_ONLINE.load(Ordering::Acquire).count_ones() <= 1 {
        return;
    }
    // ICR: "all excluding self", level assert, NMI delivery (100b).
    unsafe {
        send_icr(0, 0x000C_4400);
    }
    // Let them reach the handler before anything they hold is taken.
    for _ in 0..2_000_000 {
        core::hint::spin_loop();
    }
}

// -----| pages taken away from a running program |-----
//
// The other CPUs a program runs on may still have a page in their TLBs. They
// are told with an NMI: system calls run with interrupts off, and one could
// be waiting for a lock the asking CPU holds, so an ordinary interrupt might
// never be taken. NMIs that arrive together are merged, so each CPU has a
// count of what it's been asked and one of what it has answered.
static FLUSH_ASKED: [core::sync::atomic::AtomicU64; MAX_CPUS] = [const { core::sync::atomic::AtomicU64::new(0) }; MAX_CPUS];
static FLUSH_DONE: [core::sync::atomic::AtomicU64; MAX_CPUS] = [const { core::sync::atomic::AtomicU64::new(0) }; MAX_CPUS];

/// Every other CPU on the page tables at `cr3` forgets what it remembers of
/// them, before this returns. False if one never answered.
#[must_use]
pub fn flush_others(cr3: u64) -> bool {
    flush_those(|cpu| crate::mm::address_space::loaded_on(cpu, cr3))
}

/// Every other CPU, whatever page tables it's on: for the kernel's pages.
#[must_use]
pub fn flush_all_others() -> bool {
    flush_those(|_| true)
}

fn flush_those(on: impl Fn(usize) -> bool) -> bool {
    core::sync::atomic::fence(Ordering::SeqCst);
    let online = CPU_ONLINE.load(Ordering::Acquire);
    if online.count_ones() <= 1 {
        return true;
    }
    let me = cpu_index();
    let mut waiting = 0u64;
    let mut ticket = [0u64; MAX_CPUS];
    for cpu in (0..MAX_CPUS).filter(|&c| c != me && online & (1 << c) != 0) {
        if on(cpu) {
            ticket[cpu] = FLUSH_ASKED[cpu].fetch_add(1, Ordering::SeqCst) + 1;
            waiting |= 1 << cpu;
            let id = unsafe { (*percpu_ptr(cpu)).apic_id } as u32;
            // Physical destination, level assert, NMI delivery (100b).
            x86_64::instructions::interrupts::without_interrupts(|| unsafe { send_icr(id, 0x0000_4400) });
        }
    }
    let start = crate::arch::time::now_ms();
    for cpu in (0..MAX_CPUS).filter(|&c| waiting & (1 << c) != 0) {
        let mut spins = 0u64;
        while FLUSH_DONE[cpu].load(Ordering::Acquire) < ticket[cpu] {
            core::hint::spin_loop();
            spins += 1;
            // A CPU that went offline (S3) answers nothing, and comes back
            // with nothing remembered.
            if CPU_ONLINE.load(Ordering::Relaxed) & (1 << cpu) == 0 {
                break;
            }
            if spins % 0x10_0000 == 0 && crate::arch::time::now_ms().saturating_sub(start) > 5000 {
                crate::serial_println!("[SMP] CPU {} didn't answer a TLB flush", cpu);
                return false;
            }
        }
    }
    true
}

/// In the NMI handler: do what `flush_others` asks of this CPU, if anything.
pub fn answer_flush() {
    let cpu = cpu_index();
    let asked = FLUSH_ASKED[cpu].load(Ordering::SeqCst);
    if FLUSH_DONE[cpu].load(Ordering::Relaxed) != asked {
        crate::mm::address_space::flush_here();
        FLUSH_DONE[cpu].store(asked, Ordering::Release);
    }
}

/// An NMI to the BSP (CPU 0), from another CPU: the hang watchdog
/// (sys/watchdog.rs). An NMI is taken whatever IRQL or interrupt flag the
/// BSP is stuck at.
pub fn nmi_bsp() -> bool {
    if LAPIC_BASE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let id = unsafe { (*percpu_ptr(0)).apic_id } as u32;
    // Physical destination, level assert, NMI delivery (100b).
    unsafe { send_icr(id, 0x0000_4400) }
}

/// An NMI to CPU `cpu` (an online one): the watchdog's sample of where it
/// is (sys/watchdog.rs `sample_cpu`). False if it can't be sent.
pub fn nmi_cpu(cpu: usize) -> bool {
    if LAPIC_BASE.load(Ordering::Relaxed) == 0 || cpu >= MAX_CPUS || CPU_ONLINE.load(Ordering::Acquire) & (1 << cpu) == 0 {
        return false;
    }
    let id = unsafe { (*percpu_ptr(cpu)).apic_id } as u32;
    unsafe { send_icr(id, 0x0000_4400) }
}

/// Each AP jumps here after the SIPI.
///
/// At this point the AP is in 64-bit mode (QEMU qemu64 CPU) with:
///   • no GDT of its own   → we load one immediately
///   • no IDT loaded       → we load the shared IDT
///   • LAPIC enabled but timer not configured
///   • interrupts disabled (by INIT)
///
/// We keep this function `#[no_mangle]` so the SIPI target address can be
/// computed at compile time from the symbol, and `extern "C"` to get a
/// predictable calling convention when invoked from inline asm.
#[unsafe(no_mangle)]
pub extern "C" fn ap_entry(cpu_index: u32) -> ! {
    // 0. The same APIC mode as the BSP, before anything reads the APIC ID.
    enter_x2apic_if_needed();

    // 1. Load this AP's own GDT + TSS (unique stacks per CPU).
    //    init_ap() also calls init_percpu(cpu_index) internally.
    crate::arch::gdt::init_ap(cpu_index as usize);

    // 2. Load the shared IDT (already built on the BSP).
    crate::arch::interrupts::init_idt_ap();

    // 2b. SSE is per-CPU state: without this the AP #UDs on its first SSE
    //     instruction (the first syscall it handles, or the app itself).
    enable_sse();
    init_pat();
    crate::arch::cpupower::init_cpu(false);
    crate::arch::cpuinfo::record(cpu_index as usize);
    crate::sys::mce::enable();

    // 3. Enable the LAPIC and configure the timer on this core.
    unsafe {
        // Spurious vector 0xFF — enables the LAPIC.
        lapic_write(LAPIC_SVR, 0x100 | 0xFF);
        // Timer: periodic, on the dedicated AP-timer vector. NOT vector 32: that is the
        // BSP's PIT handler, which bumps the global TICKS clock, runs the scheduler tick and
        // acks the legacy PIC -- and never sends a LAPIC EOI, so an AP would get exactly one
        // tick and then never wake from `hlt` again (see interrupts::AP_TIMER_VECTOR).
        lapic_write(LAPIC_TIMER_LVT,     0x20000 | crate::arch::interrupts::AP_TIMER_VECTOR as u32); // periodic
        lapic_write(LAPIC_TIMER_DIVIDE,  LAPIC_DIVIDE_16);
        lapic_write(LAPIC_TIMER_INITIAL, lapic_timer_ticks_per_ms()); // 1 ms period
    }

    // 4. Enable SYSCALL/SYSRET on this AP using the same MSR values as the BSP.
    crate::arch::interrupts::init_syscall_ap();

    // 5. Mark this CPU as online.
    CPU_ONLINE.fetch_or(1u64 << cpu_index, Ordering::Release);
    crate::serial_println!("[SMP] CPU {} online (APIC ID {})", cpu_index, current_apic_id());

    // 6. Enable interrupts and park — the scheduler will give this core work.
    unsafe { core::arch::asm!("sti"); }
    park_and_wait_for_work()
}

// ── BSP startup sequence ───────────────────────────────────────────────

/// Called from `kernel_main` after the heap, GDT, and IDT are live.
///
/// 1. Discover LAPIC base and CPU count.
/// 2. Map the LAPIC into the virtual address space.
/// 3. Enable the BSP's LAPIC.
/// 4. Send INIT + SIPI × 2 to each AP.
/// 5. Wait for all APs to check in (with a 200 ms timeout per AP).
pub fn init(
    mapper:           &mut impl Mapper<Size4KiB>,
    frame_allocator:  &mut impl FrameAllocator<Size4KiB>,
) {
    // ── 1. Discover ──────────────────────────────────────────────────────
    let lapic_phys = read_lapic_phys_base_proper();

    // Prefer the ACPI MADT: it's the firmware/hypervisor's own authoritative
    // processor list and is populated correctly by QEMU according to
    // `-smp N` regardless of accelerator. CPUID leaf 1's topology field is
    // kept only as a fallback — under some hypervisors (WHPX in particular)
    // it can reflect host topology rather than the guest's requested count,
    // which is why this previously reported "1 CPU" even when more were
    // requested on the command line.
    let madt = parse_madt();
    let (cpu_count, apic_ids): (u32, alloc::vec::Vec<u32>) = match &madt {
        Some(m) => {
            let n = (m.apic_ids.len() as u32).min(MAX_CPUS as u32);
            crate::serial_println!("[SMP] MADT reports {} enabled processor(s): {:?}", m.apic_ids.len(), m.apic_ids);
            if m.apic_ids.len() > MAX_CPUS {
                crate::serial_println!("[SMP] only the first {} are started (MAX_CPUS)", MAX_CPUS);
            }
            (n, m.apic_ids.clone())
        }
        None => {
            let n = cpuid_logical_cpu_count();
            crate::serial_println!("[SMP] MADT not found/parseable — falling back to CPUID leaf 1 ({})", n);
            // Fallback assumes the common QEMU layout: sequential APIC IDs 0..N-1.
            (n, (0..n).collect())
        }
    };

    // x2APIC: keep it if the firmware handed over in it (leaving it means
    // disabling the APIC); switch to it if an APIC ID doesn't fit in 8 bits.
    // VEILOS_X2APIC=1 at build time switches anyway, for testing on machines
    // whose firmware stays in xAPIC mode.
    let apic_base = unsafe { rdmsr(IA32_APIC_BASE) };
    let wide_ids = apic_ids.iter().any(|&id| id >= 255);
    let forced = option_env!("VEILOS_X2APIC") == Some("1");
    if apic_base & APIC_BASE_EXTD != 0 {
        X2APIC.store(true, Ordering::Release);
        crate::serial_println!("[SMP] the firmware left the APICs in x2APIC mode: using it");
    } else if (wide_ids || forced) && x2apic_supported() {
        X2APIC.store(true, Ordering::Release);
        enter_x2apic_if_needed();
        crate::serial_println!("[SMP] x2APIC mode on ({})", if wide_ids { "APIC IDs above 254" } else { "VEILOS_X2APIC" });
    } else if wide_ids {
        crate::serial_println!("[SMP] WARN: APIC IDs above 254 but no x2APIC: those CPUs can't be reached");
    }

    crate::serial_println!("[SMP] LAPIC phys base: {:#012x}", lapic_phys);
    crate::serial_println!("[SMP] Logical CPU count: {}", cpu_count);
    crate::println!("[SMP] {} logical CPUs detected", cpu_count);

    CPU_COUNT.store(cpu_count, Ordering::Release);

    // ── 2. Map the LAPIC page ─────────────────────────────────────────────
    // The LAPIC is MMIO — it must be mapped as uncacheable (NO_CACHE). In
    // x2APIC mode it isn't used, but LAPIC_BASE still says "set up".
    let lapic_virt = lapic_phys; // identity map for simplicity
    let flags = PageTableFlags::PRESENT
              | PageTableFlags::WRITABLE
              | PageTableFlags::NO_CACHE;
    {
        let phys_frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(lapic_phys));
        let virt_page  = Page::<Size4KiB>::containing_address(VirtAddr::new(lapic_virt));
        unsafe {
            match mapper.map_to(virt_page, phys_frame, flags, frame_allocator) {
                Ok(tlb) => tlb.flush(),
                Err(_)  => {} // already mapped (e.g. if BIOS identity-mapped it)
            }
        }
    }
    LAPIC_BASE.store(lapic_virt as u32, Ordering::Release);

    // ── 3. Enable BSP LAPIC ───────────────────────────────────────────────
    unsafe {
        // Spurious Interrupt Vector Register: bit 8 = APIC Software Enable.
        lapic_write(LAPIC_SVR, 0x100 | 0xFF);
    }
    calibrate_lapic_timer();

    if cpu_count <= 1 {
        crate::serial_println!("[SMP] Single CPU — skipping AP startup.");
        return;
    }

    // ── WHPX / Hyper-V guard ────────────────────────────────────────────────────
    //
    // WHPX (Windows Hypervisor Platform) is built on Hyper-V and does not
    // support running guest code in 16-bit real mode. After SIPI the AP would
    // immediately take an Unrecoverable VP exit (exit code 4) and crash the VM.
    // Hyper-V identifies itself via CPUID leaf 0x40000000 returning
    // "Microsoft Hv" in EBX:ECX:EDX. When detected, skip AP startup entirely.
    if running_under_hyper_v() {
        crate::serial_println!(
            "[SMP] WARNING: Hyper-V/WHPX detected. 16-bit real-mode AP trampoline is "
        );
        crate::serial_println!(
            "[SMP]   not supported under this hypervisor. Running single-core."
        );
        crate::serial_println!(
            "[SMP]   To enable SMP: use -accel tcg,thread=multi -smp N instead of whpx."
        );
        CPU_COUNT.store(1, Ordering::Release);
        return;
    }

    // ── 4. Install the real AP trampoline ───────────────────────────────
    //
    // Every AP, on every accelerator, starts in 16-bit real mode after SIPI
    // — there is no "starts directly in long mode" special case for any
    // guest CPU model. A previous version of this code assumed one existed
    // and pointed SIPI straight at `ap_entry` (a 64-bit function) with no
    // real code ever placed at the SIPI vector; every AP jumped into
    // effectively empty low memory and silently never came up, which is why
    // only the BSP was ever online regardless of `-smp N`.
    install_ap_trampoline(mapper, frame_allocator);

    // ── 5. Start APs ──────────────────────────────────────────────────────
    //
    // The boot protocol (Intel SDM Vol.3 §8.4.4):
    //   a) INIT IPI  — resets the AP; it enters wait-for-SIPI state.
    //   b) 10 ms delay
    //   c) SIPI #1   — sends the startup vector (AP begins executing there).
    //   d) 200 µs delay
    //   e) SIPI #2   — in case #1 was missed.
    //
    // The SIPI vector byte encodes a 4 KiB-page-aligned address in the first
    // 1 MiB: real_mode_addr = vector << 12. Vector 0x08 → 0x8000, matching
    // AP_TRAMPOLINE_PHYS above.

    let bsp_apic_id = current_apic_id();

    let mut cpu_index: u32 = 0;
    for &ap_apic_id in apic_ids.iter() {
        if ap_apic_id == bsp_apic_id { continue; }
        if !x2apic() && ap_apic_id > 255 { continue; }
        cpu_index += 1;
        if cpu_index >= cpu_count { break; }

        crate::serial_println!("[SMP] Starting AP index {} (APIC ID {})", cpu_index, ap_apic_id);

        // Give this AP its own boot/idle stack and tell the trampoline where
        // to jump once it reaches long mode. Written fresh for each AP — they
        // come up strictly one at a time (we wait for CPU_ONLINE below
        // before touching the parameter block again).
        //
        // This must NOT be the AP's syscall stack: ap_entry and
        // park_and_wait_for_work live on this stack for the AP's whole life,
        // and launch_into_usermode saves its long-jump RSP here. The stack is
        // leaked on purpose — the AP never stops using it.
        let boot_stack: &'static mut [u8] = alloc::vec![0u8; AP_BOOT_STACK_SIZE].leak();
        let stack_top = (boot_stack.as_ptr() as u64 + AP_BOOT_STACK_SIZE as u64) & !0xF;
        write_ap_params(cpu_index, stack_top);

        unsafe {
            // a) INIT IPI
            // Delivery mode 5 (INIT), Level=Assert, all others 0.
            lapic_send_ipi(ap_apic_id, 0x0000_4500);

            // b) 10 ms delay
            crate::arch::time::delay_ms(10);

            // c) SIPI #1 — vector byte = 0x08 (address 0x8000, where the real
            //    trampoline installed above now lives).
            lapic_send_ipi(ap_apic_id, 0x0000_4608); // delivery=STARTUP, vector=0x08

            // d) 200 µs delay
            crate::arch::time::delay_us(200);

            // e) SIPI #2
            lapic_send_ipi(ap_apic_id, 0x0000_4608);
        }

        // ── 6. Wait for AP to come online (200 ms timeout) ────────────────
        let online = crate::arch::time::spin_until(200_000, || {
            CPU_ONLINE.load(Ordering::Acquire) & (1u64 << cpu_index) != 0
        });
        if !online {
            crate::serial_println!(
                "[SMP] AP index {} (APIC ID {}) did not come online within 200 ms — skipping.",
                cpu_index, ap_apic_id
            );
            // Reduce the advertised CPU count so the scheduler doesn't
            // try to assign work to a core that never woke up.
            CPU_COUNT.fetch_sub(1, Ordering::AcqRel);
        }
    }

    let online = CPU_ONLINE.load(Ordering::Acquire).count_ones();
    crate::println!("[SMP] {}/{} CPUs online.", online, cpu_count);
    crate::serial_println!("[SMP] init complete. Online mask: {:#010b}{}", CPU_ONLINE.load(Ordering::Acquire),
        if x2apic() { " (x2APIC)" } else { "" });
}

/// The BSP's 1 ms tick from its LAPIC timer, on the PIT's vector 32
/// (interrupts::check_tick_source). False if the LAPIC isn't set up.
pub fn start_bsp_tick() -> bool {
    if LAPIC_BASE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    unsafe { lapic_write(LAPIC_TIMER_DIVIDE, LAPIC_DIVIDE_16) };
    timer_every_ms();
    true
}

/// The BSP's LAPIC timer off (masked): the PIT ticks after all.
pub fn stop_bsp_tick() {
    unsafe {
        lapic_write(LAPIC_TIMER_LVT, 1 << 16 | timer_vector());
        lapic_write(LAPIC_TIMER_INITIAL, 0);
    }
}

/// The LAPIC timer's rate was measured.
pub fn lapic_timer_calibrated() -> bool {
    LAPIC_TICKS_PER_MS.load(Ordering::Relaxed) != 0
}

/// The vector of this CPU's timer interrupt.
fn timer_vector() -> u32 {
    if cpu_index() == 0 { crate::arch::interrupts::InterruptIndex::Timer as u32 } else { crate::arch::interrupts::AP_TIMER_VECTOR as u32 }
}

/// This CPU's timer interrupt every millisecond.
pub fn timer_every_ms() {
    unsafe {
        lapic_write(LAPIC_TIMER_LVT, 0x20000 | timer_vector()); // periodic
        lapic_write(LAPIC_TIMER_INITIAL, lapic_timer_ticks_per_ms());
    }
}

/// This CPU's timer interrupt once, in `us` microseconds (arch/rest.rs).
pub fn timer_once(us: u64) {
    let counts = (us * lapic_timer_ticks_per_ms() as u64).div_ceil(1000).clamp(1, u32::MAX as u64);
    unsafe {
        lapic_write(LAPIC_TIMER_LVT, timer_vector()); // one-shot
        lapic_write(LAPIC_TIMER_INITIAL, counts as u32);
    }
}

/// Send an EOI to the LAPIC on the current CPU.
/// Called at the end of every hardware interrupt handler.
#[inline(always)]
/// Interrupt this CPU on `vector` (fixed delivery, the LAPIC's "self"
/// shorthand). It is taken once interrupts are on and the vector's priority
/// class is above CR8. False without a local APIC.
pub fn self_ipi(vector: u8) -> bool {
    if LAPIC_BASE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    unsafe { send_icr(0, vector as u32 | 1 << 18) }
}

pub fn lapic_eoi() {
    if LAPIC_BASE.load(Ordering::Relaxed) != 0 {
        unsafe { lapic_write(LAPIC_EOI, 0); }
    }
}

// ── S3 sleep support (sys/sleep.rs) ───────────────────────────────────

/// LAPIC registers this CPU's own setup wrote; all lost in S3. The SVR is
/// first (it enables the APIC), the timer's initial count last (it starts
/// the timer).
const LAPIC_KEPT: [usize; 10] = [
    LAPIC_SVR, 0x080, LAPIC_TIMER_DIVIDE, LAPIC_TIMER_LVT, 0x330, 0x340, 0x350, 0x360, 0x370, LAPIC_TIMER_INITIAL,
];

/// This CPU's LAPIC setup, for `lapic_restore` after S3.
pub fn lapic_save() -> [u32; 10] {
    let mut v = [0u32; 10];
    if LAPIC_BASE.load(Ordering::Relaxed) == 0 {
        return v;
    }
    for (i, &r) in LAPIC_KEPT.iter().enumerate() {
        v[i] = unsafe { lapic_read(r) };
    }
    v
}

pub fn lapic_restore(v: &[u32; 10]) {
    if LAPIC_BASE.load(Ordering::Relaxed) == 0 {
        return;
    }
    for (i, &r) in LAPIC_KEPT.iter().enumerate() {
        unsafe { lapic_write(r, v[i]) };
    }
}

/// Where the firmware enters on wake from S3 (the FACS waking vector): a far
/// jump to the trampoline at 0x0800:0000, so the trampoline sees CS = 0x800
/// whether the firmware enters as 0x81F:0 or 0:0x81F0.
pub const WAKE_VECTOR: u64 = AP_TRAMPOLINE_PHYS + 0x1F0;

/// Put the trampoline back at 0x8000 (low memory the firmware may have
/// used meanwhile), with the wake stub at `WAKE_VECTOR`, and its
/// parameters: this CR3 (below 4 GiB), `entry(cpu)` on `stack_top`.
/// False if CR3 is above 4 GiB (the trampoline's 32-bit stage can't load it).
pub fn prepare_trampoline(cpu: u32, entry: u64, stack_top: u64) -> bool {
    use x86_64::registers::control::Cr3;
    let cr3 = Cr3::read().0.start_address().as_u64();
    if cr3 >= 1 << 32 {
        return false;
    }
    let copy = (crate::mm::memory::get_phys_mem_offset().as_u64() + AP_TRAMPOLINE_PHYS) as *mut u8;
    unsafe {
        core::ptr::copy_nonoverlapping(AP_TRAMPOLINE_BYTES.as_ptr(), copy, AP_TRAMPOLINE_BYTES.len());
        // CMOS 0x01 (the RTC's seconds alarm) <- 1: the wake progress mark
        // "the firmware ran the wake address" (see sys::sleep::mark); then
        // ljmp 0x0800:0x0000.
        let stub = [0xB0u8, 0x01, 0xE6, 0x70, 0xB0, 0x01, 0xE6, 0x71, 0xEA, 0x00, 0x00, 0x00, 0x08];
        core::ptr::copy_nonoverlapping(stub.as_ptr(), copy.add((WAKE_VECTOR - AP_TRAMPOLINE_PHYS) as usize), stub.len());
        let base = copy.add(AP_TR_PARAMS_OFF as usize);
        core::ptr::write_unaligned(base.add(0x00) as *mut u64, cr3);
        core::ptr::write_unaligned(base.add(0x08) as *mut u64, entry);
        core::ptr::write_unaligned(base.add(0x10) as *mut u64, stack_top);
        core::ptr::write_unaligned(base.add(0x18) as *mut u32, cpu);
    }
    true
}

/// Where the wake stub's far jump goes in segment 0x0800: 0 (the
/// trampoline) or a routine elsewhere in the page (sys::wakevga at 0x400).
/// After `prepare_trampoline`, which puts 0 back.
pub fn set_wake_jump(offset: u16) {
    let at = crate::mm::memory::get_phys_mem_offset().as_u64() + WAKE_VECTOR + 9;
    unsafe { core::ptr::write_unaligned(at as *mut u16, offset) };
}

/// The trampoline page's physical address.
pub const TRAMPOLINE_PAGE: u64 = AP_TRAMPOLINE_PHYS;

/// INIT, SIPI, SIPI to CPU `cpu` (its APIC ID from boot): it runs the
/// trampoline as `prepare_trampoline` left it. Doesn't wait for it.
pub fn start_cpu(cpu: usize) {
    let id = unsafe { (*percpu_ptr(cpu)).apic_id } as u32;
    unsafe {
        lapic_send_ipi(id, 0x0000_4500);
        crate::arch::time::delay_ms(10);
        lapic_send_ipi(id, 0x0000_4608);
        crate::arch::time::delay_us(200);
        lapic_send_ipi(id, 0x0000_4608);
    }
}

/// Real mode is out under Hyper-V/WHPX: no S3 wake there (and no APs).
pub fn real_mode_unavailable() -> bool {
    running_under_hyper_v()
}
