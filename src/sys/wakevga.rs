// -----| Screen back after S3: the video BIOS run again on wake |-----
//
// In S3 the graphics card loses power, and nothing sets it up again on
// wake unless VEILOS has a driver for it. Running the card's own video
// BIOS again brings the display back, as Linux's acpi_sleep=s3_bios,s3_mode
// does. After a legacy (CSM) boot the BIOS it relies on is still in
// memory; after a UEFI boot there is none, so VEILOS puts a small stand-in
// below 1 MiB (interrupt table, data area, timer tick, PCI BIOS, int 15h
// waits) and runs the legacy image from the card's ROM against that.
//
// Before sleeping, `prepare` puts a 16-bit routine in the trampoline page
// (0x8400) and its parameters at 0x8F00; the wake stub at 0x81F0 jumps to
// it instead of straight into the trampoline. In real mode, before
// anything else, it:
//
//   1. writes back the PCI configuration of the card and the bridges above
//      it (BARs, windows, VGA routing, command), and opens the C0000-CFFFF
//      shadow RAM for writing (PAM);
//   2. copies the card's full legacy ROM image (read from its expansion ROM
//      before sleeping and kept at 0x20000) to C000:0000 -- the copy left
//      there at boot may have dropped its start-up code;
//   3. calls the image's entry at C000:0003 with AX = bus/device/function;
//   4. finds the VBE mode the bootloader used (same size and depth, linear
//      framebuffer) and sets it again with int 10h, 4F02;
//
// then jumps into the trampoline as usual. Each step leaves a wake progress
// mark (0x20..0x24, sleep.rs) so a hang in the video BIOS shows next boot.

use alloc::{format, string::String, vec::Vec};

use crate::hal::pci::PciAddress;

/// Where the routine and its data go, as offsets in the trampoline page.
const CODE_OFF: usize = 0x400;
const PARAMS_OFF: usize = 0xF00;
const TABLE_OFF: usize = 0xF20;
const TABLE_MAX: usize = (0x1000 - TABLE_OFF) / 8;
/// Where the ROM image waits (physical; below 1 MiB, which the kernel never
/// allocates), and the most it can be (one real-mode segment).
const ROM_COPY: u64 = 0x2_0000;
const ROM_MAX: usize = 0x1_0000;

const DO_CONFIG: u16 = 1;
const DO_COPY: u16 = 2;
const DO_POST: u16 = 4;
const DO_MODE: u16 = 8;
const DO_ENV: u16 = 16;

