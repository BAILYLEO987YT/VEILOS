// -----| A laptop's own screen back after S3: Intel graphics |-----
//
// In S3 the graphics part of the processor loses power. After a UEFI boot
// it has no video BIOS to run again (sys/wakevga.rs), and the firmware
// doesn't set it up on wake, so a laptop's screen stayed dark. For the
// "generation 9" graphics (6th to 10th generation Core: HD 510 to UHD 630)
// and a panel on the eDP port, VEILOS does it: `save` notes what the firmware
// set at boot, while it still shows a picture, and `restore` goes through
// the documented start-up with those values:
//
//   1. power well 1, the display clock and its PLL, the display buffer;
//   2. the panel's power, by the chipset's own sequencer;
//   3. the port's clock and power, and DisplayPort link training over AUX;
//   4. the pipe's timings, the plane and its page table entries, then on;
//   5. the backlight.
//
// Nothing here draws or speeds anything up: the picture is still the
// firmware's framebuffer, in the same place. The order and the registers
// are from Intel's Programmer's Reference Manual for Kaby Lake, volumes 2c
// and 12. Every wait has an end; if a step fails the desktop carries on
// with the screen dark, and the log says where it stopped.

use alloc::{format, string::String, vec::Vec};

use crate::arch::time::{delay_ms, spin_until};

// North display (in the processor).
const FUSE_STATUS: u32 = 0x42000;
const PWR_WELL: u32 = 0x45404; // the driver's; 0x45400 is the firmware's
const PWR_WELL_FIRMWARE: u32 = 0x45400;
const DBUF_CTL: u32 = 0x45008;
const DC_STATE_EN: u32 = 0x45504;
const CDCLK_CTL: u32 = 0x46000;
const LCPLL1_CTL: u32 = 0x46010;
/// Enable registers of DPLL0 to DPLL3.
const PLL_ENABLE: [u32; 4] = [LCPLL1_CTL, 0x46014, 0x46040, 0x46060];
const RESET_WARN: u32 = 0x46408;
const DPLL_CTRL1: u32 = 0x6C058;
const DPLL_CTRL2: u32 = 0x6C05C;
const DPLL_STATUS: u32 = 0x6C060;
const BALANCE_LEG: u32 = 0x6C00C;
const VGA_CONTROL: u32 = 0x41000;
/// The power controller's mailbox.
const MAILBOX: u32 = 0x138124;
const MAILBOX_DATA0: u32 = 0x138128;
const MAILBOX_DATA1: u32 = 0x13812C;

// DDI A, the eDP port.
const DDI_BUF_CTL: u32 = 0x64000;
const AUX_CTL: u32 = 0x64010;
const AUX_DATA: u32 = 0x64014;
const DP_TP_CTL: u32 = 0x64040;
const DDI_BUF_TRANS: u32 = 0x64E00;

// The eDP transcoder and pipe A.
const TRANS_FUNC: u32 = 0x6F400;
const TRANS_CONF: u32 = 0x7F008;
const SCANLINE: u32 = 0x70000;
const PLANES: [u32; 3] = [0x70180, 0x70280, 0x70380];
const PLANE_SURF: u32 = 0x1C;

// South display (in the chipset).
const PP_STATUS: u32 = 0xC7200;
const PP_CONTROL: u32 = 0xC7204;
const PP_ON_DELAYS: u32 = 0xC7208;
const PP_OFF_DELAYS: u32 = 0xC720C;
const PP_DIVISOR: u32 = 0xC7210;
const PWM_CONTROL: u32 = 0xC8250;
const PWM_PERIOD: u32 = 0xC8254;
const PWM_DUTY: u32 = 0xC8258;

/// The graphics address space's page table, in the same BAR.
const PAGE_TABLE: u64 = 0x80_0000;
const PAGE_TABLE_FLUSH: u32 = 0x101008;

const ON: u32 = 1 << 31;

/// Put back as they were, before anything is turned on: work-arounds and
/// clock gating the firmware chose, and the chipset's reference clock.
const EARLY: &[u32] = &[
    0x42080, 0x42090, 0x42094, 0x420B0, 0x420CC, 0x46430, 0x46520, 0x46530, 0xC2000, 0xC2004, 0xC2020, 0xC6204,
];

/// The eDP transcoder's timings and link ratios (the link N value last: it
/// is what makes the four take effect), then pipe A's own settings.
const PIPE: &[u32] = &[
    0x6F000, 0x6F004, 0x6F008, 0x6F00C, 0x6F010, 0x6F014, 0x6F028, 0x6F02C, 0x6F030, 0x6F034, 0x6F040, 0x6F044, 0x6F410,
    0x6001C, 0x70030, 0x70034, 0x4A480, 0x45000, 0x45004, 0x45270,
    // Colour conversion.
    0x49010, 0x49014, 0x49018, 0x4901C, 0x49020, 0x49024, 0x49028, 0x49030, 0x49034, 0x49038, 0x49040, 0x49044, 0x49048,
    // Two scalers: gate, control, position, phases, and the size, which arms.
    0x68160, 0x68180, 0x68170, 0x68188, 0x68194, 0x68174, 0x68260, 0x68280, 0x68270, 0x68288, 0x68294, 0x68274,
];
const PALETTE: u32 = 0x4A000;

/// Each plane's registers but control and surface, from its control's
/// address: stride, position, size, colour key, offset; watermarks and its
/// share of the display buffer.
const PLANE: &[u32] = &[
    0x08, 0x0C, 0x10, 0x14, 0x18, 0x20, 0x24, 0xC0, 0xC4, 0xC8, 0xCC, 0xD0, 0xD4, 0xD8, 0xDC, 0xE8, 0xF8, 0xFC,
];
/// The cursor's watermarks and share (it stays off).
const CURSOR: &[u32] = &[0x70140, 0x70144, 0x70148, 0x7014C, 0x70150, 0x70154, 0x70158, 0x7015C, 0x70168, 0x7017C];

struct Plane {
    control: u32,
    surface: u32,
    rest: Vec<u32>,
}

