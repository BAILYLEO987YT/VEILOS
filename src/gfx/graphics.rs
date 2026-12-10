use crate::println;
use crate::hal::pci;
use spin::Mutex;
use x86_64::{VirtAddr, structures::paging::{Mapper, Page, PageTableFlags, Size4KiB}};

// -----| framebuffer abstractions |-----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub base_addr: u64,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
}

impl Framebuffer {
    /// Robustly plots a single pixel.
    pub fn plot_pixel(&self, x: usize, y: usize, color: Color) {
        if x >= self.width || y >= self.height {
            return;
        }

        let pixel_offset = y * self.stride + x;
        let p_ptr = (self.base_addr + (pixel_offset as u64 * 4)) as *mut u32;

        // Default to ARGB format for manual probing (Typical for QEMU stdvga)
        let pixel_val = (color.b as u32) | ((color.g as u32) << 8) | ((color.r as u32) << 16);

        unsafe { *p_ptr = pixel_val; }
    }

    pub fn clear(&self, color: Color) {
        // Pack the pixel value once, then fill entire rows at a time.
        let pixel_val = (color.b as u32) | ((color.g as u32) << 8) | ((color.r as u32) << 16);
        for y in 0..self.height {
            let row_ptr = (self.base_addr + (y * self.stride) as u64 * 4) as *mut u32;
            unsafe {
                core::slice::from_raw_parts_mut(row_ptr, self.width).fill(pixel_val);
            }
        }
    }
}

/// The first display head's framebuffer: boot console text and the GPU
/// command model's scanout. The desktop draws through `HEADS`.
pub static FRAMEBUFFER: Mutex<Option<Framebuffer>> = Mutex::new(None);

// -----| logical display (HAL step 7D) |-----
//
// Every display adapter bound is one head. The desktop sees one logical
// display: the heads side by side, left to right in the order they bound,
// all in the same mode (so their rows line up). `ui::commit_dirty_rect` and
// the hardware cursor split their work over the heads; everything else draws
// into the one back buffer and never knows how many screens there are.

/// One display head: an adapter's framebuffer and where it sits on the desktop.
pub struct Head {
    pub fb: Framebuffer,
    /// Left edge on the logical display.
    pub x: usize,
    /// The adapter's whole VRAM aperture (identity-mapped): the framebuffer is
    /// its start, `gpu_driver` keeps surfaces after it.
    pub vram_base: u64,
    pub vram_size: usize,
    pub location: alloc::string::String,
    /// The adapter's Windows display driver presents this head (dxgk): `fb`
    /// is then a copy in system memory the desktop draws into, and `direct`
    /// the framebuffer the head showed before (the crash screen still
    /// draws there).
    pub wddm: Option<usize>,
    pub direct: Framebuffer,
}

pub static HEADS: Mutex<alloc::vec::Vec<Head>> = Mutex::new(alloc::vec::Vec::new());

/// Size of the VRAM aperture starting at `base`, if a head maps it.
pub fn vram_mapping(base: u64) -> Option<usize> {
    HEADS.lock().iter().find(|h| h.vram_base == base).map(|h| h.vram_size)
}

/// Bytes at the start of the aperture at `base` that are scanout.
pub fn scanout_bytes(base: u64) -> usize {
    HEADS.lock().iter().find(|h| h.vram_base == base).map_or(0, |h| h.fb.stride * h.fb.height * 4)
}

/// One line per head, for the terminal's DISPLAYS command.
pub fn describe_heads() -> alloc::vec::Vec<alloc::string::String> {
    let heads = HEADS.lock();
    let mut out: alloc::vec::Vec<_> = heads.iter().enumerate().map(|(i, h)| alloc::format!(
        "  head {}: {} {}x{} at x={} (VRAM {} MiB)",
        i, h.location, h.fb.width, h.fb.height, h.x, h.vram_size >> 20
    )).collect();
    out.push(alloc::format!("  logical display: {}x{}", crate::gui::ui::screen_w(), crate::gui::ui::screen_h()));
    out
}

// -----| heads Windows display drivers present (nt/dxgk) |-----