core::arch::global_asm!(
    ".pushsection .rodata.wakevga, \"a\"",
    ".code16",
    ".global wakevga_start",
    ".global wakevga_end",
    "wakevga_start:",
    "cli",
    "xor ax, ax",
    "mov ss, ax",
    "mov sp, 0x7000",
    // Real-mode interrupts go through the IDTR too: UEFI firmware resumes
    // with it still on its own table, so point it at the vectors at 0:0.
    "push ax",
    "push ax",
    "push 0x3FF",
    "mov bp, sp",
    "lidt [bp]",
    "add sp, 6",
    "mov ax, 0x0800",
    "mov ds, ax",
    "mov es, ax",
    "cld",
    "mov bl, 0x20",
    "call 7f",
    // 1. PCI configuration (CF8/CFC dword writes) and PAM.
    "test word ptr [0xF00], 1",
    "jz 2f",
    "mov cx, word ptr [0xF0E]",
    "mov si, 0xF20",
    "1:",
    "jcxz 2f",
    "mov eax, dword ptr [si]",
    "mov dx, 0xCF8",
    "out dx, eax",
    "mov eax, dword ptr [si + 4]",
    "mov dx, 0xCFC",
    "out dx, eax",
    "add si, 8",
    "dec cx",
    "jmp 1b",
    "2:",
    "mov bl, 0x21",
    "call 7f",
    // 2. The ROM image to C000:0000.
    "test word ptr [0xF00], 2",
    "jz 3f",
    "mov cx, word ptr [0xF0A]",
    "mov ax, word ptr [0xF0C]",
    "push ds",
    "mov ds, ax",
    "mov ax, 0xC000",
    "mov es, ax",
    "xor si, si",
    "xor di, di",
    "rep movsw",
    "pop ds",
    "mov ax, 0x0800",
    "mov es, ax",
    "3:",
    // 2b. After a UEFI boot: a stand-in BIOS (interrupt table and data
    // area from the template at ENV_SEG:0800), and the PIC and PIT as a
    // BIOS leaves them, with the timer tick on.
    "test word ptr [0xF00], 16",
    "jz 6f",
    "push ds",
    "push es",
    "mov ax, word ptr [0xF1C]",
    "mov ds, ax",
    "xor ax, ax",
    "mov es, ax",
    "mov si, 0x800",
    "xor di, di",
    "mov cx, 0x280",
    "rep movsw",
    "pop es",
    "pop ds",
    "mov al, 0x11",
    "out 0x20, al",
    "out 0xA0, al",
    "mov al, 0x08",
    "out 0x21, al",
    "mov al, 0x70",
    "out 0xA1, al",
    "mov al, 0x04",
    "out 0x21, al",
    "mov al, 0x02",
    "out 0xA1, al",
    "mov al, 0x01",
    "out 0x21, al",
    "out 0xA1, al",
    "mov al, 0xFE",
    "out 0x21, al",
    "mov al, 0xFF",
    "out 0xA1, al",
    "mov al, 0x36",
    "out 0x43, al",
    "xor al, al",
    "out 0x40, al",
    "out 0x40, al",
    "sti",
    "6:",
    "mov bl, 0x22",
    "call 7f",
    // 3. The video BIOS's start-up: call far C000:0003.
    "test word ptr [0xF00], 4",
    "jz 4f",
    "mov ax, word ptr [0xF02]",
    ".byte 0x9A",
    ".word 0x0003, 0xC000",
    "cli",
    "xor ax, ax",
    "mov ss, ax",
    "mov sp, 0x7000",
    "mov ax, 0x0800",
    "mov ds, ax",
    "mov es, ax",
    "cld",
    "4:",
    "mov bl, 0x23",
    "call 7f",
    // 4. The bootloader's VBE mode again: the smallest linear-framebuffer
    // mode of the same depth at least as big (the same size if the card has
    // it). Every mode is noted at 0xC00 (8 bytes each) for the wake log.
    "test word ptr [0xF00], 8",
    "jz 9f",
    "mov dword ptr [0xF14], 0xFFFFFFFF",
    "mov word ptr [0xF18], 0xFFFF",
    "mov word ptr [0xF1A], 0",
    "mov dword ptr [0x900], 0x32454256",
    "mov di, 0x900",
    "mov ax, 0x4F00",
    "int 0x10",
    "mov bx, 0x0800",
    "mov ds, bx",
    "cmp ax, 0x004F",
    "jne 9f",
    "mov si, word ptr [0x90E]",
    "mov ax, word ptr [0x910]",
    "mov fs, ax",
    "5:",
    "mov cx, word ptr fs:[si]",
    "cmp cx, 0xFFFF",
    "je 8f",
    "add si, 2",
    "push si",
    "push fs",
    "push cx",
    "mov ax, 0x0800",
    "mov ds, ax",
    "mov es, ax",
    "mov di, 0xB00",
    "mov ax, 0x4F01",
    "int 0x10",
    "pop cx",
    "pop fs",
    "pop si",
    "mov bx, 0x0800",
    "mov ds, bx",
    "cmp ax, 0x004F",
    "jne 5b",
    "mov bx, word ptr [0xF1A]",
    "cmp bx, 96",
    "jae 1f",
    "shl bx, 3",
    "mov word ptr [bx + 0xC00], cx",
    "mov ax, word ptr [0xB12]",
    "mov word ptr [bx + 0xC02], ax",
    "mov ax, word ptr [0xB14]",
    "mov word ptr [bx + 0xC04], ax",
    "mov al, byte ptr [0xB19]",
    "mov byte ptr [bx + 0xC06], al",
    "mov al, byte ptr [0xB00]",
    "mov byte ptr [bx + 0xC07], al",
    "inc word ptr [0xF1A]",
    "1:",
    "test byte ptr [0xB00], 0x80",
    "jz 5b",
    "mov al, byte ptr [0xB19]",
    "cmp al, byte ptr [0xF08]",
    "jne 5b",
    "mov ax, word ptr [0xB12]",
    "cmp ax, word ptr [0xF04]",
    "jb 5b",
    "mov dx, word ptr [0xB14]",
    "cmp dx, word ptr [0xF06]",
    "jb 5b",
    "mul dx",
    "push dx",
    "push ax",
    "pop eax",
    "cmp eax, dword ptr [0xF14]",
    "jae 5b",
    "mov dword ptr [0xF14], eax",
    "mov word ptr [0xF18], cx",
    "jmp 5b",
    "8:",
    "mov cx, word ptr [0xF18]",
    "cmp cx, 0xFFFF",
    "je 9f",
    // The chosen mode's information stays at 0xB00 for the kernel.
    "mov ax, 0x0800",
    "mov es, ax",
    "mov di, 0xB00",
    "mov ax, 0x4F01",
    "push cx",
    "int 0x10",
    "pop cx",
    "mov bx, 0x0800",
    "mov ds, bx",
    "mov es, bx",
    "mov bx, cx",
    "or bx, 0x4000",
    "mov ax, 0x4F02",
    "int 0x10",
    "mov bx, 0x0800",
    "mov ds, bx",
    "mov word ptr [0xF12], ax",
    "mov bl, 0x24",
    "call 7f",
    "9:",
    "cli",
    // jmp far 0800:0000 (the trampoline).
    ".byte 0xEA",
    ".word 0x0000, 0x0800",
    // Wake progress mark: CMOS 0x01 <- BL.
    "7:",
    "mov byte ptr [0xF10], bl",
    "mov al, 1",
    "out 0x70, al",
    "mov al, bl",
    "out 0x71, al",
    "ret",
    "wakevga_end:",
    ".code64",
    ".popsection",
);