/// What the panel was told, to tell it again.
#[derive(Clone, Copy, Debug)]
struct Sink {
    /// DPCD 0x100 (rate; 0: chosen by index), 0x101, 0x107, 0x10A, 0x115.
    rate: u8,
    lanes: u8,
    spread: u8,
    edp: u8,
    rate_index: u8,
}

struct Saved {
    base: u64,
    early: Vec<u32>,
    pipe: Vec<u32>,
    palette: Vec<u32>,
    cursor: Vec<u32>,
    planes: Vec<Plane>,
    cdclk: u32,
    dpll_ctrl1: u32,
    dpll_ctrl2: u32,
    /// DPLL1-3's frequency registers.
    dpll_config: Vec<u32>,
    dbuf: u32,
    power_well2: bool,
    balance_leg: u32,
    buffers: Vec<u32>,
    ddi: u32,
    transport: u32,
    aux_sync: u32,
    func: u32,
    conf: u32,
    pp: [u32; 4],
    pwm: [u32; 3],
    sink: Option<Sink>,
    /// First page table entry of the picture, and them all.
    first_page: u64,
    pages: Vec<u64>,
}

static SAVED: spin::Mutex<Option<Saved>> = spin::Mutex::new(None);

/// The graphics' registers, and only those.
#[derive(Clone, Copy)]
struct Regs(u64);

impl Regs {
    fn r(self, at: u32) -> u32 {
        // SAFETY: inside BAR 0, which `card` found mapped.
        unsafe { core::ptr::read_volatile((self.0 + at as u64) as *const u32) }
    }
    fn w(self, at: u32, v: u32) {
        // SAFETY: as `r`.
        unsafe { core::ptr::write_volatile((self.0 + at as u64) as *mut u32, v) }
    }
    fn wait(self, at: u32, mask: u32, want: u32, us: u64) -> bool {
        spin_until(us, || self.r(at) & mask == want)
    }
}

fn wait_us(us: u64) {
    spin_until(us, || false);
}

/// The processor's graphics, if of this generation: its registers, mapped.
fn card() -> Result<Regs, String> {
    let gpu = crate::hal::pci::find(|d| d.vendor_id == 0x8086 && d.class == 3 && d.bus == 0 && d.device == 2)
        .into_iter()
        .next()
        .ok_or("no Intel graphics")?;
    if !matches!(gpu.device_id >> 8, 0x19 | 0x59 | 0x3E | 0x87 | 0x9B) {
        return Err(format!("Intel graphics {:04x} aren't a kind VEILOS can start", gpu.device_id));
    }
    let a = gpu.address();
    let low = a.read_u32(0x10);
    if low & 1 != 0 || a.read_u16(4) & 2 == 0 {
        return Err(String::from("the graphics' registers aren't on"));
    }
    let bar = (low & !0xF) as u64 | if low & 6 == 4 { (a.read_u32(0x14) as u64) << 32 } else { 0 };
    let base = crate::mm::memory::get_phys_mem_offset().as_u64() + bar;
    // The display's registers, the mailbox and the page table (8 MiB).
    let mapped = |off: u64| crate::mm::memory::is_mapped(base + off);
    if bar == 0 || ![0, 0x42000, 0x64000, 0xC7200, 0x138000, PAGE_TABLE, PAGE_TABLE * 2 - 8].iter().all(|&o| mapped(o)) {
        return Err(format!("the graphics' registers at {:#x} aren't all mapped", bar));
    }
    Ok(Regs(base))
}

/// Does it show the picture on a panel of its own, through pipe A?
fn on_panel(g: Regs) -> Result<(), String> {
    let (func, conf, ddi) = (g.r(TRANS_FUNC), g.r(TRANS_CONF), g.r(DDI_BUF_CTL));
    if func == u32::MAX || func & ON == 0 || conf & ON == 0 || ddi & ON == 0 {
        return Err(format!("the picture isn't on the laptop's own panel (transcoder {:#x}, {:#x}, port {:#x})", func, conf, ddi));
    }
    if (func >> 12) & 7 != 0 {
        return Err(format!("the panel isn't on the first pipe (transcoder {:#x})", func));
    }
    if g.r(PLANES[0]) & ON == 0 {
        return Err(String::from("the panel's picture isn't on the first plane"));
    }
    Ok(())
}

/// Can `restore` bring this PC's screen back? Reads only.
pub fn supported() -> Result<(), String> {
    if SAVED.lock().is_some() {
        return Ok(());
    }
    on_panel(card()?)
}

/// For CPU WHY: how long the panel's picture may do without memory, which is
/// off in the processor's deeper sleeps. Each "watermark" level is a longer
/// wait, and level 0 only the shortest. Reads only.
pub fn memory_waits() -> Option<String> {
    let g = card().ok()?;
    on_panel(g).ok()?;
    let on: Vec<String> = (0..8).filter(|&l| g.r(PLANE_WM + 4 * l) & ON != 0).map(|l| format!("{}", l)).collect();
    Some(format!("Screen: it may wait for memory at levels {} of 0 to 7", if on.is_empty() { String::from("none") } else { on.join(", ") }))
}

/// The first plane's watermarks (8 levels) and share of the display's buffer.
const PLANE_WM: u32 = 0x70240;
const PLANE_BUFFER: u32 = 0x7027C;
const LINE_TIME: u32 = 0x45270;
/// The buffer's blocks but the 32 at the end, which are the pointer's.
const WHOLE_BUFFER: u32 = 860;
/// Pipe A's events: which are noted (0: noted), and those that were.
const PIPE_EVENTS_OFF: u32 = 0x44404;
const PIPE_EVENTS: u32 = 0x44408;
/// The picture ran out of data (a "FIFO underrun").
const RAN_OUT: u32 = 1 << 31;

/// For CPU WHY: the panel's picture allowed longer waits for memory for a
/// while, worked out as Linux does (watermarks.rs). `end` puts back what the
/// firmware set.
pub struct LongerWaits {
    g: Regs,
    levels: [u32; 7],
    buffer: u32,
    line_time: u32,
    events_off: u32,
}

