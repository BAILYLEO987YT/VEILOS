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
// display: the heads side by side, their tops lined up, left to right in the
// order Settings gives (/etc/display.cfg; else the order they bound), each
// in its own mode. The logical display is as wide as all of them and as
// tall as the tallest; below a shorter head is nothing (desktop::displays
// says where each is, and the pointer stays on them). One head is the main
// display: the taskbar, Start and the sign-in screen are on it.
// `ui::commit_dirty_rect` and the hardware cursor split their work over the
// heads; everything else draws into the one back buffer.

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
    /// Which of that driver's outputs (its VidPN source) shows it: 0 for
    /// the head it took over, others are heads it brought.
    pub source: usize,
    pub direct: Framebuffer,
    /// Its mode registers (Bochs DISPI), if its mode can be set.
    regs: Option<Dispi>,
    /// The largest mode the adapter takes.
    pub max: (usize, usize),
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
        "  head {}: {} {}x{} at x={} (VRAM {} MiB){}",
        i, h.location, h.fb.width, h.fb.height, h.x, h.vram_size >> 20,
        if i == main_index() { ", main" } else { "" }
    )).collect();
    out.push(alloc::format!("  logical display: {}x{}", crate::gui::ui::screen_w(), crate::gui::ui::screen_h()));
    out
}

// -----| heads Windows display drivers present (nt/dxgk) |-----

/// System-memory copies of heads a Windows driver presents: (adapter,
/// source, the copy's address, its stride in pixels). Kept apart from `HEADS` because
/// dxgk::present reads it while `HEADS` is locked.
static SHADOWS: Mutex<alloc::vec::Vec<(usize, usize, u64, usize)>> = Mutex::new(alloc::vec::Vec::new());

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
    SHADOWS.lock().push((adapter, 0, addr, fb.stride));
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
    let Some(head) = heads.iter_mut().find(|h| h.wddm == Some(adapter) && h.source == 0) else { return };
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

/// The system-memory copy adapter `adapter` presents `source` from:
/// (address, stride).
pub fn shadow_of(adapter: usize, source: usize) -> Option<(u64, usize)> {
    SHADOWS.lock().iter().find(|s| (s.0, s.1) == (adapter, source)).map(|s| (s.2, s.3))
}

/// Heads that Windows drivers bring (outputs past the first) or take away:
/// done by the GUI loop (`apply_pending`), like a change from Settings,
/// since the logical display's size changes with them.
enum HeadChange {
    Add(Head),
    RemoveOf(usize),
}

static HEAD_CHANGES: Mutex<alloc::vec::Vec<HeadChange>> = Mutex::new(alloc::vec::Vec::new());

/// Windows display adapter `adapter` shows `source` too, at `w`x`h`: a new
/// head, right of the others unless the settings say otherwise.
pub fn add_driver_head(adapter: usize, source: usize, w: usize, h: usize) {
    let first = HEADS.lock().iter().find(|h| h.wddm == Some(adapter)).map(|h| h.location.clone());
    // Named after the head the driver took over, so the settings know it.
    let location = alloc::format!("{}/{}", first.unwrap_or_else(|| alloc::format!("adapter{}", adapter)), source + 1);
    let addr = alloc::vec![0u32; w * h].leak().as_mut_ptr() as u64;
    let fb = Framebuffer { base_addr: addr, width: w, height: h, stride: w };
    SHADOWS.lock().push((adapter, source, addr, w));
    crate::serial_println!("[GRAPHICS] Windows display adapter {} brings a display: {} {}x{}", adapter, location, w, h);
    HEAD_CHANGES.lock().push(HeadChange::Add(Head {
        fb, x: 0, vram_base: addr, vram_size: w * h * 4, location, wddm: Some(adapter), source, direct: fb, regs: None, max: (w, h),
    }));
}

/// The adapter is stopping: the heads it brought go. (Their copies are left
/// allocated, as in `give_back`.)
pub fn remove_driver_heads(adapter: usize) {
    SHADOWS.lock().retain(|s| s.0 != adapter || s.1 == 0);
    HEAD_CHANGES.lock().push(HeadChange::RemoveOf(adapter));
}