// The stand-in BIOS for a video BIOS run after a UEFI boot (no CSM: no
// interrupt table, data area or PCI BIOS below 1 MiB). Copied to
// ENV_SEG:0000; every vector points at its `iret` except these:
//   08h  timer tick: counts at 0040:006C, ends the interrupt at the PIC;
//   11h  equipment word; 12h 640 KiB of base memory;
//   15h  AH=86h waits CX:DX microseconds (one port 80h write each, about
//        1 us); anything else "not supported";
//   16h  no key waiting;
//   1Ah  AH=00h ticks since midnight; AH=B1h the PCI BIOS: present (01h),
//        find device (02h) and class (03h) by scanning every bus, and
//        config reads and writes (08h-0Dh) through ports CF8h/CFCh.
core::arch::global_asm!(
    ".pushsection .rodata.wakebios, \"a\"",
    ".code16",
    ".global wakebios_start",
    ".global wakebios_end",
    ".global wakebios_int08",
    ".global wakebios_int11",
    ".global wakebios_int12",
    ".global wakebios_int15",
    ".global wakebios_int16",
    ".global wakebios_int1a",
    "wakebios_start:",
    "iret",
    "wakebios_int08:",
    "push ax",
    "push ds",
    "xor ax, ax",
    "mov ds, ax",
    "add word ptr [0x46C], 1",
    "adc word ptr [0x46E], 0",
    "mov al, 0x20",
    "out 0x20, al",
    "pop ds",
    "pop ax",
    "iret",
    "wakebios_int11:",
    "push ds",
    "xor ax, ax",
    "mov ds, ax",
    "mov ax, word ptr [0x410]",
    "pop ds",
    "iret",
    "wakebios_int12:",
    "mov ax, 640",
    "iret",
    "wakebios_int15:",
    "cmp ah, 0x86",
    "jne wb_fail86",
    "push ecx",
    "shl ecx, 16",
    "mov cx, dx",
    "test ecx, ecx",
    "jz 2f",
    "1:",
    "out 0x80, al",
    "dec ecx",
    "jnz 1b",
    "2:",
    "pop ecx",
    "xor ah, ah",
    "jmp wb_clc",
    "wakebios_int16:",
    "cmp ah, 0x01",
    "je 1f",
    "cmp ah, 0x11",
    "je 1f",
    "xor ax, ax",
    "iret",
    "1:",
    "push bp",
    "mov bp, sp",
    "or byte ptr [bp + 6], 0x40",
    "pop bp",
    "iret",
    "wakebios_int1a:",
    "cmp ah, 0",
    "jne 1f",
    "push ds",
    "xor ax, ax",
    "mov ds, ax",
    "mov dx, word ptr [0x46C]",
    "mov cx, word ptr [0x46E]",
    "pop ds",
    "jmp wb_clc",
    "1:",
    "cmp ah, 0xB1",
    "jne wb_fail86",
    "cmp al, 0x01",
    "jne 1f",
    "mov edx, 0x20494350",
    "mov ax, 0x0001",
    "mov bx, 0x0300",
    "mov cl, 0xFF",
    "xor edi, edi",
    "jmp wb_clc",
    "1:",
    "cmp al, 0x02",
    "je wb_find",
    "cmp al, 0x03",
    "je wb_find",
    "push dx",
    "cmp al, 0x08",
    "je 1f",
    "cmp al, 0x09",
    "je 2f",
    "cmp al, 0x0A",
    "je 3f",
    "cmp al, 0x0B",
    "je 4f",
    "cmp al, 0x0C",
    "je 5f",
    "cmp al, 0x0D",
    "je 6f",
    "pop dx",
    "mov ah, 0x81",
    "jmp wb_stc",
    "1:",
    "call wb_cfg",
    "in al, dx",
    "mov cl, al",
    "jmp 7f",
    "2:",
    "call wb_cfg",
    "in ax, dx",
    "mov cx, ax",
    "jmp 7f",
    "3:",
    "call wb_cfg",
    "in eax, dx",
    "mov ecx, eax",
    "jmp 7f",
    "4:",
    "call wb_cfg",
    "mov al, cl",
    "out dx, al",
    "jmp 7f",
    "5:",
    "call wb_cfg",
    "mov ax, cx",
    "out dx, ax",
    "jmp 7f",
    "6:",
    "call wb_cfg",
    "mov eax, ecx",
    "out dx, eax",
    "7:",
    "pop dx",
    "xor ah, ah",
    "jmp wb_clc",
    // PCI configuration address for BX (bus, device/function) and DI
    // (register) to CF8h; DX <- the data port. Clobbers EAX.
    "wb_cfg:",
    "movzx eax, bx",
    "shl eax, 8",
    "mov dx, di",
    "and dx, 0xFC",
    "or ax, dx",
    "or eax, 0x80000000",
    "mov dx, 0xCF8",
    "out dx, eax",
    "mov dx, di",
    "and dx, 3",
    "add dx, 0xCFC",
    "ret",
    // Find device (AL=02h: CX device, DX vendor) or class (AL=03h: ECX
    // class code), the SI'th match: BX <- bus, device/function.
    "wb_find:",
    "push ecx",
    "push edx",
    "push esi",
    "push edi",
    "cmp al, 2",
    "jne 1f",
    "movzx edi, cx",
    "shl edi, 16",
    "mov di, dx",
    "jmp 2f",
    "1:",
    "mov edi, ecx",
    "and edi, 0x00FFFFFF",
    "2:",
    "mov cl, al",
    "xor ebx, ebx",
    "3:",
    "movzx eax, bx",
    "shl eax, 8",
    "or eax, 0x80000000",
    "mov dx, 0xCF8",
    "out dx, eax",
    "mov dx, 0xCFC",
    "in eax, dx",
    "cmp eax, 0xFFFFFFFF",
    "je 5f",
    "cmp cl, 2",
    "je 4f",
    "movzx eax, bx",
    "shl eax, 8",
    "or eax, 0x80000008",
    "mov dx, 0xCF8",
    "out dx, eax",
    "mov dx, 0xCFC",
    "in eax, dx",
    "shr eax, 8",
    "4:",
    "cmp eax, edi",
    "jne 5f",
    "test si, si",
    "jz 6f",
    "dec si",
    "5:",
    "inc bx",
    "jnz 3b",
    "pop edi",
    "pop esi",
    "pop edx",
    "pop ecx",
    "mov ah, 0x86",
    "jmp wb_stc",
    "6:",
    "pop edi",
    "pop esi",
    "pop edx",
    "pop ecx",
    "xor ah, ah",
    "jmp wb_clc",
    // Return with the caller's carry flag set or clear (in the FLAGS the
    // interrupt pushed).
    "wb_fail86:",
    "mov ah, 0x86",
    "wb_stc:",
    "push bp",
    "mov bp, sp",
    "or byte ptr [bp + 6], 1",
    "pop bp",
    "iret",
    "wb_clc:",
    "push bp",
    "mov bp, sp",
    "and byte ptr [bp + 6], 0xFE",
    "pop bp",
    "iret",
    "wakebios_end:",
    ".code64",
    ".popsection",
);