/// None: it isn't a laptop's panel on such graphics. Else what was set, or
/// why nothing was.
pub fn longer_waits() -> Option<Result<(LongerWaits, String), String>> {
    let g = card().ok()?;
    on_panel(g).ok()?;
    Some(set_longer_waits(g))
}

fn set_longer_waits(g: Regs) -> Result<(LongerWaits, String), String> {
    use super::watermarks::{levels, waits, Picture};
    let control = g.r(PLANES[0]);
    // 32 bits a pixel, not compressed, not on its side, no tiles or X tiles.
    let tiles = control >> 10 & 7;
    if control >> 24 & 0xF != 4 || control & (1 << 15 | 1) != 0 || tiles > 1 {
        return Err(format!("the picture is of a kind that isn't worked out ({:#x})", control));
    }
    let two = |at: u32| (g.r(at) & 0xFFFF, g.r(at) >> 16);
    let (shown, line) = two(0x6F000);
    let (rows, all_rows) = two(0x6F00C);
    let (height, width) = (g.r(PLANES[0] + 0x10) >> 16 & 0xFFF, g.r(PLANES[0] + 0x10) & 0x1FFF);
    if width > shown || height > rows || line <= shown || all_rows <= rows {
        return Err(format!("the picture is made smaller for the panel ({} x {} on {} x {})", width + 1, height + 1, shown + 1, rows + 1));
    }
    // Pixels: the link's rate (kHz of symbols), times M / N.
    let pll = g.r(DPLL_CTRL2) >> 1 & 3;
    let link: u64 = match g.r(DPLL_CTRL1) >> (6 * pll + 1) & 7 {
        0 => 540_000,
        1 => 270_000,
        2 => 162_000,
        3 => 324_000,
        4 => 216_000,
        5 => 432_000,
        r => return Err(format!("the panel's link rate isn't known ({})", r)),
    };
    let (m, n) = (g.r(0x6F040) & 0xFF_FFFF, g.r(0x6F044) & 0xFF_FFFF);
    let pixels = if n == 0 { 0 } else { link * m as u64 / n as u64 };
    if !(20_000..=1_200_000).contains(&pixels) {
        return Err(format!("the panel's pixel rate isn't plausible ({} kHz)", pixels));
    }
    let picture = Picture {
        pixels: pixels as u32,
        line: line + 1,
        blank_lines: all_rows - rows,
        width: width + 1,
        bytes_per_pixel: 4,
        tiled: tiles == 1,
    };

    let mut answers = [0; 2];
    for (i, a) in answers.iter_mut().enumerate() {
        // The low byte is then the error.
        if !mailbox(g, MEMORY_WAITS_COMMAND, i as u32) || g.r(MAILBOX) & 0xFF != 0 {
            return Err(format!("the power controller doesn't say how long memory takes ({:#x})", g.r(MAILBOX)));
        }
        *a = g.r(MAILBOX_DATA0);
    }
    let waits = waits(answers);
    // 7th generation and later, with the display's own memory priority on.
    let gen6 = crate::hal::pci::find(|d| d.vendor_id == 0x8086 && d.class == 3 && d.bus == 0 && d.device == 2).iter().any(|d| d.device_id >> 8 == 0x19);
    let more = if !gen6 && g.r(0x45004) & 1 << 3 != 0 { 4 } else { 0 };

    let was = LongerWaits {
        g,
        levels: core::array::from_fn(|i| g.r(PLANE_WM + 4 + 4 * i as u32)),
        buffer: g.r(PLANE_BUFFER),
        line_time: g.r(LINE_TIME),
        events_off: g.r(PIPE_EVENTS_OFF),
    };
    let (first, last) = (was.buffer & 0x7FF, was.buffer >> 16 & 0x7FF);
    let own = if last == 0 { 0 } else { (last + 1).saturating_sub(first) };
    let level0 = g.r(PLANE_WM);
    let count = |l: &[u32; 7]| l.iter().filter(|&&v| v != 0).count();
    let (mut set, mut buffer, mut blocks) = (levels(&picture, &waits, more, level0, own), was.buffer, own);
    // All of the buffer, if nothing else is shown: no other pipe or plane,
    // no pointer.
    let alone = [0x70008, 0x71008, 0x72008].iter().all(|&p| g.r(p) & ON == 0)
        && PLANES[1..].iter().all(|&p| g.r(p) & ON == 0)
        && g.r(0x70080) & 0x27 == 0;
    let more_room = levels(&picture, &waits, more, level0, WHOLE_BUFFER);
    if alone && own < WHOLE_BUFFER && count(&more_room) > count(&set) {
        (set, buffer, blocks) = (more_room, (WHOLE_BUFFER - 1) << 16, WHOLE_BUFFER);
    }
    let about = format!(
        "{} kHz, {} x {} (lines of {}), tiles {}, memory waits {:?} us, {} of {} blocks",
        pixels, width + 1, height + 1, line + 1, tiles, waits, blocks, own
    );
    crate::serial_println!("[WHY] screen: {}; levels {:x?}, were {:x?} above {:#x}; {}", about, set, was.levels, level0, if alone { "alone" } else { "not alone" });
    if count(&set) == 0 {
        return Err(format!("no longer wait fits ({})", about));
    }

    // Noted from here: whether the picture runs out of data.
    g.w(PIPE_EVENTS_OFF, was.events_off & !RAN_OUT);
    if g.r(LINE_TIME) & 0x1FF == 0 {
        // Eighths of a microsecond.
        g.w(LINE_TIME, (picture.line as u64 * 8000).div_ceil(pixels).min(0x1FF) as u32);
    }
    was.write(&set, buffer);
    delay_ms(40); // in effect from the next frame
    g.w(PIPE_EVENTS, RAN_OUT); // (written to be cleared)
    Ok((was, format!("Screen: allowed to wait for memory up to level {} for this ({})", count(&set), about)))
}

