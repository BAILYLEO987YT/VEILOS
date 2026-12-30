//! Exceptions in the program's 32-bit code, and the functions it raises and
//! unwinds them with.
//!
//! 32-bit handlers are a chain from the TEB's first field, not tables: each is
//! asked in turn. One that takes the exception calls RtlUnwind and goes on
//! where it likes, never returning here (gate.rs drops what's left behind).

use crate::api::Call;
use crate::gate::{call32, veil_resume32};
use crate::thread::teb32;
use crate::{module, sys};
use core::sync::atomic::{AtomicU32, Ordering};

/// CONTEXT32, by DWORDs.
mod ctx {
    pub const FLOAT: usize = 7;
    pub const EDI: usize = 0x9C / 4;
    pub const ESI: usize = 0xA0 / 4;
    pub const EBX: usize = 0xA4 / 4;
    pub const EDX: usize = 0xA8 / 4;
    pub const ECX: usize = 0xAC / 4;
    pub const EAX: usize = 0xB0 / 4;
    pub const EBP: usize = 0xB4 / 4;
    pub const EIP: usize = 0xB8 / 4;
    pub const CS: usize = 0xBC / 4;
    pub const EFLAGS: usize = 0xC0 / 4;
    pub const ESP: usize = 0xC4 / 4;
    pub const SS: usize = 0xC8 / 4;
    pub const EXTENDED: usize = 0xCC / 4;
    pub const LEN: usize = 0x2CC / 4;
}
type Context32 = [u32; ctx::LEN];

/// EXCEPTION_RECORD32: code, flags, record, address, how many, and those.
type Record32 = [u32; 20];

const NONCONTINUABLE: u32 = 1;
const UNWINDING: u32 = 2;
const EXIT_UNWIND: u32 = 4;
const END: u32 = u32::MAX;

/// ntdll asks here first: false for an exception of 64-bit code.
pub unsafe extern "system" fn from_native(rec: *const u8, context: *const u8) -> i32 {
    unsafe {
        let c16 = |at: usize| (context.add(at) as *const u16).read_unaligned();
        let c32 = |at: usize| (context.add(at) as *const u32).read_unaligned();
        if c16(0x38) != nt_abi::wow::CODE32 {
            return 0;
        }
        let mut c: Context32 = [0; ctx::LEN];
        c[0] = 0x1003F;
        for (to, from) in [(ctx::EAX, 0x78), (ctx::ECX, 0x80), (ctx::EDX, 0x88), (ctx::EBX, 0x90), (ctx::ESP, 0x98), (ctx::EBP, 0xA0), (ctx::ESI, 0xA8), (ctx::EDI, 0xB0), (ctx::EIP, 0xF8), (ctx::EFLAGS, 0x44)] {
            c[to] = c32(from);
        }
        floats(&mut c, context.add(0x100));
        let r32 = |at: usize| (rec.add(at) as *const u32).read_unaligned();
        let mut r: Record32 = [0; 20];
        (r[0], r[1], r[3], r[4]) = (r32(0), r32(4), r32(0x10), r32(0x18).min(15));
        for i in 0..r[4] as usize {
            r[5 + i] = r32(0x20 + i * 8);
        }
        dispatch(&mut r, &mut c)
    }
}

/// RtlCaptureContext: as it was in the function that calls it. (The registers
/// a function may change are 0.)
pub fn capture(call: &mut crate::api::Call) {
    let to = call.arg(0) as *mut u32;
    let r = &call.regs;
    unsafe {
        core::ptr::write_bytes(to, 0, ctx::EXTENDED);
        *to = 0x1_0007;
        let caller = *(r.esp as *const u32);
        for (i, v) in [(ctx::EDI, r.edi), (ctx::ESI, r.esi), (ctx::EBX, r.ebx), (ctx::EBP, r.ebp), (ctx::EIP, caller), (ctx::ESP, r.esp + 4), (ctx::EFLAGS, 0x202), (ctx::CS, 0x23), (ctx::SS, 0x2B)] {
            *to.add(i) = v;
        }
    }
}