/// System-memory copies of heads a Windows driver presents: (adapter, the
/// copy's address, its stride in pixels). Kept apart from `HEADS` because
/// dxgk::present reads it while `HEADS` is locked.
static SHADOWS: Mutex<alloc::vec::Vec<(usize, u64, usize)>> = Mutex::new(alloc::vec::Vec::new());

/// The framebuffer of the head showing memory in `ranges` (an adapter's
/// memory resources): the adapter's POST display, if VEILOS shows one.
pub fn head_framebuffer(ranges: &[(u64, u64)]) -> Option<Framebuffer> {
    let heads = HEADS.lock();
    heads.iter().find(|h| ranges.iter().any(|&(b, l)| h.direct.base_addr >= b && h.direct.base_addr < b + l)).map(|h| h.direct)
}

/// A Windows display driver takes the head showing `post` (or memory in
/// `ranges`): from now on the desktop draws into a copy in system memory
/// and dxgk presents it through the driver. The head's index and the
/// framebuffer it showed.
pub fn hand_over(adapter: usize, ranges: &[(u64, u64)], post: Option<u64>) -> Option<(usize, Framebuffer)> {
    let mut heads = HEADS.lock();
    let i = heads.iter().position(|h| {
        h.wddm.is_none() && (post == Some(h.direct.base_addr) || ranges.iter().any(|&(b, l)| h.direct.base_addr >= b && h.direct.base_addr < b + l))
    })?;
    let head = &mut heads[i];
    let fb = head.direct;
    let mut copy = alloc::vec![0u32; fb.stride * fb.height];
    unsafe { core::ptr::copy_nonoverlapping(fb.base_addr as *const u32, copy.as_mut_ptr(), copy.len()) };
    let addr = copy.leak().as_mut_ptr() as u64;
    SHADOWS.lock().push((adapter, addr, fb.stride));
    head.fb.base_addr = addr;
    head.wddm = Some(adapter);
    let mut first = FRAMEBUFFER.lock();
    if first.is_some_and(|f| f.base_addr == fb.base_addr) {
        *first = Some(head.fb);
    }
    crate::serial_println!("[GRAPHICS] head {} ({}) handed to Windows display adapter {}", i, head.location, adapter);
    Some((i, fb))
}

/// Identity-map a framebuffer a display driver handed back (write-combining,
/// as map_direct_hw does; pages already mapped are left as they are). Only
/// inside a display device's memory BAR, and as wide as the desktop.
fn map_display_memory(phys: u64, bytes: u64, stride: usize, width: usize) -> Result<(), &'static str> {
    if stride < width {
        return Err("narrower than the desktop");
    }
    let inside = |b: &pci::Bar| phys >= b.base && phys + bytes <= b.base + b.size;
    if !pci::devices().iter().any(|d| d.class == 0x03 && d.bars.iter().any(|b| b.is_mem() && b.base != 0 && inside(b))) {
        return Err("not in a display device's memory");
    }
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut frames = crate::mm::memory::GlobalFrameAllocator;
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::WRITE_THROUGH;
    let start = phys & !4095;
    for at in (start..phys + bytes).step_by(4096) {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
        if mapper.translate_page(page).is_ok() {
            continue;
        }
        let frame = x86_64::structures::paging::PhysFrame::containing_address(x86_64::PhysAddr::new(at));
        unsafe { mapper.map_to(page, frame, flags, &mut frames) }.map_err(|_| "can't be mapped")?.ignore();
    }
    x86_64::instructions::tlb::flush_all();
    Ok(())
}