impl LongerWaits {
    fn write(&self, levels: &[u32; 7], buffer: u32) {
        let g = self.g;
        for (i, &v) in levels.iter().enumerate() {
            g.w(PLANE_WM + 4 + 4 * i as u32, v);
        }
        g.w(PLANE_BUFFER, buffer);
        // This makes the plane's settings take effect, at the next frame.
        g.w(PLANES[0] + PLANE_SURF, g.r(PLANES[0] + PLANE_SURF));
    }

    /// The picture ran out of data since.
    pub fn ran_out(&self) -> bool {
        self.g.r(PIPE_EVENTS) & RAN_OUT != 0
    }

    /// As it was. Returns whether the picture ran out of data.
    pub fn end(self) -> bool {
        let ran_out = self.ran_out();
        self.write(&self.levels, self.buffer);
        delay_ms(40);
        self.g.w(LINE_TIME, self.line_time);
        self.g.w(PIPE_EVENTS_OFF, self.events_off);
        self.g.w(PIPE_EVENTS, RAN_OUT);
        ran_out
    }
}

/// Before S3, with the picture on: note how it is set up. If the screen is
/// already dark (a wake that failed), what was noted before is kept.
pub fn save() -> Result<String, String> {
    let g = card()?;
    if let Err(why) = on_panel(g) {
        return if SAVED.lock().is_some() { Ok(format!("{}; using what was noted before", why)) } else { Err(why) };
    }
    let fb = crate::gfx::vga_buffer::firmware_framebuffer().ok_or("no firmware framebuffer")?;
    let all = |l: &[u32]| l.iter().map(|&a| g.r(a)).collect::<Vec<u32>>();
    let run = |at: u32, n: u32| (0..n).map(|i| g.r(at + 4 * i)).collect::<Vec<u32>>();
    let planes: Vec<Plane> = PLANES
        .iter()
        .map(|&p| Plane { control: g.r(p), surface: g.r(p + PLANE_SURF), rest: PLANE.iter().map(|&o| g.r(p + o)).collect() })
        .collect();

    let first_page = (planes[0].surface >> 12) as u64;
    let bytes = (fb.stride * fb.height * fb.bytes_per_pixel) as u64;
    let count = bytes.div_ceil(4096);
    if (first_page + count) * 8 > PAGE_TABLE {
        return Err(format!("the picture at {:#x} is outside the graphics' page table", planes[0].surface));
    }
    let table = g.0 + PAGE_TABLE;
    // SAFETY: within the page table's 8 MiB, checked mapped.
    let pages = (0..count).map(|i| unsafe { core::ptr::read_volatile((table + (first_page + i) * 8) as *const u64) }).collect();

    let sync = g.r(AUX_CTL) & 0x3FF;
    // At least 25 sync pulses are needed; 32 (31), and 24 for a fast wake.
    let aux_sync = if sync & 0x1F >= 25 { sync } else { 31 | 23 << 5 };
    let ask = |at: u32| dpcd_read(g, aux_sync, at, 1).map(|v| v[0]);
    let sink = (|| {
        Ok::<Sink, String>(Sink {
            rate: ask(0x100)?,
            lanes: ask(0x101)?,
            spread: ask(0x107)?,
            edp: ask(0x10A)?,
            rate_index: ask(0x115).unwrap_or(0),
        })
    })();
    if let Err(e) = &sink {
        crate::serial_println!("[SCREEN] the panel didn't say how it's set: {}", e);
    }
    let s = Saved {
        base: g.0,
        early: all(EARLY),
        pipe: all(PIPE),
        palette: run(PALETTE, 256),
        cursor: all(CURSOR),
        planes,
        cdclk: g.r(CDCLK_CTL),
        dpll_ctrl1: g.r(DPLL_CTRL1),
        dpll_ctrl2: g.r(DPLL_CTRL2),
        dpll_config: run(0x6C040, 6),
        dbuf: g.r(DBUF_CTL),
        power_well2: (g.r(PWR_WELL) | g.r(PWR_WELL_FIRMWARE)) & ON != 0,
        balance_leg: g.r(BALANCE_LEG),
        buffers: run(DDI_BUF_TRANS, 20),
        ddi: g.r(DDI_BUF_CTL),
        transport: g.r(DP_TP_CTL),
        aux_sync,
        func: g.r(TRANS_FUNC),
        conf: g.r(TRANS_CONF),
        pp: [g.r(PP_CONTROL), g.r(PP_ON_DELAYS), g.r(PP_OFF_DELAYS), g.r(PP_DIVISOR)],
        pwm: [g.r(PWM_CONTROL), g.r(PWM_PERIOD), g.r(PWM_DUTY)],
        sink: sink.ok(),
        first_page,
        pages,
    };
    let note = format!(
        "noted: clock {:#x}, PLLs {:#x} {:#x} (locks {:#x}), port {:#x} {:#x}, transcoder {:#x} {:#x}, plane {:#x} at {:#x}, \
         {} pages from {:#x}, panel power {:x?} (status {:#x}), light {:x?}, wells {:#x} {:#x}, sink {:x?}",
        s.cdclk, s.dpll_ctrl1, s.dpll_ctrl2, g.r(DPLL_STATUS), s.ddi, s.transport, s.func, s.conf, s.planes[0].control,
        s.planes[0].surface, s.pages.len(), s.pages.first().copied().unwrap_or(0), s.pp, g.r(PP_STATUS), s.pwm,
        g.r(PWR_WELL_FIRMWARE), g.r(PWR_WELL), s.sink
    );
    *SAVED.lock() = Some(s);
    Ok(note)
}

