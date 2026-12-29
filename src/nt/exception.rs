// VEILOS: CPU exceptions in Windows programs become Windows exceptions
// (WIN32_DESIGN.md, W5b).
//
// A fault in ring 3 (divide error, breakpoint, invalid opcode, protection or
// page fault, x87/SIMD floating point, alignment check) no longer ends the
// process here. The entry stubs below save every register; `deliver` writes
// a CONTEXT and an EXCEPTION_RECORD onto the thread's user stack, with a
// machine frame (faulting RIP/RSP) above them, and returns to user mode in
// ntdll's KiUserExceptionDispatcher, which dispatches the exception to the
// program's handlers and resumes or ends the process itself:
//
//   user RSP ->  +0x000  home space (0x20)
//                +0x020  CONTEXT (0x4D0)
//                +0x4F0  EXCEPTION_RECORD (0x98, padded to 0xA0)
//                +0x590  machine frame: RIP, CS, RFLAGS, RSP, SS
//
// Faults in ring 0 go to the old handlers unchanged, as does a fault the
// process can't take (no dispatcher, or no room on its stack): it ends.

use crate::arch::interrupts;
use crate::nt::suspend::Registers;
use core::sync::atomic::Ordering;

/// What the entry stubs saved, lowest address first.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Trap {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rbp: u64,
    pub rbx: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

// A fault in ring 3 goes to `common_entry` (a Windows exception for the
// program). In ring 0, one whose RIP is in the driver image region
// (ntos::pool::IMAGE_BASE, 64 GiB: one value of RIP >> 36) goes to
// `kernel_entry` (a Windows exception for the driver, ntos/seh.rs); any other
// to the kernel's own handler, as before.
const DRIVER_RIP_TAG: u64 = crate::nt::ntos::pool::IMAGE_BASE >> 36;

macro_rules! entry {
    ($name:ident, $vector:expr, $old:path, no_error) => {
        #[unsafe(naked)]
        pub unsafe extern "C" fn $name() {
            core::arch::naked_asm!(
                "test qword ptr [rsp + 8], 3", // CS of the interrupted code
                "jnz 3f",
                "push rax",
                "mov rax, [rsp + 8]", // RIP
                "shr rax, 36",
                "cmp rax, {tag}",
                "pop rax",
                "jne {old}",
                "push 0",
                "push {vector}",
                "jmp {kernel}",
                "3:",
                "push 0",
                "push {vector}",
                "jmp {common}",
                old = sym $old,
                vector = const $vector,
                tag = const DRIVER_RIP_TAG,
                common = sym common_entry,
                kernel = sym kernel_entry,
            )
        }
    };
    ($name:ident, $vector:expr, $old:path, error) => {
        #[unsafe(naked)]
        pub unsafe extern "C" fn $name() {
            core::arch::naked_asm!(
                "test qword ptr [rsp + 16], 3",
                "jnz 3f",
                "push rax",
                "mov rax, [rsp + 16]", // RIP (above the error code)
                "shr rax, 36",
                "cmp rax, {tag}",
                "pop rax",
                "jne {old}",
                "push {vector}",
                "jmp {kernel}",
                "3:",
                "push {vector}",
                "jmp {common}",
                old = sym $old,
                vector = const $vector,
                tag = const DRIVER_RIP_TAG,
                common = sym common_entry,
                kernel = sym kernel_entry,
            )
        }
    };
}

/// A fault in a Windows driver: save everything as `ntos::seh::KernelTrap`
/// and hand it to the driver's exception handlers. Never returns here: the
/// handler that takes it resumes the driver, or nothing does and it's a bug
/// check.
#[unsafe(naked)]
unsafe extern "C" fn kernel_entry() {
    core::arch::naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "push rbx",
        "push rbp",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "cld", // see common_entry
        "sub rsp, 512",
        "fxsave [rsp]",
        // A breakpoint probe (ntos/probe.rs): log it and resume the driver.
        "mov rdi, rsp",
        "call {probe}",
        "test al, al",
        "jz 2f",
        "fxrstor [rsp]",
        "add rsp, 512",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rbp",
        "pop rbx",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "add rsp, 16", // vector, error code
        "iretq",
        "2:",
        "mov rdi, rsp",
        "call {fault}",
        "ud2",
        probe = sym crate::nt::ntos::probe::hit,
        fault = sym crate::nt::ntos::seh::kernel_fault,
    )
}