/// The driver gave the display back (unloaded): the head shows `back` (or
/// the framebuffer it showed before) directly again, with what the desktop
/// last drew.
pub fn give_back(adapter: usize, back: Option<crate::nt::dxgk::Display>) {
    let mut heads = HEADS.lock();
    let Some(head) = heads.iter_mut().find(|h| h.wddm == Some(adapter)) else { return };
    let mut fb = head.direct;
    if let Some(b) = back.filter(|b| b.width as usize == fb.width && b.height as usize == fb.height && b.phys != 0) {
        // A physical address: NVIDIA hands back a framebuffer of its own
        // (not the firmware's VEILOS drew in before), so it's mapped first.
        let bytes = b.pitch as u64 * b.height as u64;
        match map_display_memory(b.phys, bytes, (b.pitch / 4) as usize, fb.width) {
            Ok(()) => {
                fb.base_addr = b.phys;
                fb.stride = b.pitch as usize / 4;
            }
            Err(e) => crate::serial_println!(
                "[GRAPHICS] Windows display adapter {} handed back {:#x} ({} bytes a line): {}; the old framebuffer at {:#x} is shown",
                adapter, b.phys, b.pitch, e, fb.base_addr
            ),
        }
    }
    let shadow = head.fb;
    for y in 0..fb.height {
        unsafe {
            core::ptr::copy_nonoverlapping(
                (shadow.base_addr as *const u32).add(y * shadow.stride),
                (fb.base_addr as *mut u32).add(y * fb.stride),
                fb.width,
            );
        }
    }
    head.fb = fb;
    head.direct = fb;
    head.wddm = None;
    let mut first = FRAMEBUFFER.lock();
    if first.is_some_and(|f| f.base_addr == shadow.base_addr) {
        *first = Some(fb);
    }
    // The copy is left allocated: a present already under way may still
    // read it.
    SHADOWS.lock().retain(|s| s.0 != adapter);
    crate::serial_println!("[GRAPHICS] Windows display adapter {} gave its head back", adapter);
}

/// The system-memory copy adapter `adapter` presents from: (address, stride).
pub fn shadow_of(adapter: usize) -> Option<(u64, usize)> {
    SHADOWS.lock().iter().find(|s| s.0 == adapter).map(|s| (s.1, s.2))
}

/// The desktop changed part of `head` (head coordinates): if a Windows
/// driver presents it, present that part.
pub fn presented(head: &Head, x: usize, y: usize, w: usize, h: usize) {
    if let Some(a) = head.wddm {
        crate::nt::dxgk::present(a, x, y, w, h);
    }
}

// -----| Bochs DISPI registers |-----

use x86_64::instructions::port::Port;

/// VBE_DISPI register indices.
const DISPI_XRES: u16 = 1;
const DISPI_YRES: u16 = 2;
const DISPI_BPP: u16 = 3;
const DISPI_ENABLE: u16 = 4;
const DISPI_VIRT_WIDTH: u16 = 6;
const DISPI_ENABLED: u16 = 0x01;
const DISPI_LFB_ENABLED: u16 = 0x40;

/// Where an adapter's DISPI registers are. The I/O ports (0x1CE/0x1CF) only
/// reach the legacy VGA device, of which there is at most one; the MMIO block
/// in BAR2 (DISPI at +0x500, one u16 per index) reaches each adapter, and is
/// the only way into `bochs-display`, which has no I/O ports at all.
#[derive(Clone, Copy)]
enum Dispi {
    Ports,
    Mmio(u64),
}

impl Dispi {
    const MMIO_OFFSET: u64 = 0x500;

    fn for_device(dev: &pci::PciDevice) -> Result<Self, &'static str> {
        let bar2 = dev.bar(2);
        let Some(base) = bar2.mem_base().filter(|_| bar2.size >= 0x600) else {
            return Ok(Dispi::Ports);
        };
        // Registers: uncached, unlike the framebuffer.
        let mut mapper = unsafe { crate::mm::memory::get_mapper() };
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(base));
        let frame = x86_64::structures::paging::PhysFrame::containing_address(x86_64::PhysAddr::new(base));
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_CACHE;
        match unsafe { mapper.map_to(page, frame, flags, &mut crate::mm::memory::GlobalFrameAllocator) } {
            Ok(f) => f.flush(),
            Err(x86_64::structures::paging::mapper::MapToError::PageAlreadyMapped(_)) => {}
            Err(_) => return Err("could not map the register BAR"),
        }
        Ok(Dispi::Mmio(base))
    }

    fn write(self, index: u16, data: u16) {
        match self {
            Dispi::Ports => unsafe {
                Port::<u16>::new(0x1CE).write(index);
                Port::<u16>::new(0x1CF).write(data);
            },
            Dispi::Mmio(base) => unsafe {
                core::ptr::write_volatile((base + Self::MMIO_OFFSET + index as u64 * 2) as *mut u16, data);
            },
        }
    }

    fn read(self, index: u16) -> u16 {
        match self {
            Dispi::Ports => unsafe {
                Port::<u16>::new(0x1CE).write(index);
                Port::<u16>::new(0x1CF).read()
            },
            Dispi::Mmio(base) => unsafe { core::ptr::read_volatile((base + Self::MMIO_OFFSET + index as u64 * 2) as *const u16) },
        }
    }
}