/// After S3, once the PCI configuration is back: the picture on again.
pub fn restore() -> Result<String, String> {
    let saved = SAVED.lock();
    let s = saved.as_ref().ok_or("nothing was noted before sleeping")?;
    let g = card()?;
    if g.0 != s.base {
        return Err(String::from("the graphics' registers moved"));
    }
    let start = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
    crate::serial_println!(
        "[SCREEN] after waking: wells {:#x} {:#x}, fuses {:#x}, clock {:#x}, PLL {:#x}, port {:#x}, transcoder {:#x}, panel {:#x}",
        g.r(PWR_WELL_FIRMWARE), g.r(PWR_WELL), g.r(FUSE_STATUS), g.r(CDCLK_CTL), g.r(LCPLL1_CTL), g.r(DDI_BUF_CTL),
        g.r(TRANS_CONF), g.r(PP_STATUS)
    );
    let same = s.buffers.iter().enumerate().filter(|&(i, &v)| g.r(DDI_BUF_TRANS + 4 * i as u32) == v).count();
    crate::serial_println!(
        "[SCREEN] PLLs {:#x} {:#x} (locks {:#x}; before {:#x} {:#x}), {} of {} signal settings kept, balance {:#x} (before {:#x})",
        g.r(DPLL_CTRL1), g.r(DPLL_CTRL2), g.r(DPLL_STATUS), s.dpll_ctrl1, s.dpll_ctrl2, same, s.buffers.len(),
        g.r(BALANCE_LEG), s.balance_leg
    );
    if on_panel(g).is_ok() {
        return Ok(String::from("the firmware had it on already"));
    }
    power_and_clock(g, s)?;
    crate::serial_println!("[SCREEN] power and clock on");
    page_table(g, s);
    panel_power(g, s)?;
    crate::serial_println!("[SCREEN] the panel has power (status {:#x})", g.r(PP_STATUS));
    let own = ((s.dpll_ctrl2 >> 1) & 3) as usize;
    let spare = if own == 1 { 2 } else { 1 };
    let mut last = String::new();
    // Twice from the PLL it had, then from one nothing else uses.
    for (attempt, pll) in [(1, own), (2, own), (3, spare), (4, spare)] {
        match port_clock(g, s, own, pll).and_then(|_| link(g, s)) {
            Ok(how) => {
                crate::serial_println!("[SCREEN] link up at try {} (PLL {}): {}", attempt, pll, how);
                picture(g, s)?;
                light(g, s);
                let ms = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed) - start;
                let status = dpcd_read(g, s.aux_sync, 0x202, 3);
                return Ok(format!("back in {} ms; the panel says {:02x?}", ms, status));
            }
            Err(e) => {
                crate::serial_println!(
                    "[SCREEN] link, try {} (PLL {}): {}; PLLs {:#x} {:#x} (locks {:#x}), port {:#x} {:#x}, signal {:#x} {:#x}",
                    attempt, pll, e, g.r(DPLL_CTRL1), g.r(DPLL_CTRL2), g.r(DPLL_STATUS), g.r(DDI_BUF_CTL), g.r(DP_TP_CTL),
                    g.r(DDI_BUF_TRANS), g.r(DDI_BUF_TRANS + 4)
                );
                port_off(g);
                delay_ms(20);
                last = e;
            }
        }
    }
    Err(format!("the link to the panel didn't come up: {}", last))
}

/// Power well 1, the display clock from DPLL0, the display buffer.
fn power_and_clock(g: Regs, s: &Saved) -> Result<(), String> {
    g.w(DC_STATE_EN, 0);
    for (&at, &v) in EARLY.iter().zip(&s.early) {
        g.w(at, v);
    }
    g.w(RESET_WARN, g.r(RESET_WARN) | 1 << 4);
    if !g.wait(FUSE_STATUS, 1 << 27, 1 << 27, 1000) {
        return Err(format!("power well 0 isn't ready (fuses {:#x})", g.r(FUSE_STATUS)));
    }
    // Well 1 and the "miscellaneous" well (AUX is in it).
    g.w(PWR_WELL, g.r(PWR_WELL) | 1 << 29 | 1 << 1);
    if !g.wait(PWR_WELL, 1 << 28 | 1, 1 << 28 | 1, 1000) || !g.wait(FUSE_STATUS, 1 << 26, 1 << 26, 1000) {
        return Err(format!("power well 1 didn't come on ({:#x}, fuses {:#x})", g.r(PWR_WELL), g.r(FUSE_STATUS)));
    }
    // Again: some of these are in well 1.
    for (&at, &v) in EARLY.iter().zip(&s.early) {
        g.w(at, v);
    }
    // The firmware may have started DPLL0 for the display clock, at a rate
    // of its own: then the port would send faster or slower than the panel
    // is told (Inspiron 3583). It only takes a rate while it's off, and
    // the display buffer has to be off first.
    if g.r(LCPLL1_CTL) & ON != 0 && (g.r(DPLL_CTRL1) ^ s.dpll_ctrl1) & 0x3F != 0 {
        crate::serial_println!("[SCREEN] the display clock's PLL runs at another rate: starting it again");
        g.w(DBUF_CTL, g.r(DBUF_CTL) & !ON);
        if !g.wait(DBUF_CTL, 1 << 30, 0, 1000) {
            return Err(format!("the display buffer didn't turn off ({:#x})", g.r(DBUF_CTL)));
        }
        if !tell_clock_change(g) {
            return Err(String::from("the power controller didn't allow the display clock to stop"));
        }
        g.w(LCPLL1_CTL, g.r(LCPLL1_CTL) & !ON);
        if !g.wait(LCPLL1_CTL, 1 << 30, 0, 10_000) {
            return Err(format!("the display clock's PLL didn't stop ({:#x})", g.r(LCPLL1_CTL)));
        }
    }
    // DPLL0 at the rate it had, with the slowest display clock first.
    if g.r(LCPLL1_CTL) & (3 << 30) != 3 << 30 {
        let rate = (s.dpll_ctrl1 >> 1) & 7;
        // 308.57 MHz from the 8640 MHz oscillator (two rates), else 337.5.
        let slowest = if matches!(rate, 4 | 5) { 0x267 } else { 0x2A1 };
        if !tell_clock_change(g) {
            return Err(String::from("the power controller didn't allow the display clock to start"));
        }
        g.w(CDCLK_CTL, 2 << 26 | slowest);
        g.w(DPLL_CTRL1, g.r(DPLL_CTRL1) & !0x3F | s.dpll_ctrl1 & 0x3F | 1);
        g.r(DPLL_CTRL1);
        g.w(LCPLL1_CTL, g.r(LCPLL1_CTL) | ON);
        if !g.wait(LCPLL1_CTL, 1 << 30, 1 << 30, 10_000) {
            return Err(format!("the display clock's PLL didn't lock ({:#x})", g.r(LCPLL1_CTL)));
        }
    }
    if g.r(CDCLK_CTL) != s.cdclk {
        // The power controller is told before and after.
        if !tell_clock_change(g) {
            return Err(String::from("the power controller didn't allow the display clock to change"));
        }
        g.w(CDCLK_CTL, s.cdclk);
        wait_us(20);
        let level = [1, 2, 0, 3][((s.cdclk >> 26) & 3) as usize];
        mailbox(g, CLOCK_COMMAND, level);
    }
    g.w(DBUF_CTL, s.dbuf | ON);
    if !g.wait(DBUF_CTL, 1 << 30, 1 << 30, 1000) {
        return Err(format!("the display buffer has no power ({:#x})", g.r(DBUF_CTL)));
    }
    if s.power_well2 {
        g.w(PWR_WELL, g.r(PWR_WELL) | ON);
        if !g.wait(PWR_WELL, 1 << 30, 1 << 30, 1000) || !g.wait(FUSE_STATUS, 1 << 25, 1 << 25, 1000) {
            // The panel's path doesn't go through it.
            crate::serial_println!("[SCREEN] power well 2 didn't come on ({:#x})", g.r(PWR_WELL));
        }
    }
    Ok(())
}