/// The timer's stubs, on the first CPU and the others: from the kernel, the
/// old handler; from a program, with all its registers saved, since it may be
/// stopped there (nt/suspend.rs).
macro_rules! timer {
    ($name:ident, $vector:expr, $old:path) => {
        #[unsafe(naked)]
        pub unsafe extern "C" fn $name() {
            core::arch::naked_asm!(
                "test qword ptr [rsp + 8], 3",
                "jz {old}",
                "push 0",
                "push {vector}",
                "jmp {common}",
                old = sym $old,
                vector = const $vector,
                common = sym common_entry,
            )
        }
    };
}

/// (Below 128: `push` would extend the sign.)
const TIMER: u64 = 32;
const AP_TIMER: u64 = interrupts::AP_TIMER_VECTOR as u64;
timer!(timer, TIMER, interrupts::timer_interrupt_handler);
timer!(ap_timer, AP_TIMER, interrupts::ap_timer_interrupt_handler);

entry!(divide_error, 0, interrupts::divide_error_handler, no_error);
entry!(debug, 1, interrupts::debug_handler, no_error);
entry!(breakpoint, 3, interrupts::breakpoint_handler, no_error);
entry!(overflow, 4, interrupts::overflow_handler, no_error);
entry!(invalid_opcode, 6, interrupts::invalid_opcode_handler, no_error);
entry!(general_protection, 13, interrupts::general_protection_fault_handler, error);
entry!(page_fault, 14, interrupts::page_fault_handler, error);
entry!(x87_floating_point, 16, interrupts::x87_fp_handler, no_error);
entry!(alignment_check, 17, interrupts::alignment_check_handler, error);
entry!(simd_floating_point, 19, interrupts::simd_fp_handler, no_error);

/// Save the general registers and the FPU/SSE state (the kernel's own code
/// may use SSE), call `deliver`, and return to user mode with the frame it
/// changed. Entered with the stack 16-byte aligned (the CPU aligns it for
/// the interrupt frame, then 7 more pushes plus 15 here).
#[unsafe(naked)]
unsafe extern "C" fn common_entry() {
    core::arch::naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "push rbx",
        "push rbp",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // The interrupted code may be copying backwards (`std`). With the flag
        // still set, zeroing a new page would clear the frame before it.
        // (IRETQ gives the flag back; `extern "x86-interrupt"` does the same.)
        "cld",
        "sub rsp, 512",
        "fxsave [rsp]",
        "mov rdi, rsp",
        "call {deliver}",
        "fxrstor [rsp]",
        "add rsp, 512",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rbp",
        "pop rbx",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "add rsp, 16", // vector, error code
        "iretq",
        deliver = sym deliver,
    )
}

const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;
const STATUS_BREAKPOINT: u32 = 0x8000_0003;
const STATUS_SINGLE_STEP: u32 = 0x8000_0004;
const STATUS_DATATYPE_MISALIGNMENT: u32 = 0x8000_0002;
const STATUS_ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
const STATUS_PRIVILEGED_INSTRUCTION: u32 = 0xC000_0096;
const STATUS_INTEGER_DIVIDE_BY_ZERO: u32 = 0xC000_0094;
const STATUS_INTEGER_OVERFLOW: u32 = 0xC000_0095;
const STATUS_FLOAT_INVALID_OPERATION: u32 = 0xC000_0090;
const STATUS_FLOAT_DIVIDE_BY_ZERO: u32 = 0xC000_008E;
const STATUS_FLOAT_OVERFLOW: u32 = 0xC000_0091;
const STATUS_FLOAT_UNDERFLOW: u32 = 0xC000_0093;
const STATUS_FLOAT_INEXACT_RESULT: u32 = 0xC000_008F;
const STATUS_FLOAT_DENORMAL_OPERAND: u32 = 0xC000_008D;
const STATUS_FLOAT_MULTIPLE_TRAPS: u32 = 0xC000_02B5;