/// Mode used when no valid one is requested.
const DEFAULT_MODE: (usize, usize) = (1024, 768);

/// Where the boot resolution can be chosen: one line, `WIDTHxHEIGHT`.
const DISPLAY_CONFIG_PATH: &str = "/etc/display.cfg";

/// The mode requested in `/etc/display.cfg`, if it parses, is in a sane range
/// and fits in `vram_bytes` at 32 bpp. Read when the display binds, which is
/// after the storage drivers have mounted the root volume.
fn requested_mode(vram_bytes: usize) -> Option<(usize, usize)> {
    let raw = crate::fs::vfs::VFS.read_file(DISPLAY_CONFIG_PATH).ok()?;
    let text = core::str::from_utf8(&raw).ok()?.trim();
    let (w, h) = text.split_once(|c| c == 'x' || c == 'X')?;
    let (w, h): (usize, usize) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    let fits = (320..=4096).contains(&w) && (200..=2160).contains(&h) && w % 8 == 0 && w * h * 4 <= vram_bytes;
    if !fits {
        crate::serial_println!("[GRAPHICS] {} asks for {}x{}: out of range or too big for {} MiB VRAM; using default",
            DISPLAY_CONFIG_PATH, w, h, vram_bytes >> 20);
        return None;
    }
    Some((w, h))
}

/// Bochs/QEMU display adapters (stdvga, bochs-display): a linear framebuffer
/// in BAR0, mode set through the DISPI registers. Bound by `hal::bind`; every
/// adapter becomes a head of the logical display.
///
/// Matching on the Bochs vendor ID matters: on Intel/AMD/NVIDIA cards BAR0 is
/// the register block, and the old "first display device's BAR0" logic would
/// have written pixels into device registers.
pub const LFB_DISPLAY_DRIVER: crate::hal::Driver = crate::hal::Driver {
    name: "bochs-lfb",
    class: crate::hal::DeviceClass::Display,
    matches: is_bochs_display,
    probe: probe_display,
    // The logical display's size is fixed once the back buffer exists.
    remove: None,
    suspend: None,
    resume: Some(resume_display),
};

fn is_bochs_display(dev: &pci::PciDevice) -> bool {
    dev.vendor_id == 0x1234 && dev.bar(0).mem_base().is_some_and(|b| b != 0)
}