/// Tell the power controller the display clock is about to change; it may
/// take a few milliseconds to say yes.
fn tell_clock_change(g: Regs) -> bool {
    spin_until(5_000, || mailbox(g, CLOCK_COMMAND, 3) && g.r(MAILBOX_DATA0) & 1 != 0)
}

/// Commands of the power controller: how long memory takes at each level, and
/// the display clock.
const MEMORY_WAITS_COMMAND: u32 = 6;
const CLOCK_COMMAND: u32 = 7;

/// A command to the power controller, with `data`.
fn mailbox(g: Regs, command: u32, data: u32) -> bool {
    if !g.wait(MAILBOX, ON, 0, 1000) {
        return false;
    }
    g.w(MAILBOX_DATA0, data);
    g.w(MAILBOX_DATA1, 0);
    g.w(MAILBOX, ON | command);
    g.wait(MAILBOX, ON, 0, 1000)
}

/// The picture's page table entries. They are in memory, which keeps its
/// contents, so usually nothing is different.
fn page_table(g: Regs, s: &Saved) {
    let table = g.0 + PAGE_TABLE;
    let mut changed = 0;
    for (i, &v) in s.pages.iter().enumerate() {
        let at = (table + (s.first_page + i as u64) * 8) as *mut u64;
        // SAFETY: the entries `save` read.
        unsafe {
            if core::ptr::read_volatile(at) != v {
                core::ptr::write_volatile(at, v);
                changed += 1;
            }
        }
    }
    g.w(PAGE_TABLE_FLUSH, 1);
    if changed > 0 {
        crate::serial_println!("[SCREEN] {} of {} page table entries set again", changed, s.pages.len());
    }
}

/// The panel's power, through the chipset's sequencer, which keeps the
/// panel's own delays. The light stays off.
fn panel_power(g: Regs, s: &Saved) -> Result<(), String> {
    let [control, on, off, divisor] = s.pp;
    g.w(PP_ON_DELAYS, on);
    g.w(PP_OFF_DELAYS, off);
    // Newer chipsets keep the cycle delay in the control register instead.
    if divisor != 0 && divisor != u32::MAX {
        g.w(PP_DIVISOR, divisor);
    }
    g.w(PP_CONTROL, control & 0x1F0 | 1 << 1 | 1);
    g.r(PP_CONTROL);
    if !g.wait(PP_STATUS, 0xF << 28 & !(1 << 30) | 1 << 27, ON, 3_000_000) {
        return Err(format!("the panel's power didn't come on (status {:#x}, control {:#x})", g.r(PP_STATUS), g.r(PP_CONTROL)));
    }
    // Some firmware leaves the power-up delay at 0 and waits by itself; a
    // panel may take 200 ms (eDP's T3).
    if (on >> 16) & 0x1FFF < 2000 {
        delay_ms(200);
    }
    Ok(())
}

/// The port's clock from `pll` (it had `own`), and its power. The port is off.
fn port_clock(g: Regs, s: &Saved, own: usize, pll: usize) -> Result<(), String> {
    // DDI A's clock off while its source changes.
    g.w(DPLL_CTRL2, g.r(DPLL_CTRL2) | 1 << 15);
    if pll != 0 {
        g.w(PLL_ENABLE[pll], g.r(PLL_ENABLE[pll]) & !ON);
        g.wait(DPLL_STATUS, 1 << (8 * pll), 0, 1000);
        // Six bits for each PLL: override, rate, spread, HDMI. A spare one
        // gets the same rate, without spread.
        let field = 0x3F << (6 * pll);
        let was = s.dpll_ctrl1 >> (6 * own) & 0x3F;
        let set = if pll == own { was } else { was & 0xE | 1 };
        g.w(DPLL_CTRL1, g.r(DPLL_CTRL1) & !field | set << (6 * pll));
        if pll == own {
            for i in 0..2 {
                let n = 2 * (pll - 1) + i;
                g.w(0x6C040 + 4 * n as u32, s.dpll_config[n]);
            }
        }
        g.r(DPLL_CTRL1);
        g.w(PLL_ENABLE[pll], g.r(PLL_ENABLE[pll]) | ON);
    }
    let lock = 1 << (8 * pll);
    if !g.wait(DPLL_STATUS, lock, lock, 10_000) {
        return Err(format!("the port's PLL {} didn't lock ({:#x})", pll, g.r(DPLL_STATUS)));
    }
    // DDI A's fields: select override and PLL (0-2), clock off (15).
    let field = 7 | 1 << 15;
    g.w(DPLL_CTRL2, g.r(DPLL_CTRL2) & !field | (pll as u32) << 1 | 1);
    g.w(PWR_WELL, g.r(PWR_WELL) | 1 << 3);
    if !g.wait(PWR_WELL, 1 << 2, 1 << 2, 1000) {
        return Err(format!("the port has no power ({:#x})", g.r(PWR_WELL)));
    }
    g.w(BALANCE_LEG, s.balance_leg);
    for (i, &v) in s.buffers.iter().enumerate() {
        g.w(DDI_BUF_TRANS + 4 * i as u32, v);
    }
    Ok(())
}

