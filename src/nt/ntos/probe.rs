// Breakpoint probes in Windows drivers, for working out what a driver does
// inside where neither its imports nor its DDIs show it.
//
// While `DRIVER TRACE` is on, loading a driver that has probes listed below
// puts an int3 at each probe's address. When one is hit (the CPU raises #3
// in the driver; exception.rs's stub hands it here before the driver's own
// exception handling), the registers and the memory windows the probe asks
// for are logged, the original byte is put back, and the driver carries on
// from the same instruction. Each probe fires once: enough to follow one
// path through a function, with no single-stepping needed. A second CPU
// that reaches the int3 before it's put back resumes the same way, unlogged.
//
// The addresses are the driver file's own (its preferred image base): they
// are what a disassembler shows.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use super::seh::KernelTrap;

/// A register by number: rax rcx rdx rbx rsp rbp rsi rdi r8-r15.
const REGS: [&str; 16] = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];

/// A probe: where (as the file's disassembly shows it), what to call it,
/// and the memory to log: (register, offset, 8-byte words) each.
struct Spec {
    at: u64,
    what: &'static str,
    mem: &'static [(u8, i64, usize)],
}

/// The probes for a driver: (service name, its preferred image base,
/// probes). Empty between investigations: addresses belong to one build of
/// a driver, and an int3 in another build's code would land mid-instruction.
/// For example, NVIDIA's INIT_CONTEXT_RESOURCE worker in the 2026 GTX 745
/// driver this was written for:
///
/// ```text
/// ("nvlddmkm", 0x1_4000_0000, &[
///     Spec { at: 0x1_41a6_a070, what: "INIT_CONTEXT_RESOURCE worker", mem: &[(R8, 0x18, 4)] },
/// ]),
/// ```
const PROBES: &[(&str, u64, &[Spec])] = &[];

/// Probes armed: (address, original byte, what, memory, fired).
struct Armed {
    at: u64,
    byte: u8,
    what: &'static str,
    mem: &'static [(u8, i64, usize)],
    fired: bool,
}
static ARMED: Mutex<Vec<Armed>> = Mutex::new(Vec::new());

/// The byte at kernel address `va`, written through the physical-memory
/// window (driver code is mapped read-only).
fn poke(va: u64, b: u8) -> Option<u8> {
    let (phys, _) = crate::mm::memory::translate_with_flags(va)?;
    let p = (crate::mm::memory::get_phys_mem_offset().as_u64() + phys) as *mut u8;
    unsafe {
        let old = core::ptr::read_volatile(p);
        core::ptr::write_volatile(p, b);
        Some(old)
    }
}

/// After `name` is mapped at `base` (before its DriverEntry): arm its probes.
pub fn arm(name: &str, base: u64) {
    if !super::tracing() {
        return;
    }
    for (driver, preferred, specs) in PROBES {
        if !name.eq_ignore_ascii_case(driver) {
            continue;
        }
        let mut armed = ARMED.lock();
        for s in specs.iter() {
            let at = base + (s.at - preferred);
            if armed.iter().any(|a| a.at == at) {
                continue;
            }
            match poke(at, 0xCC) {
                Some(byte) => armed.push(Armed { at, byte, what: s.what, mem: s.mem, fired: false }),
                None => crate::serial_println!("[NTOS] probe at {:#x} ({}): not mapped", s.at, s.what),
            }
        }
        crate::serial_println!("[NTOS] {}: {} probe(s) armed", name, armed.len());
    }
}

/// When `name` is unloaded: forget its probes (its image is gone).
pub fn disarm(base: u64, size: u64) {
    ARMED.lock().retain(|a| a.at < base || a.at >= base + size);
}

fn reg(t: &KernelTrap, n: u8) -> u64 {
    match n {
        0 => t.rax, 1 => t.rcx, 2 => t.rdx, 3 => t.rbx, 4 => t.rsp, 5 => t.rbp, 6 => t.rsi, 7 => t.rdi,
        8 => t.r8, 9 => t.r9, 10 => t.r10, 11 => t.r11, 12 => t.r12, 13 => t.r13, 14 => t.r14, _ => t.r15,
    }
}

/// 8-byte words at `va`, or why not (unmapped).
fn words(va: u64, n: usize) -> String {
    let mut out = Vec::new();
    for i in 0..n as u64 {
        let a = va.wrapping_add(i * 8);
        if a < 0xFFFF_8000_0000_0000 || crate::mm::memory::translate_with_flags(a).is_none() || crate::mm::memory::translate_with_flags(a + 7).is_none() {
            out.push(String::from("(unmapped)"));
            break;
        }
        out.push(format!("{:016x}", unsafe { core::ptr::read_unaligned(a as *const u64) }));
    }
    out.join(" ")
}

/// A #3 in a driver (from exception.rs's stub): if it's a probe, log it,
/// put the instruction back and resume there (true).
pub extern "C" fn hit(t: &mut KernelTrap) -> bool {
    if t.vector != 3 {
        return false;
    }
    let at = t.rip.wrapping_sub(1);
    let (what, mem, first) = {
        let mut armed = ARMED.lock();
        let Some(a) = armed.iter_mut().find(|a| a.at == at) else { return false };
        let first = !a.fired;
        if first {
            a.fired = true;
            let _ = poke(at, a.byte);
        }
        (a.what, a.mem, first)
    };
    t.rip = at;
    if first {
        let cpu = crate::arch::smp::cpu_index();
        let regs: Vec<String> = (0..16u8).map(|n| format!("{} {:x}", REGS[n as usize], reg(t, n))).collect();
        crate::serial_println!("[NTOS] probe {:#x} on CPU {}: {}; {}", at, cpu, what, regs.join(" "));
        for &(r, off, n) in mem {
            let va = reg(t, r).wrapping_add(off as u64);
            crate::serial_println!("[NTOS]   [{}{:+#x}] = {}", REGS[r as usize], off, words(va, n));
        }
    }
    true
}