/// Make the changes drivers asked for. True if a head came or went.
fn change_heads() -> bool {
    let changes = core::mem::take(&mut *HEAD_CHANGES.lock());
    let mut heads = HEADS.lock();
    let mut any = false;
    for c in changes {
        match c {
            HeadChange::Add(h) => {
                heads.push(h);
                any = true;
            }
            HeadChange::RemoveOf(a) => {
                let n = heads.len();
                heads.retain(|h| h.wddm != Some(a) || h.source == 0);
                any |= heads.len() != n;
            }
        }
    }
    any
}

/// The desktop changed part of `head` (head coordinates): if a Windows
/// driver presents it, present that part.
pub fn presented(head: &Head, x: usize, y: usize, w: usize, h: usize) {
    if let Some(a) = head.wddm {
        crate::nt::dxgk::present(a, head.source, x, y, w, h);
    } else {
        crate::gfx::fw_copy::present(head.fb.base_addr, x, y, w, h);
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
/// With ENABLE: XRES/YRES read back the largest mode the adapter takes.
const DISPI_GETCAPS: u16 = 0x02;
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

/// The display settings: each head's mode, their order, the main display.
const DISPLAY_CONFIG_PATH: &str = "/etc/display.cfg";

/// Whether `w`x`h` at 32 bpp is a mode a head with `vram` bytes and largest
/// mode `max` can show.
fn mode_fits(w: usize, h: usize, vram: usize, max: (usize, usize)) -> bool {
    (320..=4096).contains(&w) && (200..=2160).contains(&h) && w % 8 == 0
        && w * h * 4 <= vram && w <= max.0 && h <= max.1
}

/// The mode a head binds in: the settings' for it if it fits, else
/// 1024x768, else the largest offered mode that fits.
fn boot_mode(location: &str, vram: usize, max: (usize, usize)) -> (usize, usize) {
    let cfg = config();
    if let Some((w, h)) = cfg.mode_of(location) {
        if mode_fits(w, h, vram, max) {
            return (w, h);
        }
        crate::serial_println!("[GRAPHICS] {} asks for {}x{} on {}: out of range or too big for {} MiB VRAM; using default",
            DISPLAY_CONFIG_PATH, w, h, location, vram >> 20);
    }
    if mode_fits(DEFAULT_MODE.0, DEFAULT_MODE.1, vram, max) {
        return DEFAULT_MODE;
    }
    MODES.iter().rev().copied().find(|&(w, h)| mode_fits(w, h, vram, max)).unwrap_or((640, 480))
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

    // The largest mode it takes, then the mode: the display settings' for
    // this head (/etc/display.cfg) if it fits, else 1024x768, 32 bpp.
    regs.write(DISPI_ENABLE, DISPI_GETCAPS);
    let max = (regs.read(DISPI_XRES) as usize, regs.read(DISPI_YRES) as usize);
    regs.write(DISPI_ENABLE, 0);
    let max = if max.0 == 0 || max.1 == 0 { (4096, 2160) } else { max };
    let (want_w, want_h) = boot_mode(&location, bar0.size as usize, max);
    regs.write(DISPI_XRES, want_w as u16);
    regs.write(DISPI_YRES, want_h as u16);
    regs.write(DISPI_BPP, 32);
    regs.write(DISPI_ENABLE, DISPI_ENABLED | DISPI_LFB_ENABLED);

    // Use what the adapter actually set, and its line pitch (virtual width),
    // rather than assuming the request was honoured and stride == width.
    let width = regs.read(DISPI_XRES) as usize;
    let height = regs.read(DISPI_YRES) as usize;
    let stride = (regs.read(DISPI_VIRT_WIDTH) as usize).max(width);
    if width == 0 || height == 0 {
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
    heads.push(Head { fb, x: 0, vram_base: phys_addr as u64, vram_size, location, wddm: None, source: 0, direct: fb, regs: Some(regs), max });
    // Where it goes (the settings' order) and the logical display's size:
    // everything sized from the screen (back buffer, clip, layout, mouse)
    // follows it from here on.
    let (tw, th) = arrange(&mut heads, &config());
    drop(heads);
    crate::gui::ui::set_screen_size(tw, th);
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
/// is whatever the firmware chose. 32-bit BGRX is drawn on directly; other
/// formats the boot console draws go through a copy (fw_copy.rs).
pub fn bind_firmware_framebuffer() {
    use x86_64::structures::paging::Translate;
    let Some(fw) = crate::gfx::vga_buffer::firmware_framebuffer() else {
        crate::serial_println!("[GRAPHICS] no display driver and no firmware framebuffer");
        return;
    };
    if fw.bytes_per_pixel != 4 || fw.pixels != crate::gfx::vga_buffer::Pixels::Bgr {
        if fw.bytes_per_pixel == 2 {
            crate::serial_println!("[GRAPHICS] firmware framebuffer is {:?} at 2 bytes/pixel: the desktop can't draw it", fw.pixels);
            return;
        }
        crate::gfx::vga_buffer::stop_drawing();
        let fb = crate::gfx::fw_copy::attach(fw);
        let mut heads = HEADS.lock();
        heads.push(Head {
            fb, x: 0, vram_base: fb.base_addr, vram_size: fw.width * fw.height * 4, location: alloc::string::String::from("firmware (converted)"),
            wddm: None, source: 0, direct: fb, regs: None, max: (fw.width, fw.height),
        });
        let (tw, th) = arrange(&mut heads, &config());
        drop(heads);
        crate::gui::ui::set_screen_size(tw, th);
        crate::serial_println!("[GRAPHICS] firmware framebuffer {}x{}, {:?} at {} bytes/pixel: drawn through a copy (fixed mode)",
            fw.width, fw.height, fw.pixels, fw.bytes_per_pixel);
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
    heads.push(Head {
        fb, x: 0, vram_base: phys, vram_size: size as usize, location: alloc::string::String::from("firmware"),
        wddm: None, source: 0, direct: fb, regs: None, max: (fw.width, fw.height),
    });
    let (tw, th) = arrange(&mut heads, &config());
    drop(heads);
    crate::gui::ui::set_screen_size(tw, th);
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

// =====================================================================
// -----| display settings |-----
// =====================================================================
//
// Settings' Display page and DISPLAYS in a terminal: each head's mode, the
// order left to right and the main display, kept in /etc/display.cfg:
//
//   VDS1
//   mode 00:02.0=1280x720
//   mode 00:03.0=1024x768
//   order=00:03.0,00:02.0
//   main=00:02.0
//   scale=200
//
// The scale (DPI scaling) is in whole steps, 100%, 200% or 300%, for every
// display: the desktop is laid out in logical pixels (each display's pixels
// over the scale) and each logical pixel is shown as scale x scale of the
// display's, so everything is as big as on a display of the logical size,
// and as sharp (no blur from a fractional step). Without a `scale=` line
// it's chosen from the main display: 200% from 1600 pixels high (a 4K or
// a high-DPI laptop display), 300% from 3200. Windows programs see the
// logical size, as programs that don't declare DPI awareness do on Windows.
//
// Heads are named by where they are (their PCI location, "firmware" for
// the firmware's framebuffer). The file's old form, one line "WIDTHxHEIGHT",
// still reads (the mode of every head).
//
// A change asked for from Settings (`request`) is made by the GUI loop
// before it draws (`apply_pending`): new modes, the heads placed again, the
// back buffer made at the new size, the windows put back on the displays
// (desktop::displays_changed), Windows programs told (WM_DISPLAYCHANGE). As
// on Windows it's then kept only if the user says so within 15 s
// (`keep`); otherwise, or with `revert`, the settings before come back: a
// mode the screen can't show can't leave it dark.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

/// The modes offered: each one shown only where it fits the head.
pub const MODES: &[(usize, usize)] = &[
    (640, 480), (800, 600), (1024, 768), (1152, 864), (1280, 720), (1280, 800), (1280, 1024),
    (1360, 768), (1440, 900), (1600, 900), (1600, 1200), (1680, 1050), (1920, 1080),
    (1920, 1200), (2560, 1440), (2560, 1600),
];

/// How long a change waits to be kept.
const CONFIRM_MS: u64 = 15_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayConfig {
    /// Heads' modes by location ("*": every head, the file's old form).
    pub modes: Vec<(String, (usize, usize))>,
    /// Left to right, by location; heads not in it follow, as they bound.
    pub order: Vec<String>,
    /// The main display, by location (none: the first bound).
    pub main: Option<String>,
    /// The scale in percent (100, 200, 300); None: chosen from the main
    /// display (`auto_scale`).
    pub scale: Option<u32>,
}

impl DisplayConfig {
    fn mode_of(&self, location: &str) -> Option<(usize, usize)> {
        self.modes.iter().find(|(l, _)| l == location)
            .or_else(|| self.modes.iter().find(|(l, _)| l == "*"))
            .map(|m| m.1)
    }

    fn parse(text: &str) -> DisplayConfig {
        let mut cfg = DisplayConfig::default();
        let parse_mode = |v: &str| -> Option<(usize, usize)> {
            let (w, h) = v.trim().split_once(|c| c == 'x' || c == 'X')?;
            Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
        };
        let mut lines = text.lines();
        match lines.next().map(str::trim) {
            Some("VDS1") => {}
            Some(old) => {
                // "WIDTHxHEIGHT": the mode of every head.
                if let Some(m) = parse_mode(old) {
                    cfg.modes.push((String::from("*"), m));
                }
                return cfg;
            }
            None => return cfg,
        }
        for line in lines {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("mode ") {
                if let Some((loc, m)) = rest.split_once('=') {
                    if let Some(m) = parse_mode(m) {
                        cfg.modes.push((String::from(loc.trim()), m));
                    }
                }
            } else if let Some(v) = line.strip_prefix("order=") {
                cfg.order = v.split(',').map(|l| String::from(l.trim())).filter(|l| !l.is_empty()).collect();
            } else if let Some(v) = line.strip_prefix("main=") {
                let v = v.trim();
                cfg.main = (!v.is_empty()).then(|| String::from(v));
            } else if let Some(v) = line.strip_prefix("scale=") {
                cfg.scale = v.trim().parse::<u32>().ok().filter(|p| SCALES.contains(p));
            }
        }
        cfg
    }

    fn text(&self) -> String {
        let mut t = String::from("VDS1\n");
        for (l, (w, h)) in &self.modes {
            t.push_str(&alloc::format!("mode {}={}x{}\n", l, w, h));
        }
        if !self.order.is_empty() {
            t.push_str(&alloc::format!("order={}\n", self.order.join(",")));
        }
        if let Some(m) = &self.main {
            t.push_str(&alloc::format!("main={}\n", m));
        }
        if let Some(sc) = self.scale {
            t.push_str(&alloc::format!("scale={}\n", sc));
        }
        t
    }
}

/// The settings as read (once, when the first head binds: the root volume
/// is mounted by then) or as last applied.
static CONFIG: Mutex<Option<DisplayConfig>> = Mutex::new(None);

fn config() -> DisplayConfig {
    // Safe mode: the firmware's mode, as it is.
    if crate::sys::recovery::safe_mode() {
        return DisplayConfig::default();
    }
    let mut g = CONFIG.lock();
    if g.is_none() {
        let cfg = crate::fs::vfs::VFS.read_file(DISPLAY_CONFIG_PATH).ok()
            .and_then(|b| String::from_utf8(b).ok())
            .map(|t| DisplayConfig::parse(&t))
            .unwrap_or_default();
        *g = Some(cfg);
    }
    g.clone().unwrap_or_default()
}

/// The main display's index in HEADS.
static MAIN: AtomicUsize = AtomicUsize::new(0);

/// The scales offered, in percent.
pub const SCALES: &[u32] = &[100, 200, 300];
/// The scale in use: logical pixel to display pixels, each way (1..=3).
static SCALE: AtomicUsize = AtomicUsize::new(1);
/// The scale asked for (percent; 0: automatic).
static SCALE_ASKED: AtomicUsize = AtomicUsize::new(0);

/// The scale in use (1: 100%). Atomics only: the mouse interrupt reads it.
pub fn scale() -> usize {
    SCALE.load(Ordering::Relaxed).max(1)
}

/// A display's size in logical pixels: its own over the scale.
pub fn logical_size(h: &Head) -> (usize, usize) {
    let s = scale();
    (h.fb.width / s, h.fb.height / s)
}

/// The scale chosen for a display `height` pixels high: 200% from 1600 (a
/// 4K or high-DPI laptop display), 300% from 3200.
fn auto_scale(height: usize) -> usize {
    match height {
        0..=1599 => 1,
        1600..=3199 => 2,
        _ => 3,
    }
}

/// The scale: asked for, or chosen (`auto`); (percent, automatic, the one
/// chosen for the main display, the most it holds).
pub fn scale_info() -> (u32, bool, u32, u32) {
    let heads = HEADS.lock();
    let h = heads.get(main_index()).map_or(768, |h| h.fb.height);
    (scale() as u32 * 100, SCALE_ASKED.load(Ordering::Relaxed) == 0, auto_scale(h) as u32 * 100, (h / 480).clamp(1, 3) as u32 * 100)
}
/// Bumped at each change made (Settings' labels read the heads again).
static GENERATION: AtomicUsize = AtomicUsize::new(0);

pub fn generation() -> usize {
    GENERATION.load(Ordering::Relaxed)
}

pub fn main_index() -> usize {
    MAIN.load(Ordering::Relaxed)
}

/// Place the heads left to right in `cfg`'s order (the rest as they bound)
/// and choose the main one. The logical display's size.
fn arrange(heads: &mut [Head], cfg: &DisplayConfig) -> (usize, usize) {
    let mut idx: Vec<usize> = (0..heads.len()).collect();
    idx.sort_by_key(|&i| cfg.order.iter().position(|l| *l == heads[i].location).unwrap_or(cfg.order.len() + i));
    let main = cfg.main.as_ref().and_then(|m| heads.iter().position(|h| h.location == *m)).unwrap_or(0);
    MAIN.store(main, Ordering::Relaxed);
    // The scale: asked for, or chosen from the main display; never so big
    // the main display is under 480 logical pixels high.
    let main_h = heads.get(main).map_or(768, |h| h.fb.height);
    let asked = cfg.scale.map(|p| (p / 100) as usize);
    let s = asked.unwrap_or_else(|| auto_scale(main_h)).clamp(1, (main_h / 480).clamp(1, 3));
    SCALE.store(s, Ordering::Relaxed);
    SCALE_ASKED.store(cfg.scale.unwrap_or(0) as usize, Ordering::Relaxed);
    let mut x = 0;
    for &i in &idx {
        heads[i].x = x;
        x += heads[i].fb.width / s;
    }
    // The boot console's and the crash screen's: the main display.
    if let Some(h) = heads.get(main) {
        *FRAMEBUFFER.lock() = Some(h.fb);
    }
    let h = heads.iter().map(|h| h.fb.height / s).max().unwrap_or(0);
    (x, h)
}

/// A head as Settings shows it.
pub struct HeadInfo {
    pub index: usize,
    pub location: String,
    pub width: usize,
    pub height: usize,
    pub x: usize,
    pub main: bool,
    /// Why its mode can't be changed, if it can't.
    pub fixed: Option<&'static str>,
    /// The modes it can show (its own at least).
    pub modes: Vec<(usize, usize)>,
}

fn fixed_reason(h: &Head) -> Option<&'static str> {
    if h.wddm.is_some() {
        Some("a Windows display driver runs it")
    } else if h.regs.is_none() {
        Some("the firmware set its mode")
    } else {
        None
    }
}

/// The heads, left to right.
pub fn heads_info() -> Vec<HeadInfo> {
    let heads = HEADS.lock();
    let main = main_index();
    let mut out: Vec<HeadInfo> = heads.iter().enumerate().map(|(i, h)| {
        let fixed = fixed_reason(h);
        let mut modes: Vec<(usize, usize)> = if fixed.is_some() {
            Vec::new()
        } else {
            MODES.iter().copied().filter(|&(w, hh)| mode_fits(w, hh, h.vram_size, h.max)).collect()
        };
        if !modes.contains(&(h.fb.width, h.fb.height)) {
            modes.push((h.fb.width, h.fb.height));
            modes.sort();
        }
        HeadInfo { index: i, location: h.location.clone(), width: h.fb.width, height: h.fb.height, x: h.x, main: i == main, fixed, modes }
    }).collect();
    out.sort_by_key(|h| h.x);
    out
}

/// The settings as the heads are now.
pub fn current() -> DisplayConfig {
    let heads = HEADS.lock();
    let mut by_x: Vec<&Head> = heads.iter().collect();
    by_x.sort_by_key(|h| h.x);
    DisplayConfig {
        modes: heads.iter().filter(|h| h.regs.is_some()).map(|h| (h.location.clone(), (h.fb.width, h.fb.height))).collect(),
        order: by_x.iter().map(|h| h.location.clone()).collect(),
        main: heads.get(main_index()).map(|h| h.location.clone()),
        scale: match SCALE_ASKED.load(Ordering::Relaxed) {
            0 => None,
            p => Some(p as u32),
        },
    }
}

/// Settings' Scale: the next (or previous) of automatic, 100%, 200%, 300%,
/// as far as the main display holds.
pub fn step_scale(d: i64) -> Result<(), &'static str> {
    let (_, _, _, max) = scale_info();
    let mut cfg = current();
    // 0 stands for automatic.
    let choices: Vec<u32> = core::iter::once(0).chain(SCALES.iter().copied().filter(|p| *p <= max)).collect();
    let now = cfg.scale.unwrap_or(0);
    let at = choices.iter().position(|c| *c == now).unwrap_or(0) as i64;
    let to = (at + d).clamp(0, choices.len() as i64 - 1) as usize;
    if to as i64 == at {
        return Err(if d < 0 { "that's the first choice" } else { "that's the biggest this display holds" });
    }
    cfg.scale = (choices[to] != 0).then_some(choices[to]);
    request(cfg)
}

/// DISPLAYS SCALE: `pct` (100, 200, 300), or None for automatic.
pub fn set_scale(pct: Option<u32>) -> Result<(), &'static str> {
    let (_, _, _, max) = scale_info();
    if let Some(p) = pct {
        if !SCALES.contains(&p) {
            return Err("the scale is AUTO, 100, 200 or 300");
        }
        if p > max {
            return Err("the main display is too small for that scale");
        }
    }
    let mut cfg = current();
    cfg.scale = pct;
    request(cfg)
}

/// A change for the GUI loop to make, and whether to ask to keep it.
static PENDING: Mutex<Option<(DisplayConfig, bool)>> = Mutex::new(None);
/// A change made and not kept yet: the settings before, and when they come
/// back.
static CONFIRM: Mutex<Option<(DisplayConfig, u64)>> = Mutex::new(None);

/// Change the displays to `cfg` (Settings, DISPLAYS): checked now, made by
/// the GUI loop before it next draws, then kept only if `keep` is called in
/// 15 s.
pub fn request(cfg: DisplayConfig) -> Result<(), &'static str> {
    if CONFIRM.lock().is_some() {
        return Err("keep or undo the last change first");
    }
    {
        let heads = HEADS.lock();
        for h in heads.iter() {
            let Some((w, hh)) = cfg.mode_of(&h.location) else { continue };
            if (w, hh) == (h.fb.width, h.fb.height) {
                continue;
            }
            if fixed_reason(h).is_some() {
                return Err("that display's mode can't be changed");
            }
            if !mode_fits(w, hh, h.vram_size, h.max) {
                return Err("that display can't show that mode");
            }
        }
    }
    *PENDING.lock() = Some((cfg, true));
    Ok(())
}

/// Seconds until an unkept change is undone (Settings' question), if one is
/// waiting.
pub fn confirm_left(now_ms: u64) -> Option<u64> {
    CONFIRM.lock().as_ref().map(|(_, at)| at.saturating_sub(now_ms).div_ceil(1000))
}

/// Keep the change: it's saved (/etc/display.cfg) and used from now on.
pub fn keep() -> Result<(), &'static str> {
    if CONFIRM.lock().take().is_none() {
        return Err("there's no change to keep");
    }
    let cfg = current();
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    if crate::fs::vfs::VFS.write_file(DISPLAY_CONFIG_PATH, cfg.text().as_bytes()).is_err() {
        return Err("kept for now, but /etc can't be written");
    }
    let what: Vec<String> = heads_info().iter().map(|h| alloc::format!("{}x{}{}", h.width, h.height, if h.main { " (main)" } else { "" })).collect();
    crate::security::access::seclog(&alloc::format!("set the displays to {}", what.join(", ")));
    Ok(())
}

/// The heads left to right as settings, with `f` changing them, asked for
/// (Settings' buttons, DISPLAYS). `pos` is a head's place, 1 the left.
pub fn change(pos: usize, f: impl FnOnce(&mut DisplayConfig, &HeadInfo, &[HeadInfo]) -> Result<(), &'static str>) -> Result<(), &'static str> {
    let heads = heads_info();
    let h = heads.get(pos.wrapping_sub(1)).ok_or("there's no such display")?;
    let mut cfg = current();
    f(&mut cfg, h, &heads)?;
    request(cfg)
}

/// A head's next or previous mode.
pub fn step_mode(pos: usize, d: i64) -> Result<(), &'static str> {
    change(pos, |cfg, h, _| {
        if let Some(why) = h.fixed {
            return Err(why);
        }
        let at = h.modes.iter().position(|&m| m == (h.width, h.height)).unwrap_or(0) as i64;
        let to = (at + d).clamp(0, h.modes.len() as i64 - 1) as usize;
        if to as i64 == at {
            return Err(if d < 0 { "that's its smallest mode" } else { "that's its largest mode" });
        }
        set_mode_of(cfg, &h.location, h.modes[to]);
        Ok(())
    })
}

/// A head's mode, by width and height.
pub fn set_mode_to(pos: usize, mode: (usize, usize)) -> Result<(), &'static str> {
    change(pos, |cfg, h, _| {
        if let Some(why) = h.fixed {
            return Err(why);
        }
        if !h.modes.contains(&mode) {
            return Err("that display can't show that mode");
        }
        set_mode_of(cfg, &h.location, mode);
        Ok(())
    })
}