fn port_off(g: Regs) {
    g.w(DDI_BUF_CTL, g.r(DDI_BUF_CTL) & !ON);
    g.w(DP_TP_CTL, g.r(DP_TP_CTL) & !ON);
    g.wait(DDI_BUF_CTL, 1 << 7, 1 << 7, 1000);
}

/// DisplayPort link training: the port and the panel agree on how strong a
/// signal gets through, first for the clock, then for the symbols.
fn link(g: Regs, s: &Saved) -> Result<String, String> {
    let aux = s.aux_sync;
    let lanes = ((s.ddi >> 1) & 7) as usize + 1;
    let pll = (s.dpll_ctrl2 >> 1) & 3;
    let rate = (s.dpll_ctrl1 >> (6 * pll + 1)) & 7;
    let sink = match s.sink {
        Some(k) if k.lanes as usize & 0x1F == lanes => k,
        _ => Sink {
            rate: match rate {
                0 => 0x14,
                1 => 0x0A,
                2 => 0x06,
                _ => return Err(String::from("the panel's link rate isn't known")),
            },
            lanes: lanes as u8 | if s.transport & 1 << 18 != 0 { 0x80 } else { 0 },
            spread: 0,
            edp: (s.transport >> 6 & 1) as u8,
            rate_index: 0,
        },
    };

    // Awake (it may take a millisecond or a few tries), and what it can do.
    let mut woke = Err(String::new());
    for _ in 0..10 {
        woke = dpcd_write(g, aux, 0x600, &[1]);
        if woke.is_ok() {
            break;
        }
        delay_ms(5);
    }
    woke.map_err(|e| format!("the panel doesn't answer: {}", e))?;
    delay_ms(1);
    let can = dpcd_read(g, aux, 0, 15)?;
    crate::serial_println!("[SCREEN] the panel: {:02x?}; {} lane(s), rate {}", can, lanes, rate);

    if sink.rate == 0 {
        dpcd_write(g, aux, 0x115, &[sink.rate_index])?;
    }
    dpcd_write(g, aux, 0x100, &[sink.rate, sink.lanes])?;
    dpcd_write(g, aux, 0x107, &[sink.spread, 1])?;
    dpcd_write(g, aux, 0x10A, &[sink.edp])?;

    // The port, sending pattern 1 (0 in bits 8-10).
    let transport = s.transport & !(7 << 8) | ON;
    let port = s.ddi & !(ON | 0xF << 24);
    g.w(DP_TP_CTL, transport);
    g.w(DDI_BUF_CTL, port);
    g.w(DDI_BUF_CTL, port | ON);
    g.r(DDI_BUF_CTL);
    wait_us(600);

    let (mut swing, mut pre) = (0u8, 0u8);
    let drive = |swing: u8, pre: u8| {
        // The translation entries, by swing and pre-emphasis level.
        let entry = [0u32, 4, 7, 9][swing as usize] + pre as u32;
        g.w(DDI_BUF_CTL, port | ON | entry << 24);
        g.r(DDI_BUF_CTL);
        swing | pre << 3 | if swing == 3 { 1 << 2 } else { 0 } | if swing + pre == 3 { 1 << 5 } else { 0 }
    };
    // What the panel asks for: the most of any lane, within what there is.
    let asked = |status: &[u8]| {
        let (mut sw, mut pr) = (0, 0);
        for l in 0..lanes {
            let v = status[4 + l / 2] >> (4 * (l % 2));
            sw = sw.max(v & 3);
            pr = pr.max(v >> 2 & 3);
        }
        (sw, pr.min(3 - sw))
    };
    let every = |status: &[u8], bits: u8| (0..lanes).all(|l| (status[l / 2] >> (4 * (l % 2))) & bits == bits);

    // Clock recovery.
    let mut status = Vec::new();
    let mut locked = false;
    for i in 0..12 {
        let set = drive(swing, pre);
        let mut msg = alloc::vec![0x21u8];
        msg.resize(1 + lanes, set);
        if i == 0 {
            dpcd_write(g, aux, 0x102, &msg)?;
        } else {
            dpcd_write(g, aux, 0x103, &msg[1..])?;
        }
        wait_us(200);
        status = dpcd_read(g, aux, 0x202, 6)?;
        if every(&status, 1) {
            locked = true;
            break;
        }
        (swing, pre) = asked(&status);
    }
    if !locked {
        return Err(format!("no clock at the panel ({:02x?}, swing {} pre-emphasis {})", status, swing, pre));
    }

    // Channel equalization: pattern 3 at 5.4 GHz if the panel has it.
    let three = rate == 0 && can[2] & 0x40 != 0;
    g.w(DP_TP_CTL, transport | if three { 4 } else { 1 } << 8);
    let settle = match can[14] & 0x7F {
        0 => 500,
        n => n.min(4) as u64 * 4000,
    };
    let mut good = false;
    for i in 0..8 {
        let set = drive(swing, pre);
        let mut msg = alloc::vec![if three { 0x23u8 } else { 0x22 }];
        msg.resize(1 + lanes, set);
        if i == 0 {
            dpcd_write(g, aux, 0x102, &msg)?;
        } else {
            dpcd_write(g, aux, 0x103, &msg[1..])?;
        }
        wait_us(settle);
        status = dpcd_read(g, aux, 0x202, 6)?;
        if !every(&status, 1) {
            return Err(format!("the panel lost the clock ({:02x?})", status));
        }
        if every(&status, 7) && status[2] & 1 != 0 {
            good = true;
            break;
        }
        (swing, pre) = asked(&status);
    }
    if !good {
        return Err(format!("the panel can't read the signal ({:02x?}, swing {} pre-emphasis {})", status, swing, pre));
    }
    dpcd_write(g, aux, 0x102, &[0])?;
    g.w(DP_TP_CTL, transport | 3 << 8);
    Ok(format!("swing {} pre-emphasis {}, {:02x?}", swing, pre, status))
}