/// The segments, and the floating point registers as both saving
/// instructions have them, from an FXSAVE area.
unsafe fn floats(c: &mut Context32, fx: *const u8) {
    unsafe {
        c[0x8C / 4] = 0x2B;
        c[0x90 / 4] = 0x53;
        c[0x94 / 4] = 0x2B;
        c[0x98 / 4] = 0x2B;
        c[ctx::CS] = 0x23;
        c[ctx::SS] = 0x2B;
        let to = &raw mut c[ctx::EXTENDED] as *mut u8;
        core::ptr::copy_nonoverlapping(fx, to, 512);
        let word = |at: usize| (fx.add(at) as *const u16).read_unaligned();
        let f = &raw mut c[ctx::FLOAT];
        *f = 0xFFFF_0000 | word(0) as u32;
        *f.add(1) = 0xFFFF_0000 | word(2) as u32;
        // A bit per register that's in use, made two: 0 valid, 3 empty.
        let used = *fx.add(4);
        *f.add(2) = 0xFFFF_0000 | (0..8).filter(|i| used >> i & 1 == 0).map(|i| 3u32 << (i * 2)).sum::<u32>();
        *f.add(3) = (fx.add(8) as *const u32).read_unaligned();
        *f.add(5) = (fx.add(16) as *const u32).read_unaligned();
        for i in 0..8 {
            core::ptr::copy_nonoverlapping(fx.add(32 + i * 16), (f.add(7) as *mut u8).add(i * 10), 10);
        }
    }
}

#[repr(C, align(16))]
struct Fx([u8; 512]);

fn resume(c: &Context32) -> ! {
    let mut fx = Fx([0; 512]);
    unsafe {
        core::ptr::copy_nonoverlapping(&raw const c[ctx::EXTENDED] as *const u8, fx.0.as_mut_ptr(), 512);
        // Handlers change these in the older of the two places.
        fx.0[0..2].copy_from_slice(&(c[ctx::FLOAT] as u16).to_le_bytes());
        fx.0[2..4].copy_from_slice(&(c[ctx::FLOAT + 1] as u16).to_le_bytes());
        // (Bits that mustn't be set, and MXCSR's own.)
        let mxcsr = u32::from_le_bytes(fx.0[24..28].try_into().unwrap()) & 0xFFFF;
        fx.0[24..28].copy_from_slice(&mxcsr.to_le_bytes());
        veil_resume32(c.as_ptr(), fx.0.as_ptr())
    }
}

static FILTER: AtomicU32 = AtomicU32::new(0);

fn stack(esp: u32) {
    // Where the handlers are called from: below what the program was using.
    unsafe { core::arch::asm!("mov gs:[0x17F8], {}", in(reg) (esp as u64).wrapping_sub(16) & !15) };
}

fn dispatch(r: &mut Record32, c: &mut Context32) -> ! {
    stack(c[ctx::ESP]);
    let teb = teb32();
    let (rec, context) = (r.as_ptr() as u32, c.as_ptr() as u32);
    let mut disposition = 0u32;
    let mut at = unsafe { *teb };
    let (top, bottom) = unsafe { (*teb.add(1), *teb.add(2)) };
    while at != END && at >= bottom && at < top {
        let handler = unsafe { *(at as *const u32).add(1) };
        match call32(handler, &[rec, at, context, &raw mut disposition as u32]) as u32 {
            0 if r[1] & NONCONTINUABLE == 0 => resume(c),
            0 => break,
            _ => at = unsafe { *(at as *const u32) },
        }
    }
    let filter = FILTER.load(Ordering::Relaxed);
    if filter != 0 {
        let pointers = [rec, context];
        if call32(filter, &[pointers.as_ptr() as u32]) as u32 == u32::MAX {
            resume(c);
        }
    }
    let eip = c[ctx::EIP];
    let place = module::find(|m| eip.wrapping_sub(m.base) < m.size).map_or(alloc::string::String::from("nowhere"), |m| alloc::format!("{}+{:#x}", m.name, eip - m.base));
    crate::say(&alloc::format!(
        "wow64: exception {:#x} at {:#x} ({place}), {:x?}; eax {:x} ebx {:x} ecx {:x} edx {:x} esi {:x} edi {:x} ebp {:x} esp {:x}",
        r[0], eip, &r[5..7], c[ctx::EAX], c[ctx::EBX], c[ctx::ECX], c[ctx::EDX], c[ctx::ESI], c[ctx::EDI], c[ctx::EBP], c[ctx::ESP]
    ));
    unsafe { sys::ExitProcess(r[0]) }
}