unsafe extern "C" {
    static wakevga_start: u8;
    static wakevga_end: u8;
    static wakebios_start: u8;
    static wakebios_end: u8;
    static wakebios_int08: u8;
    static wakebios_int11: u8;
    static wakebios_int12: u8;
    static wakebios_int15: u8;
    static wakebios_int16: u8;
    static wakebios_int1a: u8;
}

/// Where the stand-in BIOS goes (physical 0x30000, just above the ROM
/// copy), with the interrupt table and data area templates the wake
/// routine copies to 0:0 at its offset 0x800.
const ENV_SEG: u16 = 0x3000;
const ENV_TEMPLATE: usize = 0x800;

/// The stand-in BIOS and its interrupt table and data area, at ENV_SEG.
fn write_env() -> Result<(), String> {
    // SAFETY: labels in one section, as `code`.
    let (blob, offs) = unsafe {
        let a = &wakebios_start as *const u8;
        let b = &wakebios_end as *const u8;
        let off = |p: *const u8| (p as usize - a as usize) as u16;
        (
            core::slice::from_raw_parts(a, b as usize - a as usize),
            [
                (0x08u8, off(&wakebios_int08)),
                (0x11, off(&wakebios_int11)),
                (0x12, off(&wakebios_int12)),
                (0x15, off(&wakebios_int15)),
                (0x16, off(&wakebios_int16)),
                (0x1A, off(&wakebios_int1a)),
            ],
        )
    };
    if blob.len() > ENV_TEMPLATE {
        return Err(String::from("the stand-in BIOS is too big"));
    }
    let base = (ENV_SEG as u64) << 4;
    let mut ivt = [((ENV_SEG as u32) << 16); 256];
    for (v, o) in offs {
        ivt[v as usize] |= o as u32;
    }
    let mut bda = [0u8; 0x100];
    bda[0x10..0x12].copy_from_slice(&0x0020u16.to_le_bytes()); // equipment: 80x25 colour
    bda[0x13..0x15].copy_from_slice(&640u16.to_le_bytes()); // base memory, KiB
    bda[0x49] = 0x03; // video mode 3
    bda[0x4A] = 80; // columns
    bda[0x63..0x65].copy_from_slice(&0x3D4u16.to_le_bytes()); // CRTC port
    bda[0x84] = 24; // rows - 1
    bda[0x85] = 16; // character height
    // SAFETY: ENV_SEG:0000..0D00, below 1 MiB (never handed out by the frame
    // allocator; `prepare` checked the memory map says it's free RAM).
    unsafe {
        core::ptr::copy_nonoverlapping(blob.as_ptr(), phys::<u8>(base), blob.len());
        for (i, v) in ivt.iter().enumerate() {
            core::ptr::write_unaligned(phys::<u32>(base + ENV_TEMPLATE as u64 + i as u64 * 4), *v);
        }
        core::ptr::copy_nonoverlapping(bda.as_ptr(), phys::<u8>(base + ENV_TEMPLATE as u64 + 0x400), bda.len());
    }
    Ok(())
}