fn probe_display(dev: &pci::PciDevice) -> Result<(), alloc::string::String> {
    // The back buffer is sized from the logical display once, at boot.
    if crate::gui::ui::BACK_BUFFER.lock().is_some() {
        return Err(alloc::string::String::from("display added after boot: not driven"));
    }
    let location = alloc::format!("{:02x}:{:02x}.{}", dev.bus, dev.device, dev.function);
    println!("[GRAPHICS] Probing Bochs/QEMU display adapter at {}...", location);

    // The display controller's linear framebuffer (BAR0 on BGA).
    let bar0 = dev.bar(0);
    let phys_addr = bar0.mem_base().unwrap_or(0);
    dev.enable_decode();
    let regs = Dispi::for_device(dev).map_err(alloc::string::String::from)?;
    if matches!(regs, Dispi::Ports) && !HEADS.lock().is_empty() {
        // The ports belong to the legacy VGA device, already driven.
        return Err(alloc::string::String::from("no MMIO registers and the I/O ports are taken"));
    }

    // Mode: /etc/display.cfg ("WIDTHxHEIGHT") if present and it fits the
    // adapter's memory, else 1024x768, 32 bpp. Later heads take the first
    // head's mode so the logical display's rows line up.
    let first = HEADS.lock().first().map(|h| (h.fb.width, h.fb.height));
    let (want_w, want_h) = first.unwrap_or_else(|| requested_mode(bar0.size as usize).unwrap_or(DEFAULT_MODE));
    regs.write(DISPI_ENABLE, 0);
    regs.write(DISPI_XRES, want_w as u16);
    regs.write(DISPI_YRES, want_h as u16);
    regs.write(DISPI_BPP, 32);
    regs.write(DISPI_ENABLE, DISPI_ENABLED | DISPI_LFB_ENABLED);

    // Use what the adapter actually set, and its line pitch (virtual width),
    // rather than assuming the request was honoured and stride == width.
    let width = regs.read(DISPI_XRES) as usize;
    let height = regs.read(DISPI_YRES) as usize;
    let stride = (regs.read(DISPI_VIRT_WIDTH) as usize).max(width);
    if width == 0 || height == 0 || first.is_some_and(|f| f != (width, height)) {
        return Err(alloc::format!("adapter rejected mode {}x{} (set {}x{})", want_w, want_h, width, height));
    }
    println!("[GRAPHICS] Hardware Resolution Set: {}x{}x32 (stride {})", width, height, stride);
    crate::serial_println!("[GRAPHICS] {} mode {}x{} stride {} (requested {}x{}, registers {})", location, width, height, stride,
        want_w, want_h, if matches!(regs, Dispi::Mmio(_)) { "MMIO" } else { "I/O ports" });

    // Identity-map the whole aperture (write-combining, see map_direct_hw):
    // the framebuffer at its start, GPU surfaces (gpu_driver) after it.
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut frame_allocator = crate::mm::memory::GlobalFrameAllocator;

    let fb_size = stride * height * 4;
    let vram_size = (bar0.size as usize).max(fb_size);
    if let Err(e) = map_direct_hw(phys_addr as u64, vram_size as u64, phys_addr as u64, &mut mapper, &mut frame_allocator) {
        println!("[GRAPHICS] ERROR: Failed to map framebuffer: {}", e);
        return Err(alloc::format!("framebuffer mapping failed: {}", e));
    }

    let fb = Framebuffer { base_addr: phys_addr as u64, width, height, stride };
    // The boot console drew on this memory; the mode is ours now.
    crate::gfx::vga_buffer::stop_drawing();
    fb.clear(Color { r: 20, g: 20, b: 35 });
    let mut heads = HEADS.lock();
    let x = heads.iter().map(|h| h.fb.width).sum();
    if heads.is_empty() {
        *FRAMEBUFFER.lock() = Some(fb);
    }
    heads.push(Head { fb, x, vram_base: phys_addr as u64, vram_size, location, wddm: None, direct: fb });

    // Everything sized from the screen (back buffer, clip, layout, mouse)
    // follows the logical display from here on.
    crate::gui::ui::set_screen_size(x + width, height);
    println!("[GRAPHICS] Manually mapped framebuffer at {:#X}", phys_addr);
    Ok(())
}

/// After S3: the adapter forgot its mode; set the head's again. The
/// picture comes back with the next full frame.
fn resume_display(dev: &pci::PciDevice) -> Result<(), alloc::string::String> {
    let location = alloc::format!("{:02x}:{:02x}.{}", dev.bus, dev.device, dev.function);
    let Some(fb) = HEADS.lock().iter().find(|h| h.location == location).map(|h| h.fb) else {
        return Err(alloc::string::String::from("no head for it"));
    };
    let regs = Dispi::for_device(dev).map_err(alloc::string::String::from)?;
    regs.write(DISPI_ENABLE, 0);
    regs.write(DISPI_XRES, fb.width as u16);
    regs.write(DISPI_YRES, fb.height as u16);
    regs.write(DISPI_BPP, 32);
    regs.write(DISPI_ENABLE, DISPI_ENABLED | DISPI_LFB_ENABLED);
    if regs.read(DISPI_XRES) as usize != fb.width || regs.read(DISPI_YRES) as usize != fb.height {
        return Err(alloc::format!("mode {}x{} not taken", fb.width, fb.height));
    }
    Ok(())
}

// -----| the firmware's framebuffer |-----