/// RaiseException(code, flags, count, arguments).
pub fn raise(call: &mut Call) -> u64 {
    let mut r: Record32 = [0; 20];
    let from = call.arg(3) as *const u32;
    let n = if from.is_null() { 0 } else { call.arg(2).min(15) };
    r[0] = call.arg(0) & !(1 << 28);
    r[1] = call.arg(1) & NONCONTINUABLE;
    r[4] = n;
    for i in 0..n as usize {
        r[5 + i] = unsafe { *from.add(i) };
    }
    let g = &*call.regs;
    let mut c: Context32 = [0; ctx::LEN];
    c[0] = 0x1003F;
    let mut fx = Fx([0; 512]);
    unsafe {
        core::arch::asm!("fxsave [{}]", in(reg) &mut fx);
        fx.0[24..28].copy_from_slice(&g.mxcsr.to_le_bytes());
        floats(&mut c, fx.0.as_ptr());
        c[ctx::EIP] = *(g.esp as *const u32);
    }
    (c[ctx::EDI], c[ctx::ESI], c[ctx::EBX], c[ctx::EBP]) = (g.edi, g.esi, g.ebx, g.ebp);
    c[ctx::ESP] = g.esp + 4 + 16;
    c[ctx::EFLAGS] = 0x202;
    r[3] = c[ctx::EIP];
    // (Its arguments stay below the stack that handlers use.)
    dispatch(&mut r, &mut c)
}

/// RtlUnwind(to frame, address, record, result): the frames before that one
/// are told, and taken off the chain. It returns to its caller.
pub fn unwind(call: &mut Call) -> u64 {
    let target = call.arg(0);
    let mut own: Record32 = [0; 20];
    own[0] = 0xC000_0027; // STATUS_UNWIND
    own[3] = unsafe { *(call.regs.esp as *const u32) };
    let rec = if call.arg(2) != 0 { call.arg(2) as *mut u32 } else { own.as_mut_ptr() };
    unsafe { *rec.add(1) |= UNWINDING | if target == 0 { EXIT_UNWIND } else { 0 } };
    let mut c: Context32 = [0; ctx::LEN];
    c[0] = 0x10007;
    let g = &*call.regs;
    (c[ctx::EDI], c[ctx::ESI], c[ctx::EBX], c[ctx::EBP], c[ctx::ESP]) = (g.edi, g.esi, g.ebx, g.ebp, g.esp + 4 + 16);
    c[ctx::EIP] = own[3];
    c[ctx::EAX] = call.arg(3);
    let teb = teb32();
    let mut disposition = 0u32;
    unsafe {
        let (top, bottom) = (*teb.add(1), *teb.add(2));
        let mut at = *teb;
        while at != END && at != target && at >= bottom && at < top {
            let handler = *(at as *const u32).add(1);
            call32(handler, &[rec as u32, at, c.as_ptr() as u32, &raw mut disposition as u32]);
            at = *(at as *const u32);
            *teb = at;
        }
    }
    call.arg(3) as u64
}

pub fn set_filter(call: &mut Call) -> u64 {
    FILTER.swap(call.arg(0), Ordering::Relaxed) as u64
}