fn code() -> &'static [u8] {
    // SAFETY: the two labels around the routine above, in one section.
    unsafe {
        let a = &wakevga_start as *const u8;
        let b = &wakevga_end as *const u8;
        core::slice::from_raw_parts(a, b as usize - a as usize)
    }
}

fn phys<T>(addr: u64) -> *mut T {
    (crate::mm::memory::get_phys_mem_offset().as_u64() + addr) as *mut T
}

fn cfg_addr(bus: u8, dev: u8, func: u8, off: u8) -> u32 {
    1 << 31 | (bus as u32) << 16 | (dev as u32 & 0x1F) << 11 | (func as u32 & 7) << 8 | (off as u32 & 0xFC)
}

/// Whether a legacy BIOS is resident with a video BIOS: int 10h points into
/// C000-C7FF and the C0000 shadow holds an option ROM. Not after a UEFI boot.
pub fn legacy_video_bios() -> bool {
    // SAFETY: the real-mode IVT and the C0000 shadow, mapped with all
    // physical memory (read only).
    unsafe {
        let seg = core::ptr::read_volatile(phys::<u16>(0x10 * 4 + 2));
        let sig = core::ptr::read_volatile(phys::<u16>(0xC0000));
        (0xC000..0xC800).contains(&seg) && sig == 0xAA55
    }
}

/// Why the screen would stay dark after waking, if it would: nothing can set
/// the card up again. Looked up once: reading a card's ROM turns its memory
/// off for a moment. A PC with no screen has nothing to lose.
pub fn stays_dark() -> Option<String> {
    static KNOWN: spin::Mutex<Option<Option<String>>> = spin::Mutex::new(None);
    let mut known = KNOWN.lock();
    if let Some(k) = known.as_ref() {
        return k.clone();
    }
    let find = || {
        if !crate::mm::memory::uefi_boot() || crate::gfx::vga_buffer::firmware_framebuffer().is_none() {
            return None;
        }
        let gpu = crate::hal::devices().iter().map(|d| d.pci.clone()).find(|p| p.class == 0x03 && p.subclass == 0x00)?;
        // A laptop's own screen: VEILOS starts it again itself.
        let laptop = crate::gfx::intel_wake::supported();
        if laptop.is_ok() {
            return None;
        }
        if PciAddress::new(0, 0, 0).read_u32(0) & 0xFFFF != 0x8086 {
            return Some(String::from("VEILOS can't run a video BIOS on this chipset"));
        }
        let why = rom_image(&gpu).err()?;
        Some(match laptop {
            Err(l) if gpu.vendor_id == 0x8086 => format!("{}; {}", why, l),
            _ => why,
        })
    };
    let why = find();
    *known = Some(why.clone());
    why
}

/// The card's legacy image, kept from the first sleep. Once its video BIOS
/// has run again after a wake, the card may not show its ROM any more (the
/// GTX 745 then reads ef be 00 00...), and the second wake had no image to run.
static ROM_KEPT: spin::Mutex<Option<((u8, u8, u8), Vec<u8>)>> = spin::Mutex::new(None);

fn rom_image(gpu: &crate::hal::pci::PciDevice) -> Result<Vec<u8>, String> {
    let at = (gpu.bus, gpu.device, gpu.function);
    let mut kept = ROM_KEPT.lock();
    if let Some((_, img)) = kept.as_ref().filter(|k| k.0 == at) {
        return Ok(img.clone());
    }
    let img = read_rom(gpu)?;
    *kept = Some((at, img.clone()));
    Ok(img)
}