/// Make the framebuffer the firmware (UEFI GOP, or VBE on BIOS) set up the
/// display head, when no driver knows the adapter. The mode can't change: it
/// is whatever the firmware chose. Only 32-bit BGRX is drawn by the desktop;
/// anything else stays the boot console's.
pub fn bind_firmware_framebuffer() {
    use x86_64::structures::paging::Translate;
    let Some(fw) = crate::gfx::vga_buffer::firmware_framebuffer() else {
        crate::serial_println!("[GRAPHICS] no display driver and no firmware framebuffer");
        return;
    };
    if fw.bytes_per_pixel != 4 || fw.pixels != crate::gfx::vga_buffer::Pixels::Bgr {
        crate::serial_println!("[GRAPHICS] firmware framebuffer is {:?} at {} bytes/pixel: the desktop can't draw it",
            fw.pixels, fw.bytes_per_pixel);
        return;
    }
    let mapper = unsafe { crate::mm::memory::get_mapper() };
    let Some(phys) = mapper.translate_addr(VirtAddr::new(fw.virt)).map(|p| p.as_u64()) else {
        crate::serial_println!("[GRAPHICS] firmware framebuffer at {:#x} isn't mapped", fw.virt);
        return;
    };
    // Identity-mapped like every other head (the desktop and the crash
    // screen draw at `base_addr`), write-combining.
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut frames = crate::mm::memory::GlobalFrameAllocator;
    let size = (fw.byte_len as u64 + 4095) & !4095;
    if let Err(e) = map_direct_hw(phys, size, phys, &mut mapper, &mut frames) {
        crate::serial_println!("[GRAPHICS] firmware framebuffer at {:#x}: {}", phys, e);
        return;
    }
    crate::gfx::vga_buffer::stop_drawing();
    let fb = Framebuffer { base_addr: phys, width: fw.width, height: fw.height, stride: fw.stride };
    fb.clear(Color { r: 20, g: 20, b: 35 });
    let mut heads = HEADS.lock();
    *FRAMEBUFFER.lock() = Some(fb);
    heads.push(Head { fb, x: 0, vram_base: phys, vram_size: size as usize, location: alloc::string::String::from("firmware"), wddm: None, direct: fb });
    crate::gui::ui::set_screen_size(fw.width, fw.height);
    crate::serial_println!("[GRAPHICS] firmware framebuffer {}x{} stride {} at {:#x} (fixed mode)", fw.width, fw.height, fw.stride, phys);
}

/// After a wake that set the firmware framebuffer's mode again (the video
/// BIOS, sys::wakevga): the same framebuffer with `pitch` bytes a line. Says
/// what it did; the framebuffer is left alone if it moved or wouldn't fit.
pub fn firmware_mode_again(phys: u64, pitch: usize) -> alloc::string::String {
    use alloc::format;
    let mut heads = HEADS.lock();
    let Some(h) = heads.iter_mut().find(|h| h.wddm.is_none() && h.location == "firmware") else {
        return alloc::string::String::from("no firmware framebuffer head");
    };
    let stride = pitch / 4;
    if stride < h.fb.width {
        return format!("{} bytes a line is narrower than the desktop: left as it was", pitch);
    }
    let old = h.vram_base;
    if phys == old && stride == h.fb.stride {
        return format!("same {} bytes a line", pitch);
    }
    let bytes = (stride * h.fb.height * 4) as u64;
    if phys == old {
        if bytes as usize > h.vram_size {
            return format!("{} bytes a line doesn't fit the framebuffer: left as it was", pitch);
        }
    } else {
        // The video BIOS may put its framebuffer elsewhere in the card's
        // memory than the UEFI driver did (another BAR, even: NVIDIA's
        // legacy BIOS uses its second VRAM window): follow it if it's in a
        // memory BAR of the display device the old one is on.
        let inside = |b: &pci::Bar, a: u64, n: u64| a >= b.base && a + n <= b.base + b.size;
        let devices = pci::devices();
        let Some(card) = devices
            .iter()
            .filter(|d| d.class == 0x03)
            .find(|d| d.bars.iter().any(|b| b.is_mem() && b.base != 0 && inside(b, old, 1)))
        else {
            return format!("no display device's memory holds the old framebuffer at {:#x}: left as it was", old);
        };
        if !card.bars.iter().any(|b| b.is_mem() && b.base != 0 && inside(b, phys, bytes)) {
            let bars: alloc::vec::Vec<alloc::string::String> = card
                .bars
                .iter()
                .enumerate()
                .filter(|(_, b)| b.is_mem())
                .map(|(i, b)| format!("BAR{} {:#x}+{:#x}", i, b.base, b.size))
                .collect();
            return format!(
                "the mode's framebuffer at {:#x} isn't in the card's memory ({}): left as it was",
                phys,
                bars.join(", ")
            );
        }
        let size = (bytes + 4095) & !4095;
        let mut mapper = unsafe { crate::mm::memory::get_mapper() };
        let mut frames = crate::mm::memory::GlobalFrameAllocator;
        if let Err(e) = map_direct_hw(phys, size, phys, &mut mapper, &mut frames) {
            return format!("the mode's framebuffer at {:#x} can't be mapped: {}", phys, e);
        }
        h.vram_base = phys;
        h.vram_size = size as usize;
    }
    let (was_at, was) = (h.fb.base_addr, h.fb.stride);
    h.fb.stride = stride;
    h.direct.base_addr = phys;
    h.direct.stride = stride;
    if h.fb.base_addr == old {
        h.fb.base_addr = phys;
    }
    let fb_now = h.fb;
    if let Some(fb) = FRAMEBUFFER.lock().as_mut().filter(|fb| fb.base_addr == was_at) {
        *fb = fb_now;
    }
    format!("the desktop draws at {:#x}, {} pixels a line now (was {:#x}, {})", phys, stride, old, was)
}

