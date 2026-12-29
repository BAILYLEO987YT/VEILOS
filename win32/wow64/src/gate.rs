//! Between 32-bit and 64-bit code.
//!
//! The program calls a Windows function by its entry in `veil_stubs`: that
//! puts the function's number in EAX and jumps far to 64-bit code, `gate64`,
//! which goes on with the thread's 64-bit stack and calls `dispatch`. The
//! other way, `call32` keeps a `Frame` on the 64-bit stack, says in the TEB
//! where it is, and starts 32-bit code on the program's own stack; that
//! returns to `ret32`, which jumps far to `back64`.
//!
//! The program may leave 32-bit code without returning (an exception's
//! handler, longjmp). Frames so abandoned are the ones whose 32-bit stack is
//! gone: both ways in drop those first.

use core::arch::global_asm;

/// How many functions can have a stub, and callbacks a trampoline.
pub const STUBS: usize = 4096;
pub const TRAMPOLINES: usize = 4096;
const STEP: usize = 16;

/// The program's registers at a call (gate64 puts them there).
#[repr(C)]
pub struct Regs {
    pub edi: u32,
    pub esi: u32,
    pub ebx: u32,
    pub ebp: u32,
    /// Where the return address is.
    pub esp: u32,
    pub mxcsr: u32,
    /// How many bytes of arguments the function takes off the stack.
    pub pop: u32,
    pub pad: u32,
}

extern "C" {
    static veil_stubs: u8;
    static veil_trampolines: u8;
    /// Call 32-bit code at `f` with `n` arguments: its EDX:EAX.
    fn veil_call32(f: u64, args: *const u32, n: u64) -> u64;
    /// Go on as a CONTEXT32 says.
    pub fn veil_resume32(context: *const u32, fx: *const u8) -> !;
}

pub fn stub(n: usize) -> u32 {
    (&raw const veil_stubs as usize + n * STEP) as u32
}

pub fn trampoline(n: usize) -> u64 {
    (&raw const veil_trampolines as usize + n * STEP) as u64
}

pub fn trampoline_at(a: u64) -> Option<usize> {
    let from = &raw const veil_trampolines as u64;
    (a >= from && a < from + (TRAMPOLINES * STEP) as u64).then(|| (a - from) as usize / STEP)
}

pub fn call32(f: u32, args: &[u32]) -> u64 {
    unsafe { veil_call32(f as u64, args.as_ptr(), args.len() as u64) }
}