/// The card's legacy (x86) image from its expansion ROM, if it has one.
fn read_rom(gpu: &crate::hal::pci::PciDevice) -> Result<Vec<u8>, String> {
    let a = gpu.address();
    let bar = a.read_u32(0x30);
    // The ROM's size: the BAR's writable address bits.
    let cmd = a.read_u32(0x04);
    a.write_u32(0x04, cmd & !0x2);
    a.write_u32(0x30, 0xFFFF_F800);
    let mask = a.read_u32(0x30) & 0xFFFF_F800;
    a.write_u32(0x30, bar);
    if mask == 0 {
        a.write_u32(0x04, cmd);
        return Err(String::from("the card has no expansion ROM"));
    }
    let size = (!mask as u64 & 0xFFFF_FFFF) + 1;
    let mut base = (bar & !0x7FF) as u64;
    let mut note = String::new();
    if base == 0 || base as u32 == mask {
        // Firmware read the ROM and left the BAR unassigned (OVMF leaves
        // the sizing pattern): borrow a free address for the read.
        let Some(free) = free_rom_address(gpu, size) else {
            a.write_u32(0x04, cmd);
            return Err(format!("the card's {} KiB ROM has no address and no free one was found for it", size / 1024));
        };
        base = free;
        note = format!(" (read at a borrowed address, {:#x})", free);
    }
    a.write_u32(0x04, cmd | 0x2);
    a.write_u32(0x30, base as u32 | 1);
    map_identity(base, size);
    if let Some(at) = crate::mm::memory::translate_with_flags(base).map(|(p, _)| p).filter(|&p| p != base) {
        a.write_u32(0x30, bar);
        a.write_u32(0x04, cmd);
        return Err(format!("the card's ROM at {:#x} can't be read: that address is mapped to {:#x}", base, at));
    }
    let rom = |o: u64| unsafe { core::ptr::read_volatile((base + o) as *const u8) };
    let mut found = Err(format!(
        "the card's ROM (BAR {:#x}{}) has no legacy (x86) video BIOS image; it starts {:02x} {:02x} {:02x} {:02x}",
        bar, note, rom(0), rom(1), rom(2), rom(3)
    ));
    let mut off = 0u64;
    for _ in 0..8 {
        if rom(off) != 0x55 || rom(off + 1) != 0xAA {
            break;
        }
        let pcir = off + (rom(off + 0x18) as u64 | (rom(off + 0x19) as u64) << 8);
        if &[rom(pcir), rom(pcir + 1), rom(pcir + 2), rom(pcir + 3)] != b"PCIR" {
            break;
        }
        let len = (rom(pcir + 0x10) as u64 | (rom(pcir + 0x11) as u64) << 8) * 512;
        let code_type = rom(pcir + 0x14);
        let last = rom(pcir + 0x15) & 0x80 != 0;
        if code_type == 0 && len as usize <= ROM_MAX && len > 0 {
            found = Ok((0..len).map(|i| rom(off + i)).collect::<Vec<u8>>());
            break;
        }
        if last || len == 0 {
            break;
        }
        off += len;
    }
    a.write_u32(0x30, bar);
    a.write_u32(0x04, cmd);
    found
}

/// A `size`-aligned address range for the card's ROM that the bridge above
/// it forwards (or below the 4 GiB I/O area, on the root bus) and that no
/// device's memory BAR or RAM uses.
fn free_rom_address(gpu: &crate::hal::pci::PciDevice, size: u64) -> Option<u64> {
    let devices = crate::hal::pci::devices();
    let (lo, hi) = devices
        .iter()
        .filter(|d| d.is_bridge())
        .find(|d| (d.address().read_u32(0x18) >> 8) as u8 == gpu.bus)
        .map(|b| {
            let m = b.address().read_u32(0x20) as u64;
            ((m & 0xFFF0) << 16, (((m >> 16) & 0xFFF0) << 16) | 0xF_FFFF)
        })
        .unwrap_or((crate::mm::memory::top_of_ram().min(0xE000_0000), 0xFEBF_FFFF));
    let used: Vec<(u64, u64)> = devices
        .iter()
        .flat_map(|d| d.bars.iter().filter(|b| b.is_mem() && b.base != 0).map(|b| (b.base, b.base + b.size)).collect::<Vec<_>>())
        .collect();
    let free = |at: u64| at >= lo && at + size - 1 <= hi && !used.iter().any(|&(s, e)| at < e && s < at + size);
    // Just past one of the card's own BARs first, then anywhere in the window.
    let mut tries: Vec<u64> = gpu.bars.iter().filter(|b| b.is_mem() && b.base != 0).map(|b| b.base + b.size).collect();
    tries.push(lo);
    for t in tries {
        let mut at = (t + size - 1) & !(size - 1);
        while at + size - 1 <= hi && at < 0x1_0000_0000 {
            if free(at) {
                return Some(at);
            }
            at += size;
        }
    }
    None
}

fn map_identity(phys: u64, bytes: u64) {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
    use x86_64::{PhysAddr, VirtAddr};
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_CACHE;
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut fa = crate::mm::memory::GlobalFrameAllocator;
    let mut a = phys & !0xFFF;
    while a < phys + bytes {
        let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(a));
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(a));
        if let Ok(tlb) = unsafe { mapper.map_to(page, frame, flags, &mut fa) } {
            tlb.flush();
        }
        a += 4096;
    }
}