/// After a wake that left the firmware framebuffer's card unset-up (no
/// VEILOS driver for it, and its video BIOS not run again): the desktop
/// draws into a copy in system memory from now on. The card's memory may
/// no longer answer, and a CPU writing to it can stall for good -- taking
/// the desktop, and the USB interrupts on the same CPU, with it. Says what
/// it did.
pub fn park_firmware_head() -> alloc::string::String {
    let mut heads = HEADS.lock();
    let Some(h) = heads.iter_mut().find(|h| h.wddm.is_none() && h.location == "firmware") else {
        return alloc::string::String::from("no firmware framebuffer head");
    };
    if h.fb.base_addr != h.direct.base_addr {
        return alloc::string::String::from("already drawn in system memory");
    }
    let dead = h.fb.base_addr;
    let copy = alloc::vec![0u32; h.fb.stride * h.fb.height];
    h.fb.base_addr = copy.leak().as_mut_ptr() as u64;
    let mut first = FRAMEBUFFER.lock();
    if first.is_some_and(|f| f.base_addr == dead) {
        *first = Some(h.fb);
    }
    alloc::format!("the card's framebuffer at {:#x} isn't drawn any more (its card wasn't set up again): the desktop draws in system memory", dead)
}

// -----| hardware security (DirectHW) |-----

pub fn map_direct_hw(
    phys_addr: u64,
    size: u64,
    virt_addr: u64,
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut impl x86_64::structures::paging::FrameAllocator<Size4KiB>,
) -> Result<(), &'static str> {
    if phys_addr < 0x100000 {
        return Err("Security Violation: Attempted to bridge protected device memory!");
    }

    let num_pages = (size + 4095) / 4096;
    for i in 0..num_pages {
        let page = Page::containing_address(VirtAddr::new(virt_addr + i * 4096));
        let frame = x86_64::structures::paging::PhysFrame::containing_address(
            x86_64::PhysAddr::new(phys_addr + i * 4096),
        );

        // PWT alone selects PAT entry 1 = write-combining (smp::init_pat).
        // This was UC (PCD|PWT): every pixel store was its own bus write.
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::WRITE_THROUGH;

        unsafe {
            // `.ignore()` skips the per-page `invlpg` — we do one full TLB
            // flush below after all pages are mapped, dropping latency from
            // 768 serialising stalls to a single `mov cr3` round-trip.
            mapper
                .map_to(page, frame, flags, frame_allocator)
                .map_err(|_| "Failed to map HW page")?
                .ignore();
        }
    }

    // One full TLB flush covers all the pages we just mapped.
    x86_64::instructions::tlb::flush_all();

    println!("[DirectHW] Successfully mapped hardware at {:#X} to user space.", phys_addr);
    Ok(())
}