fn set_mode_of(cfg: &mut DisplayConfig, location: &str, mode: (usize, usize)) {
    cfg.modes.retain(|(l, _)| l != location);
    cfg.modes.push((String::from(location), mode));
}

/// A head becomes the main display.
pub fn make_main(pos: usize) -> Result<(), &'static str> {
    change(pos, |cfg, h, _| {
        if h.main {
            return Err("it's the main display already");
        }
        cfg.main = Some(h.location.clone());
        Ok(())
    })
}

/// A head moves left (-1) or right (1) of its neighbour.
pub fn move_head(pos: usize, d: i64) -> Result<(), &'static str> {
    change(pos, |cfg, _, heads| {
        let i = pos - 1;
        let j = i as i64 + d;
        if j < 0 || j as usize >= heads.len() {
            return Err("it's at that end already");
        }
        cfg.order = heads.iter().map(|h| h.location.clone()).collect();
        cfg.order.swap(i, j as usize);
        Ok(())
    })
}

/// Undo the change now: the settings before come back.
pub fn revert() {
    if let Some((before, _)) = CONFIRM.lock().take() {
        *PENDING.lock() = Some((before, false));
    }
}

/// From the GUI loop, before it draws: make a change asked for, and undo
/// one not kept in time. True if the displays changed.
pub fn apply_pending(now_ms: u64) -> bool {
    // A driver's display came or went: the heads placed again, as the
    // settings in use have them.
    let moved = change_heads();
    if moved {
        let _ = apply(&config());
    }
    let expired = CONFIRM.lock().as_ref().is_some_and(|(_, at)| now_ms >= *at);
    if expired {
        crate::serial_println!("[GRAPHICS] display change not kept: undoing it");
        revert();
    }
    let Some((cfg, ask)) = PENDING.lock().take() else { return moved };
    let before = current();
    match apply(&cfg) {
        Ok(()) => {
            *CONFIG.lock() = Some(cfg);
            if ask {
                *CONFIRM.lock() = Some((before, now_ms + CONFIRM_MS));
            }
            true
        }
        Err(e) => {
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Display", e);
            // Whatever was set before the failure: as it was.
            let _ = apply(&before);
            true
        }
    }
}