/// Before sleeping, after the trampoline page is set up: the routine and
/// its parameters. Returns whether the wake stub should go through it, and
/// a line for the sleep log.
pub fn prepare(page_phys: u64) -> (bool, String) {
    // After a UEFI boot nothing of a BIOS is below 1 MiB: the card's own
    // legacy image runs with the stand-in BIOS (`write_env`) instead.
    // Looking there isn't enough: the last wake's routine left an interrupt
    // table and a video BIOS of its own, which made the second sleep take a
    // UEFI PC for a legacy one and leave out what the video BIOS needs (its
    // timer tick, and VGA forwarded to the card).
    let uefi = crate::mm::memory::uefi_boot() || !legacy_video_bios();
    let devices = crate::hal::devices();
    let Some(gpu) = devices.iter().map(|d| d.pci.clone()).find(|p| p.class == 0x03 && p.subclass == 0x00) else {
        return (false, String::from("no VGA-class display device"));
    };
    let Some(fb) = crate::gfx::vga_buffer::firmware_framebuffer() else {
        return (false, String::from("no firmware framebuffer"));
    };

    // The PCI configuration: bridges above the card (root first), the card,
    // then the PAM registers opening C0000-CFFFF for writing.
    let mut table: Vec<(u32, u32)> = Vec::new();
    let mut bridges: Vec<(u8, crate::hal::pci::PciDevice)> = devices
        .iter()
        .map(|d| d.pci.clone())
        .filter(|p| p.header_type & 0x7F == 1)
        .filter_map(|p| {
            let buses = p.address().read_u32(0x18);
            let (sec, sub) = ((buses >> 8) as u8, (buses >> 16) as u8);
            (sec <= gpu.bus && gpu.bus <= sub && sec != 0).then_some((sec, p))
        })
        .collect();
    bridges.sort_by_key(|&(sec, _)| sec);
    for (_, b) in &bridges {
        let a = b.address();
        for off in [0x18u8, 0x1C, 0x20, 0x24, 0x28, 0x2C, 0x3C, 0x04] {
            let mut v = a.read_u32(off);
            if uefi && off == 0x3C {
                // Bridge control: legacy VGA ranges forwarded to the card
                // (a GOP driver never needs them; the video BIOS does).
                v |= 1 << 19;
            }
            table.push((cfg_addr(b.bus, b.device, b.function, off), v));
        }
    }
    let ga = gpu.address();
    for off in [0x10u8, 0x14, 0x18, 0x1C, 0x20, 0x24, 0x30, 0x3C, 0x04] {
        let mut v = ga.read_u32(off);
        if off == 0x30 {
            v &= !1;
        }
        if uefi && off == 0x04 {
            v |= 0x7; // I/O, memory, bus master
        }
        table.push((cfg_addr(gpu.bus, gpu.device, gpu.function, off), v));
    }
    let host = PciAddress::new(0, 0, 0);
    let host_id = host.read_u32(0);
    let mut flags = DO_CONFIG | DO_POST | DO_MODE;
    let mut rom_note = String::from("the video BIOS left at C0000");
    if host_id & 0xFFFF == 0x8086 {
        // PAM0..3 in one dword: 0x90 on Q35's MCH (QEMU), 0x80 on Core-era
        // host bridges. PAM1/PAM2 (C0000-CFFFF) to read/write DRAM.
        let pam: u8 = if host_id >> 16 == 0x29C0 { 0x90 } else { 0x80 };
        let v = host.read_u32(pam);
        table.push((cfg_addr(0, 0, 0, pam), v & 0xFF0000FF | 0x0033_3300));
        match rom_image(&gpu) {
            Err(e) => rom_note = e,
            Ok(img) => {
                // SAFETY: 0x20000.. below 1 MiB: never handed out by the frame
                // allocator, unused after boot.
                unsafe { core::ptr::copy_nonoverlapping(img.as_ptr(), phys::<u8>(ROM_COPY), img.len()) };
                let words = (img.len() / 2) as u16;
                unsafe {
                    core::ptr::write_unaligned(phys::<u16>(page_phys + PARAMS_OFF as u64 + 0x0A), words);
                    core::ptr::write_unaligned(phys::<u16>(page_phys + PARAMS_OFF as u64 + 0x0C), (ROM_COPY >> 4) as u16);
                }
                flags |= DO_COPY;
                rom_note = format!("its {} KiB ROM image copied to C0000 first", img.len() / 1024);
            }
        }
    }
    if uefi {
        if flags & DO_COPY == 0 {
            let why = if host_id & 0xFFFF == 0x8086 {
                rom_note
            } else {
                String::from("VEILOS can't open this chipset's C0000 shadow")
            };
            return (false, format!("UEFI boot and {}: the screen can't be set up again after waking", why));
        }
        let env = (ENV_SEG as u64) << 4;
        if !crate::mm::memory::is_usable_ram_range(ROM_COPY, ROM_COPY + ROM_MAX as u64)
            || !crate::mm::memory::is_usable_ram_range(env, env + 0x1000)
        {
            return (false, String::from("UEFI boot and the memory below 1 MiB the video BIOS needs isn't free RAM"));
        }
        if let Err(e) = write_env() {
            return (false, e);
        }
        flags |= DO_ENV;
        rom_note.push_str(", with VEILOS's stand-in BIOS (UEFI boot)");
    }
    if table.len() > TABLE_MAX {
        return (false, format!("{} PCI registers to restore; room for {}", table.len(), TABLE_MAX));
    }
    let code = code();
    if code.len() > 0x900 - CODE_OFF {
        return (false, String::from("the wake video routine is too big"));
    }
    let post_ax = (gpu.bus as u16) << 8 | (gpu.device as u16) << 3 | gpu.function as u16;
    // SAFETY: the trampoline page (0x8000), owned by smp.rs; nothing runs
    // from it while preparing to sleep.
    unsafe {
        core::ptr::copy_nonoverlapping(code.as_ptr(), phys::<u8>(page_phys + CODE_OFF as u64), code.len());
        let p = page_phys + PARAMS_OFF as u64;
        core::ptr::write_unaligned(phys::<u16>(p), flags);
        core::ptr::write_unaligned(phys::<u16>(p + 2), post_ax);
        core::ptr::write_unaligned(phys::<u16>(p + 4), fb.width as u16);
        core::ptr::write_unaligned(phys::<u16>(p + 6), fb.height as u16);
        core::ptr::write_unaligned(phys::<u8>(p + 8), (fb.bytes_per_pixel * 8) as u8);
        core::ptr::write_unaligned(phys::<u16>(p + 0x0E), table.len() as u16);
        core::ptr::write_unaligned(phys::<u16>(p + 0x10), 0);
        core::ptr::write_unaligned(phys::<u16>(p + 0x12), 0xFFFF);
        core::ptr::write_unaligned(phys::<u16>(p + 0x1A), 0);
        core::ptr::write_unaligned(phys::<u16>(p + 0x1C), ENV_SEG);
        for (i, &(addr, val)) in table.iter().enumerate() {
            let e = page_phys + TABLE_OFF as u64 + i as u64 * 8;
            core::ptr::write_unaligned(phys::<u32>(e), addr);
            core::ptr::write_unaligned(phys::<u32>(e + 4), val);
        }
    }
    (
        true,
        format!(
            "video BIOS of {:02x}:{:02x}.{} ({:04x}:{:04x}) runs again on wake, {}, then VBE {}x{}x{}; {} PCI register(s) restored first",
            gpu.bus, gpu.device, gpu.function, gpu.vendor_id, gpu.device_id, rom_note,
            fb.width, fb.height, fb.bytes_per_pixel * 8, table.len()
        ),
    )
}