const CONTEXT: u64 = 0x20;
const RECORD: u64 = 0x4F0;
const MACHINE_FRAME: u64 = 0x590;
const FRAME_SIZE: u64 = 0x5B8;

/// The exception code and parameters for a fault.
fn describe(t: &Trap, fx: &[u8; 512]) -> (u32, u64, [u64; 2], u32) {
    let rip = t.rip;
    match t.vector {
        0 => (STATUS_INTEGER_DIVIDE_BY_ZERO, rip, [0; 2], 0),
        1 => (STATUS_SINGLE_STEP, rip, [0; 2], 0),
        3 => (STATUS_BREAKPOINT, rip - 1, [0; 2], 1),
        4 => (STATUS_INTEGER_OVERFLOW, rip, [0; 2], 0),
        6 => (STATUS_ILLEGAL_INSTRUCTION, rip, [0; 2], 0),
        13 => {
            // Instructions only ring 0 may run raise #GP(0) too.
            let privileged = crate::mm::memory::user_ptr_ok(rip, 1)
                && matches!(unsafe { *(rip as *const u8) }, 0xF4 | 0xFA | 0xFB | 0xE4..=0xE7 | 0xEC..=0xEF | 0x6C..=0x6F);
            if privileged {
                (STATUS_PRIVILEGED_INSTRUCTION, rip, [0; 2], 0)
            } else {
                (STATUS_ACCESS_VIOLATION, rip, [0, u64::MAX], 2)
            }
        }
        14 => {
            // Raw: `Cr2::read` panics on a non-canonical address, which a
            // program can touch (QEMU's TCG reports those as page faults).
            let cr2 = x86_64::registers::control::Cr2::read_raw();
            // Read 0, write 1, execute (DEP) 8.
            let kind = if t.error & 0x10 != 0 {
                8
            } else if t.error & 0x2 != 0 {
                1
            } else {
                0
            };
            (STATUS_ACCESS_VIOLATION, rip, [kind, cr2], 2)
        }
        16 => (STATUS_FLOAT_INVALID_OPERATION, rip, [0; 2], 0),
        17 => (STATUS_DATATYPE_MISALIGNMENT, rip, [0; 2], 0),
        19 => {
            // The first unmasked exception flag in MXCSR.
            let mxcsr = u32::from_le_bytes(fx[24..28].try_into().unwrap());
            let raised = mxcsr & 0x3F & !(mxcsr >> 7);
            let code = match raised.trailing_zeros() {
                0 => STATUS_FLOAT_INVALID_OPERATION,
                1 => STATUS_FLOAT_DENORMAL_OPERAND,
                2 => STATUS_FLOAT_DIVIDE_BY_ZERO,
                3 => STATUS_FLOAT_OVERFLOW,
                4 => STATUS_FLOAT_UNDERFLOW,
                5 => STATUS_FLOAT_INEXACT_RESULT,
                _ => STATUS_FLOAT_MULTIPLE_TRAPS,
            };
            (code, rip, [0; 2], 0)
        }
        _ => (STATUS_ILLEGAL_INSTRUCTION, rip, [0; 2], 0),
    }
}