/// Set one head's mode (its registers, its framebuffer's size).
fn set_mode(h: &mut Head, w: usize, hh: usize) -> Result<(), &'static str> {
    let regs = h.regs.ok_or("that display's mode can't be changed")?;
    if !crate::gfx::gpu_driver::resize_scanout(h.vram_base, w * hh * 4) {
        return Err("the display's memory is in use by the GPU: not enough room for that mode");
    }
    regs.write(DISPI_ENABLE, 0);
    regs.write(DISPI_XRES, w as u16);
    regs.write(DISPI_YRES, hh as u16);
    regs.write(DISPI_BPP, 32);
    regs.write(DISPI_ENABLE, DISPI_ENABLED | DISPI_LFB_ENABLED);
    let (gw, gh) = (regs.read(DISPI_XRES) as usize, regs.read(DISPI_YRES) as usize);
    let stride = (regs.read(DISPI_VIRT_WIDTH) as usize).max(gw);
    if (gw, gh) != (w, hh) || stride * gh * 4 > h.vram_size {
        // Back to what it showed.
        regs.write(DISPI_ENABLE, 0);
        regs.write(DISPI_XRES, h.fb.width as u16);
        regs.write(DISPI_YRES, h.fb.height as u16);
        regs.write(DISPI_BPP, 32);
        regs.write(DISPI_ENABLE, DISPI_ENABLED | DISPI_LFB_ENABLED);
        let _ = crate::gfx::gpu_driver::resize_scanout(h.vram_base, h.fb.stride * h.fb.height * 4);
        return Err("the display didn't take that mode");
    }
    if stride != w {
        let _ = crate::gfx::gpu_driver::resize_scanout(h.vram_base, stride * gh * 4);
    }
    h.fb.width = gw;
    h.fb.height = gh;
    h.fb.stride = stride;
    h.direct = h.fb;
    h.fb.clear(Color { r: 20, g: 20, b: 35 });
    crate::serial_println!("[GRAPHICS] {} mode {}x{} stride {}", h.location, gw, gh, stride);
    Ok(())
}