/// After waking: how far the wake video routine got and what VBE said to
/// the mode set (0x004F is success).
pub fn report(page_phys: u64) -> String {
    let p = page_phys + PARAMS_OFF as u64;
    // SAFETY: the trampoline page's parameter block, written by the routine.
    let (last, vbe) = unsafe { (core::ptr::read_unaligned(phys::<u8>(p + 0x10)), core::ptr::read_unaligned(phys::<u16>(p + 0x12))) };
    let mut out = match (last, vbe) {
        (0x24, 0x004F) => {
            let (base, pitch, w, h) = mode_info(page_phys);
            format!("video BIOS ran again and VBE mode {}x{} is set ({} bytes a line at {:#x})", w, h, pitch, base)
        }
        (0x24, v) => format!("video BIOS ran again; VBE mode set answered {:#06x}", v),
        (0x23, _) => String::from("video BIOS ran again, but no VBE mode at least as big as the framebuffer"),
        (l, _) => format!("the wake video routine stopped at step {:#x}", l),
    };
    // SAFETY: as above; the mode notes at 0xC00, written by the routine.
    let n = unsafe { core::ptr::read_unaligned(phys::<u16>(p + 0x1A)) }.min(96) as u64;
    if n > 0 {
        out.push_str("; the card's modes:");
        for i in 0..n {
            let e = page_phys + 0xC00 + i * 8;
            let (m, w, h, bpp, attr) = unsafe {
                (
                    core::ptr::read_unaligned(phys::<u16>(e)),
                    core::ptr::read_unaligned(phys::<u16>(e + 2)),
                    core::ptr::read_unaligned(phys::<u16>(e + 4)),
                    core::ptr::read_unaligned(phys::<u8>(e + 6)),
                    core::ptr::read_unaligned(phys::<u8>(e + 7)),
                )
            };
            out.push_str(&format!(" {:x}={}x{}x{}{}", m, w, h, bpp, if attr & 0x80 != 0 { "" } else { "(no LFB)" }));
        }
    }
    out
}

/// The mode the routine set: framebuffer, bytes a line, size (VBE mode
/// information it left at 0xB00).
fn mode_info(page_phys: u64) -> (u64, usize, usize, usize) {
    let m = page_phys + 0xB00;
    // SAFETY: the mode information block in the trampoline page.
    unsafe {
        let r16 = |o: u64| core::ptr::read_unaligned(phys::<u16>(m + o)) as usize;
        let base = core::ptr::read_unaligned(phys::<u32>(m + 0x28)) as u64;
        // LinBytesPerScanLine (VBE 3.0; the controller information at
        // 0x900 has the version) is the pitch in linear modes.
        let version = core::ptr::read_unaligned(phys::<u16>(page_phys + 0x904));
        let lin = r16(0x32);
        (base, if version >= 0x300 && lin != 0 { lin } else { r16(0x10) }, r16(0x12), r16(0x14))
    }
}

/// After a wake that set the mode again: the desktop's framebuffer on it
/// (the line pitch may differ from the firmware's). Says what it did.
pub fn adopt_mode(page_phys: u64) -> String {
    let (base, pitch, _, _) = mode_info(page_phys);
    crate::gfx::graphics::firmware_mode_again(base, pitch)
}

/// After waking: whether the video BIOS ran again and set the mode.
pub fn reposted(page_phys: u64) -> bool {
    let p = page_phys + PARAMS_OFF as u64;
    // SAFETY: as `report`.
    unsafe { core::ptr::read_unaligned(phys::<u8>(p + 0x10)) == 0x24 && core::ptr::read_unaligned(phys::<u16>(p + 0x12)) == 0x004F }
}