/// Send the fault in `t` to the process's KiUserExceptionDispatcher by
/// rewriting the interrupt frame. Ends the process if it can't take it.
extern "C" fn deliver(r: &mut Registers) {
    if matches!(r.trap.vector, TIMER | AP_TIMER) {
        crate::nt::suspend::enter(r);
        if r.trap.vector == TIMER { interrupts::timer_tick(r.trap.rip, true) } else { interrupts::ap_timer_tick(true) }
        return crate::nt::suspend::leave(r);
    }
    let Registers { fx, trap: t } = r;
    // SMAP (smp.rs): delivering reads the TEB and writes the record onto the
    // thread's stack. The interrupted context's flags come back with IRETQ.
    crate::arch::smp::user_access_begin();
    // A page that isn't in yet (nt/demand.rs): try again.
    if t.vector == 14 && t.error & 1 == 0 && crate::nt::demand::fault_in(x86_64::registers::control::Cr2::read_raw()) {
        return;
    }
    // One that's written to or run, one at a time, used the other way.
    if t.vector == 14 && t.error & 1 != 0 && t.error & 0x12 != 0
        && crate::nt::demand::swap(x86_64::registers::control::Cr2::read_raw(), t.error & 0x10 != 0, t.rip)
    {
        return;
    }
    // By an instruction on that very page: for as long as it takes.
    if t.vector == 14 && t.error & 0x13 == 3 && crate::nt::demand::step(x86_64::registers::control::Cr2::read_raw(), t.rip, &mut t.rflags) {
        return;
    }
    // Which it now has; or it ran into something else.
    if crate::nt::demand::stepped(&mut t.rflags) && t.vector == 1 {
        return;
    }
    let proc = crate::sched::process::PROCESSOR.lock().get_active();
    // A thread's stack growing past what's committed: commit down to it.
    if t.vector == 14 && t.error & 1 == 0 {
        if let Some(p) = &proc {
            if grow_stack(p, x86_64::registers::control::Cr2::read_raw()) {
                return;
            }
        }
    }
    let dispatcher = proc.as_ref().map_or(0, |p| p.exception_dispatcher.load(Ordering::Acquire));
    let (mut code, address, params, nparams) = describe(t, fx);
    // A guard page's first touch is reported, once.
    if t.vector == 14 && t.error & 1 == 0 {
        match crate::nt::demand::touch(x86_64::registers::control::Cr2::read_raw(), true) {
            crate::nt::demand::Touch::Mapped => return,
            crate::nt::demand::Touch::Guard => code = 0x8000_0001, // STATUS_GUARD_PAGE_VIOLATION
            crate::nt::demand::Touch::Refused => {}
        }
    }
    let pid = proc.as_ref().map_or(0, |p| p.pid);

    let base = frame_place(t);
    if dispatcher == 0 || !crate::mm::memory::user_ptr_writable(base, FRAME_SIZE as usize) {
        // Why it can't take it: a native app (no ntdll) has no dispatcher.
        let why = if dispatcher == 0 {
            alloc::string::String::from("no exception dispatcher (a native app, or ntdll not started)")
        } else {
            alloc::format!("no room on its stack (rsp {:#x})", t.rsp)
        };
        let what = if code == STATUS_ACCESS_VIOLATION && nparams == 2 {
            let kind = match params[0] { 1 => "write to", 8 => "execute at", _ => "read from" };
            alloc::format!(" ({} {:#x})", kind, params[1])
        } else {
            alloc::string::String::new()
        };
        crate::serial_println!(
            "[EXCEPTION] pid {} {:#010x}{} at {:#x}: {} — ending it",
            pid, code, what, address, why
        );
        // The jump below drops nothing.
        drop((why, what));
        // The whole process ends, not just this thread (see
        // interrupts::end_faulting_process).
        if let Some(p) = proc {
            crate::nt::process::kill_process(&p, code as i32);
        }
        interrupts::USER_PROCESS_ACTIVE.store(false, Ordering::Relaxed);
        unsafe { crate::exec::loader::return_from_usermode() }
    }
    crate::serial_println!("[EXCEPTION] pid {} {:#010x} at {:#x} -> dispatcher", pid, code, address);
    // A program holding secret memory (sec.secret) has its registers and
    // stack words left out of the log: they may hold copies of it, and the
    // log ends up in crash reports.
    if proc.as_ref().is_some_and(|p| p.vad.lock().has_secret()) {
        crate::serial_println!("[EXCEPTION]   registers and stack not logged: the program holds secret memory");
    } else {
        log_context(t, params[1]);
        #[cfg(feature = "autorun")]
        if t.vector == 14 {
            crate::nt::demand::tell(params[1]);
        }
    }
    write_frame(fx, t, base, dispatcher, code, address, params, nparams);
}

/// Where the exception's frame goes: below the interrupted code's stack, or,
/// for 32-bit code, on the 64-bit stack it was entered from (nt_abi::wow).
fn frame_place(t: &Trap) -> u64 {
    let mut rsp = t.rsp;
    if t.cs as u16 == nt_abi::wow::CODE32 {
        // (GS is still the program's: nothing on the way from ring 3 here
        // changes it.)
        unsafe { core::arch::asm!("mov {}, gs:[{at}]", out(reg) rsp, at = const nt_abi::wow::TEB_STACK, options(nostack, readonly)) };
    }
    rsp.wrapping_sub(FRAME_SIZE) & !0xF
}