/// Timings, plane, transcoder on.
fn picture(g: Regs, s: &Saved) -> Result<(), String> {
    g.w(VGA_CONTROL, g.r(VGA_CONTROL) | ON);
    for (&at, &v) in PIPE.iter().zip(&s.pipe) {
        g.w(at, v);
    }
    for (i, &v) in s.palette.iter().enumerate() {
        g.w(PALETTE + 4 * i as u32, v);
    }
    for (&at, &v) in CURSOR.iter().zip(&s.cursor) {
        g.w(at, v);
    }
    for (&p, was) in PLANES.iter().zip(&s.planes) {
        for (&o, &v) in PLANE.iter().zip(&was.rest) {
            g.w(p + o, v);
        }
    }
    g.w(TRANS_FUNC, s.func & !ON);
    g.w(TRANS_FUNC, s.func | ON);
    g.w(TRANS_CONF, s.conf & !(3 << 30) | ON);
    g.r(TRANS_CONF);
    if !g.wait(TRANS_CONF, 1 << 30, 1 << 30, 100_000) {
        return Err(format!("the pipe didn't start ({:#x})", g.r(TRANS_CONF)));
    }
    // The line it's on moves once it runs.
    let line = g.r(SCANLINE) & 0x1FFF;
    if !spin_until(100_000, || g.r(SCANLINE) & 0x1FFF != line) {
        return Err(String::from("the pipe is on but sends no lines"));
    }
    for (&p, was) in PLANES.iter().zip(&s.planes) {
        g.w(p, was.control);
        g.w(p + PLANE_SURF, was.surface); // this makes the plane's settings take effect
    }
    delay_ms(40);
    crate::serial_println!(
        "[SCREEN] picture on: transcoder {:#x} {:#x}, plane {:#x} at {:#x}, line {}",
        g.r(TRANS_FUNC), g.r(TRANS_CONF), g.r(PLANES[0]), g.r(PLANES[0] + PLANE_SURF), g.r(SCANLINE) & 0x1FFF
    );
    Ok(())
}

/// The backlight: its signal, then the panel's go-ahead.
fn light(g: Regs, s: &Saved) {
    let [control, period, duty] = s.pwm;
    if control & ON != 0 {
        g.w(PWM_PERIOD, period);
        g.w(PWM_DUTY, duty);
        g.w(PWM_CONTROL, control);
    }
    g.w(PP_CONTROL, g.r(PP_CONTROL) | 1 << 2);
    crate::serial_println!("[SCREEN] light: {:#x}, {} of {}, panel control {:#x}", g.r(PWM_CONTROL), g.r(PWM_DUTY), g.r(PWM_PERIOD), g.r(PP_CONTROL));
}

// -----| AUX: the panel's settings (DPCD) |-----

/// One AUX message and its answer (the first byte is the reply code).
fn aux_once(g: Regs, sync: u32, send: &[u8]) -> Result<Vec<u8>, String> {
    if !g.wait(AUX_CTL, ON, 0, 10_000) {
        return Err(format!("AUX is busy ({:#x})", g.r(AUX_CTL)));
    }
    for (i, part) in send.chunks(4).enumerate() {
        let mut b = [0u8; 4];
        b[..part.len()].copy_from_slice(part);
        g.w(AUX_DATA + 4 * i as u32, u32::from_be_bytes(b));
    }
    // Done, time-out and receive error are cleared by writing them.
    const CLEAR: u32 = 1 << 30 | 1 << 28 | 1 << 25;
    let base = sync | 3 << 26;
    g.w(AUX_CTL, base | CLEAR | ON | (send.len() as u32) << 20);
    if !g.wait(AUX_CTL, ON, 0, 10_000) {
        return Err(format!("AUX didn't finish ({:#x})", g.r(AUX_CTL)));
    }
    let st = g.r(AUX_CTL);
    let n = ((st >> 20) & 0x1F).min(20);
    let words: Vec<u32> = (0..5).map(|i| g.r(AUX_DATA + 4 * i)).collect();
    g.w(AUX_CTL, base | CLEAR);
    if st & 1 << 28 != 0 {
        return Err(String::from("AUX: no answer"));
    }
    if st & 1 << 25 != 0 || n == 0 {
        return Err(format!("AUX: a garbled answer ({:#x})", st));
    }
    Ok(words.iter().flat_map(|w| w.to_be_bytes()).take(n as usize).collect())
}

fn aux(g: Regs, sync: u32, send: &[u8]) -> Result<Vec<u8>, String> {
    let mut last = String::new();
    for _ in 0..8 {
        match aux_once(g, sync, send) {
            Ok(r) => match r[0] >> 4 & 3 {
                0 => return Ok(r),
                2 => last = String::from("AUX: asked to wait"),
                _ => return Err(String::from("AUX: refused")),
            },
            Err(e) => last = e,
        }
        wait_us(500);
    }
    Err(last)
}

fn dpcd_read(g: Regs, sync: u32, at: u32, n: usize) -> Result<Vec<u8>, String> {
    let r = aux(g, sync, &[0x90 | (at >> 16) as u8, (at >> 8) as u8, at as u8, n as u8 - 1])?;
    if r.len() < n + 1 {
        return Err(format!("AUX: {} of {} bytes at {:#x}", r.len() - 1, n, at));
    }
    Ok(r[1..=n].to_vec())
}

fn dpcd_write(g: Regs, sync: u32, at: u32, data: &[u8]) -> Result<(), String> {
    let mut m = alloc::vec![0x80 | (at >> 16) as u8, (at >> 8) as u8, at as u8, data.len() as u8 - 1];
    m.extend_from_slice(data);
    aux(g, sync, &m).map(|_| ()).map_err(|e| format!("{} (writing {:#x})", e, at))
}