fn apply(cfg: &DisplayConfig) -> Result<(), &'static str> {
    let mut result = Ok(());
    let old_scale = scale() as i32;
    let (tw, th) = {
        let mut heads = HEADS.lock();
        for h in heads.iter_mut() {
            let Some((w, hh)) = cfg.mode_of(&h.location) else { continue };
            if (w, hh) != (h.fb.width, h.fb.height) {
                if let Err(e) = set_mode(h, w, hh) {
                    result = Err(e);
                    break;
                }
            }
        }
        arrange(&mut heads, cfg)
    };
    // A new scale: the pointer stays over the same place on the display.
    let new_scale = scale() as i32;
    if new_scale != old_scale {
        let mut m = crate::task::mouse::MOUSE_STATE.lock();
        m.x = m.x * old_scale / new_scale;
        m.y = m.y * old_scale / new_scale;
    }
    // The back buffer at the new size, everything drawn again, windows put
    // back on the displays, Windows programs told.
    crate::gui::ui::set_screen_size(tw, th);
    crate::gui::ui::init_back_buffer();
    crate::gui::desktop::displays_changed();
    GENERATION.fetch_add(1, Ordering::Relaxed);
    // In logical pixels, as programs see the screen (GetSystemMetrics).
    let sc = scale();
    let main = heads_info().into_iter().find(|h| h.main).map_or((tw, th), |h| (h.width / sc, h.height / sc));
    crate::nt::user::display_changed(main.0 as u32, main.1 as u32);
    result
}