/// Send exception `code`, raised where `r` is, to the running program. False:
/// it has nobody to take it, or no room.
pub fn send(r: &mut Registers, code: u32) -> bool {
    let dispatcher = crate::sched::process::PROCESSOR.lock().get_active().map_or(0, |p| p.exception_dispatcher.load(Ordering::Acquire));
    let base = frame_place(&r.trap);
    if dispatcher == 0 || !crate::mm::memory::user_ptr_writable(base, FRAME_SIZE as usize) {
        return false;
    }
    let Registers { fx, trap } = r;
    let address = trap.rip;
    write_frame(fx, trap, base, dispatcher, code, address, [0; 2], 0);
    true
}

/// The CONTEXT, EXCEPTION_RECORD and machine frame at `base` on the program's
/// stack, and `t` to go on in the dispatcher with them.
#[allow(clippy::too_many_arguments)]
fn write_frame(fx: &[u8; 512], t: &mut Trap, base: u64, dispatcher: u64, code: u32, address: u64, params: [u64; 2], nparams: u32) {
    unsafe {
        core::ptr::write_bytes(base as *mut u8, 0, FRAME_SIZE as usize);
        let c = base + CONTEXT;
        let w64 = |off: u64, v: u64| core::ptr::write_unaligned((c + off) as *mut u64, v);
        let w32 = |off: u64, v: u32| core::ptr::write_unaligned((c + off) as *mut u32, v);
        let w16 = |off: u64, v: u16| core::ptr::write_unaligned((c + off) as *mut u16, v);
        w32(0x30, 0x10_001F); // CONTEXT_ALL: control, integer, segments, floating point
        w32(0x34, u32::from_le_bytes(fx[24..28].try_into().unwrap()));
        w16(0x38, t.cs as u16);
        for off in [0x3A, 0x3C, 0x3E, 0x40, 0x42] {
            w16(off, t.ss as u16);
        }
        w32(0x44, t.rflags as u32);
        let gprs = [t.rax, t.rcx, t.rdx, t.rbx, t.rsp, t.rbp, t.rsi, t.rdi, t.r8, t.r9, t.r10, t.r11, t.r12, t.r13, t.r14, t.r15];
        for (n, v) in gprs.iter().enumerate() {
            w64(0x78 + 8 * n as u64, *v);
        }
        w64(0xF8, address); // a breakpoint reports the int3 itself
        core::ptr::copy_nonoverlapping(fx.as_ptr(), (c + 0x100) as *mut u8, 512);

        let r = base + RECORD;
        core::ptr::write_unaligned(r as *mut u32, code);
        core::ptr::write_unaligned((r + 0x10) as *mut u64, address);
        core::ptr::write_unaligned((r + 0x18) as *mut u32, nparams);
        core::ptr::write_unaligned((r + 0x20) as *mut u64, params[0]);
        core::ptr::write_unaligned((r + 0x28) as *mut u64, params[1]);

        let m = base + MACHINE_FRAME;
        for (i, v) in [address, t.cs, t.rflags, t.rsp, t.ss].iter().enumerate() {
            core::ptr::write_unaligned((m + 8 * i as u64) as *mut u64, *v);
        }
    }
    // Back to user mode in the dispatcher, single-stepping off, and strings
    // going forwards, as compiled code takes for granted.
    t.rip = dispatcher;
    t.cs = nt_abi::wow::CODE64 as u64;
    t.rsp = base;
    t.rflags &= !0x500;
}

/// Do the bytes before `at` make a call instruction (E8 and a distance, or
/// FF /2 with its operand)?
fn after_call(at: u64) -> bool {
    if at < 8 || !crate::mm::memory::user_ptr_ok(at - 7, 7) {
        return false;
    }
    let b = unsafe { core::slice::from_raw_parts((at - 7) as *const u8, 7) };
    b[2] == 0xE8 || [5, 4, 3, 1, 0].iter().any(|&k| b[k] == 0xFF && b[k + 1] & 0x38 == 0x10)
}