global_asm!(
    ".text",
    ".globl veil_stubs",
    ".balign 16",
    "veil_stubs:",
    ".set n, 0",
    ".rept {stubs}",
    ".byte 0xB8", // mov eax, n
    ".long n",
    ".byte 0xEA", // jmp CODE64:gate64
    ".long gate64",
    ".word {code64}",
    ".balign 16, 0xCC",
    ".set n, n + 1",
    ".endr",
    //
    "ret32:",
    ".byte 0xEA",
    ".long back64",
    ".word {code64}",
    //
    ".globl veil_trampolines",
    ".balign 16",
    "veil_trampolines:",
    ".set n, 0",
    ".rept {trampolines}",
    ".byte 0x41, 0xBA", // mov r10d, n
    ".long n",
    ".byte 0xE9", // jmp callback64
    ".long callback64 - . - 4",
    ".balign 16, 0xCC",
    ".set n, n + 1",
    ".endr",
    //
    // 64-bit code calls the program's callback number r10: all its arguments
    // in a row, and on to `callback`.
    ".seh_proc callback64",
    "callback64:",
    "sub rsp, 0x28",
    ".seh_stackalloc 0x28",
    ".seh_endprologue",
    "mov [rsp + 0x30], rcx",
    "mov [rsp + 0x38], rdx",
    "mov [rsp + 0x40], r8",
    "mov [rsp + 0x48], r9",
    "mov ecx, r10d",
    "lea rdx, [rsp + 0x30]",
    "call {callback}",
    "add rsp, 0x28",
    "ret",
    ".seh_endproc",
    //
    // From 32-bit code: eax is the function's number, esp at the return
    // address.
    "gate64:",
    "mov r10d, esp",
    "mov r11, gs:[0x17F0]",
    "2:",
    "cmp [r11 + 8], r10",
    "jae 3f",
    "mov r11, [r11]", // that frame's 32-bit stack is gone
    "mov gs:[0x17F0], r11",
    "jmp 2b",
    "3:",
    "lea rsp, [r11 - 0x50]",
    "and rsp, -16",
    "mov [rsp + 0x20], edi",
    "mov [rsp + 0x24], esi",
    "mov [rsp + 0x28], ebx",
    "mov [rsp + 0x2C], ebp",
    "mov [rsp + 0x30], r10d",
    "stmxcsr [rsp + 0x34]",
    "mov dword ptr [rsp + 0x38], 0",
    "mov dword ptr [rsp + 0x3C], 0x1F80",
    "ldmxcsr [rsp + 0x3C]",
    "cld",
    "mov gs:[0x17F8], r10",
    "mov ecx, eax",
    "lea rdx, [r10 + 4]",
    "lea r8, [rsp + 0x20]",
    "call {dispatch}",
    "ldmxcsr [rsp + 0x34]",
    "mov r10d, [rsp + 0x30]",
    "mov r11d, [r10]",
    "add r10d, [rsp + 0x38]",
    "add r10d, 4",
    "mov edi, [rsp + 0x20]",
    "mov esi, [rsp + 0x24]",
    "mov ebx, [rsp + 0x28]",
    "mov ebp, [rsp + 0x2C]",
    "mov rdx, rax",
    "shr rdx, 32",
    "push {data}",
    "push r10",
    "pushfq",
    "push {code32}",
    "push r11",
    "iretq",
    //
    ".globl veil_call32",
    ".seh_proc veil_call32",
    "veil_call32:",
    "push rbx",
    ".seh_pushreg rbx",
    "push rbp",
    ".seh_pushreg rbp",
    "push rsi",
    ".seh_pushreg rsi",
    "push rdi",
    ".seh_pushreg rdi",
    "push r12",
    ".seh_pushreg r12",
    "push r13",
    ".seh_pushreg r13",
    "push r14",
    ".seh_pushreg r14",
    "push r15",
    ".seh_pushreg r15",
    "sub rsp, 0x48",
    ".seh_stackalloc 0x48",
    ".seh_endprologue",
    "stmxcsr [rsp + 0x18]",
    "movups [rsp + 0x20], xmm6",
    "movups [rsp + 0x30], xmm7",
    "mov rax, gs:[0x17F0]",
    "mov [rsp], rax",
    "mov rax, gs:[0x17F8]",
    "mov [rsp + 0x10], rax",
    "mov r9, r8",
    "shl r9, 2",
    "sub rax, r9",
    "and rax, -16",
    "mov r9, r8",
    "4:",
    "test r9, r9",
    "jz 5f",
    "dec r9",
    "mov r10d, [rdx + r9 * 4]",
    "mov [rax + r9 * 4], r10d",
    "jmp 4b",
    "5:",
    "sub rax, 4",
    "lea r10, [rip + ret32]",
    "mov [rax], r10d",
    "mov [rsp + 8], rax",
    "mov gs:[0x17F0], rsp",
    "xor ebp, ebp",
    "push {data}",
    "push rax",
    "pushfq",
    "push {code32}",
    "push rcx",
    "iretq",
    ".seh_endproc",
    //
    "back64:",
    "mov r10d, esp",
    "mov r11, gs:[0x17F0]",
    "6:",
    "mov r9, [r11]",
    "test r9, r9",
    "jz 7f",
    "cmp [r9 + 8], r10",
    "jae 7f",
    "mov r11, r9",
    "jmp 6b",
    "7:",
    "mov rsp, r11",
    "mov r9, [rsp]",
    "mov gs:[0x17F0], r9",
    "mov r9, [rsp + 0x10]",
    "mov gs:[0x17F8], r9",
    "ldmxcsr [rsp + 0x18]",
    "movups xmm6, [rsp + 0x20]",
    "movups xmm7, [rsp + 0x30]",
    "cld",
    "mov eax, eax",
    "shl rdx, 32",
    "or rax, rdx",
    "add rsp, 0x48",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rdi",
    "pop rsi",
    "pop rbp",
    "pop rbx",
    "ret",
    //
    // rcx: a CONTEXT32 (seh.rs has its layout), its ExtendedRegisters copied
    // to 16-byte alignment by the caller at rdx.
    ".globl veil_resume32",
    "veil_resume32:",
    "fxrstor [rdx]",
    "mov eax, [rcx + 0xC8]",
    "push rax", // ss, replaced below
    "mov qword ptr [rsp], {data}",
    "mov eax, [rcx + 0xC4]",
    "push rax",
    "mov eax, [rcx + 0xC0]",
    "and eax, 0xDD5",
    "or eax, 0x202",
    "push rax",
    "push {code32}",
    "mov eax, [rcx + 0xB8]",
    "push rax",
    "mov edi, [rcx + 0x9C]",
    "mov esi, [rcx + 0xA0]",
    "mov ebx, [rcx + 0xA4]",
    "mov edx, [rcx + 0xA8]",
    "mov eax, [rcx + 0xB0]",
    "mov ebp, [rcx + 0xB4]",
    "mov ecx, [rcx + 0xAC]",
    "iretq",
    stubs = const STUBS,
    trampolines = const TRAMPOLINES,
    code64 = const nt_abi::wow::CODE64,
    code32 = const nt_abi::wow::CODE32,
    data = const nt_abi::wow::DATA,
    dispatch = sym crate::api::dispatch,
    callback = sym crate::callback::callback,
);