/// The registers and the stack around a delivered exception, for the log.
fn log_context(t: &Trap, data: u64) {
    let top = if crate::mm::memory::user_ptr_ok(t.rsp, 8) { unsafe { (t.rsp as *const u64).read_unaligned() } } else { 0 };
    crate::serial_println!(
        "[EXCEPTION]   data {:#x} error {:#x} rsp {:#x} [rsp] {:#x} rax {:#x} rcx {:#x} rdx {:#x} r8 {:#x} r11 {:#x}",
        data, t.error, t.rsp, top, t.rax, t.rcx, t.rdx, t.r8, t.r11
    );
    // Return addresses further up the stack: in a module, after a call.
    {
        let mut trail = alloc::string::String::new();
        let mut found = 0;
        let proc = crate::sched::process::PROCESSOR.try_lock().and_then(|p| p.get_active());
        let linker = proc.as_ref().and_then(|p| p.linker.try_lock());
        for i in 0..2048 {
            if found == 40 || !crate::mm::memory::user_ptr_ok(t.rsp + i * 8, 8) {
                break;
            }
            let v = unsafe { ((t.rsp + i * 8) as *const u64).read_unaligned() };
            let Some((name, offset)) = linker.as_ref().and_then(|l| l.as_ref()).and_then(|l| l.module_at(v)) else { continue };
            if after_call(v) {
                trail.push_str(&alloc::format!(" {}+{:#x}", name, offset));
                found += 1;
            }
        }
        crate::serial_println!("[EXCEPTION]   stack:{}", trail);
        crate::serial_println!(
            "[EXCEPTION]   rbx {:#x} rbp {:#x} rsi {:#x} rdi {:#x} r9 {:#x} r10 {:#x} r12 {:#x} r13 {:#x} r14 {:#x} r15 {:#x}",
            t.rbx, t.rbp, t.rsi, t.rdi, t.r9, t.r10, t.r12, t.r13, t.r14, t.r15
        );
        // The words at rsp as they are, for what the trail leaves out.
        let mut raw = alloc::string::String::new();
        for i in 0..24 {
            if !crate::mm::memory::user_ptr_ok(t.rsp + i * 8, 8) {
                break;
            }
            raw.push_str(&alloc::format!(" {:x}", unsafe { ((t.rsp + i * 8) as *const u64).read_unaligned() }));
        }
        crate::serial_println!("[EXCEPTION]   raw:{}", raw);
        if crate::mm::memory::user_ptr_ok(t.rip, 16) {
            let code = unsafe { core::slice::from_raw_parts(t.rip as *const u8, 16) };
            crate::serial_println!("[EXCEPTION]   code at rip: {:02x?}", code);
        }
    }
}

/// Windows grows a thread's stack as it's touched: its reservation runs from
/// TEB.DeallocationStack up to TEB.StackBase, and a touch below what's
/// committed (TEB.StackLimit) commits the pages down to it. Programs that
/// make their own stacks (Cygwin moves its main thread to one) rely on it.
/// True if `addr` was in the running thread's stack and is now there.
fn grow_stack(proc: &alloc::sync::Arc<crate::sched::process::Process>, addr: u64) -> bool {
    let tid = unsafe { (*crate::sched::kthread::current_user()).tid };
    let teb = proc
        .threads
        .lock()
        .iter()
        .find(|t| t.tid == tid)
        .map(|t| t.teb)
        .unwrap_or_else(|| proc.nt_env.lock().teb_base);
    if teb == 0 || !crate::mm::memory::user_ptr_writable(teb, 0x1480) {
        return false;
    }
    let read = |o: u64| unsafe { core::ptr::read_volatile((teb + o) as *const u64) };
    let (base, limit, dealloc) = (read(0x08), read(0x10), read(0x1478));
    if dealloc == 0 || addr < dealloc || addr >= limit || limit > base {
        return false;
    }
    let first = addr & !0xFFF;
    let size = limit - first;
    let committed = proc.vad.lock().virtual_alloc(first, size as usize, 0x1000, 0x04).is_ok();
    if committed {
        unsafe { core::ptr::write_volatile((teb + 0x10) as *mut u64, first) };
    }
    committed
}
