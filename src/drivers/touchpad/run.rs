//! The touchpad's thread, and the controller's registers.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use super::device::{Device, Said};
use super::firmware::Found;
use super::gestures::{self, Gestures};
use super::i2c::{clock_mhz, Master, Port, Timing};
use crate::hal::pci::{BarKind, PciDevice, PowerState, CMD_MEMORY_SPACE};
use crate::sched::kthread;

const NAME: &str = "touchpad";
/// Given up, it's tried again after so long, then twice as long each time.
const REST_MS: (u64, u64) = (2_000, 60_000);
/// How often it's asked: while touched and a while after, and otherwise.
const TOUCHED_MS: u64 = 10;
const IDLE_MS: u64 = 40;
const AFTER_MS: u64 = 1000;
/// So many errors in a row, and it's set up again; so many times that
/// without a report since, and it's a PS/2 mouse for a while.
const ERRORS: u32 = 10;
const TRIES: u32 = 3;
/// Never heard over I2C, but so many reports from the PS/2 mouse: it is
/// still that, and is told again.
const STILL_PS2: u32 = 20;

static PRESENT: AtomicBool = AtomicBool::new(false);
/// It's driven as a touchpad now, not left as a PS/2 mouse.
static WORKS: AtomicBool = AtomicBool::new(false);
static WOKEN: AtomicBool = AtomicBool::new(false);

/// Does this PC have a touchpad this driver would use? (For recovery's list
/// of drivers that can be turned off, and Settings. A power-test build says
/// so without one, for tools/pointer_test.)
pub fn present() -> bool {
    PRESENT.load(Ordering::Relaxed) || cfg!(feature = "power-test")
}

/// Is it used as one? If not it's a PS/2 mouse, if anything.
pub fn works() -> bool {
    WORKS.load(Ordering::Relaxed)
}

/// After waking from sleep: the controller and the touchpad lost their setup.
pub fn after_wake() {
    WOKEN.store(true, Ordering::Release);
}

/// The firmware has these HID over I2C devices: use the first that turns out
/// to be a touchpad.
pub fn start(found: Vec<Found>) {
    if found.is_empty() {
        return;
    }
    PRESENT.store(true, Ordering::Relaxed);
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire);
    let cpu = if online & !1 != 0 { 63 - (online & !1).leading_zeros() as usize } else { 0 };
    // Not to wait for what else runs on this CPU (an update's copying).
    kthread::spawn_prompt(cpu, NAME, move || {
        // Recovery's choices are on the disk.
        for _ in 0..200 {
            if crate::fs::block::root_mounted() {
                break;
            }
            sleep(100);
        }
        if let Some(why) = crate::sys::recovery::refuse_touchpad() {
            crate::serial_println!("[TOUCHPAD] {}", why);
            return;
        }
        for f in &found {
            wait_for_ps2();
            crate::serial_println!("[TOUCHPAD] {:?}", f);
            match open(f) {
                Ok(d) => run(d),
                Err(why) => crate::serial_println!("[TOUCHPAD] {}: {}", f.name, why),
            }
            // Whatever was said to it, it's a mouse now or can be made one.
            crate::task::mouse::start_again();
        }
    });
}

fn ticks() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

fn sleep(ms: u64) {
    let until = ticks() + ms.max(1);
    while ticks() < until {
        kthread::prepare_block();
        kthread::block(Some(until));
    }
}

/// Until the PS/2 mouse is set up, which resets it: that's the same
/// touchpad, and would undo what this does.
fn wait_for_ps2() {
    let end = ticks() + 15_000;
    while !crate::task::mouse::is_set_up() {
        if ticks() > end {
            crate::serial_println!("[TOUCHPAD] the PS/2 mouse is still being set up: not waiting longer");
            return;
        }
        sleep(20);
    }
}

/// The controller's registers, at `base`.
struct Registers {
    base: u64,
    dev: PciDevice,
}

impl Port for Registers {
    /// Firmware that leaves the controller off and without an address at the
    /// start does so after a sleep too. Leaving D3hot may also clear an
    /// address that was put back before (hal::resume_devices), so power
    /// comes first.
    fn power_up(&mut self) -> Result<(), &'static str> {
        let (d, a) = (&self.dev, self.dev.address());
        if a.read_u32(0) == u32::MAX {
            return Err("its I2C controller is gone");
        }
        let state = d.power_state();
        if state.is_some_and(|s| s != PowerState::D0) {
            d.set_power_state(PowerState::D0);
        }
        let (low, high) = (a.read_u32(0x10), a.read_u32(0x14));
        let wide = low & 6 == 4;
        let lost = low & !0xF != self.base as u32 || wide && high != (self.base >> 32) as u32;
        if lost {
            d.clear_command_bits(CMD_MEMORY_SPACE);
            a.write_u32(0x10, self.base as u32);
            if wide {
                a.write_u32(0x14, (self.base >> 32) as u32);
            }
        }
        d.enable_decode();
        if lost || state.is_some_and(|s| s != PowerState::D0) {
            crate::serial_println!("[TOUCHPAD] controller: was in {:?} with its registers at {:#x}; now in {:?}, at {:#x}", state, (high as u64) << 32 | low as u64 & !0xF, d.power_state(), a.read_u32(0x10) & !0xF);
        }
        Ok(())
    }
    fn read(&mut self, offset: u32) -> u32 {
        // SAFETY: `open` mapped the BAR's page, uncached; offsets are below it.
        unsafe { ((self.base + offset as u64) as *const u32).read_volatile() }
    }
    fn write(&mut self, offset: u32, value: u32) {
        // SAFETY: as above.
        unsafe { ((self.base + offset as u64) as *mut u32).write_volatile(value) }
    }
    fn pause(&mut self) {
        sleep(1);
    }
    fn now_ms(&mut self) -> u64 {
        crate::arch::time::now_ms()
    }
}

/// Identity-map a page of registers, uncached, as the other drivers do.
fn map(phys: u64) {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut frames = crate::mm::memory::GlobalFrameAllocator;
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_CACHE;
    let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(phys));
    let frame = PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(phys));
    if let Ok(f) = unsafe { mapper.map_to(page, frame, flags, &mut frames) } {
        f.flush();
    }
}

fn controller(at: (u8, u8)) -> Result<(PciDevice, u32), String> {
    let dev = crate::hal::pci::devices().into_iter().find(|d| (d.bus, d.device, d.function) == (0, at.0, at.1));
    let dev = dev.ok_or_else(|| format!("its I2C controller, 00:{:02x}.{}, isn't there (hidden by the firmware?)", at.0, at.1))?;
    let mhz = clock_mhz(dev.vendor_id, dev.device_id)
        .ok_or_else(|| format!("its I2C controller, {:04x}:{:04x}, isn't one VEILOS knows", dev.vendor_id, dev.device_id))?;
    Ok((dev, mhz))
}

fn open(f: &Found) -> Result<Device<Master<Registers>>, String> {
    if f.speed < 400_000 {
        return Err(format!("its bus is too slow for it: {} Hz", f.speed));
    }
    let (dev, mhz) = controller(f.controller)?;
    let id = crate::hal::devices().into_iter().find(|d| (d.pci.bus, d.pci.device, d.pci.function) == (dev.bus, dev.device, dev.function)).map(|d| d.id);
    if !id.is_some_and(|id| crate::hal::claim(id, NAME)) {
        return Err(String::from("something else has its I2C controller"));
    }
    let r = open_claimed(f, &dev, mhz);
    if let (Err(why), Some(id)) = (&r, id) {
        crate::hal::release(id, Some(why.clone()));
    }
    r
}

fn open_claimed(f: &Found, dev: &PciDevice, mhz: u32) -> Result<Device<Master<Registers>>, String> {
    if dev.power_state().is_some_and(|s| s != PowerState::D0) {
        dev.set_power_state(PowerState::D0);
    }
    sleep(10);
    let base = match dev.bar(0).base {
        0 => crate::hal::pci::give_address(dev, 0, |page| {
            map(page);
            // SAFETY: mapped just now, and in no device's BAR: reading it
            // changes nothing.
            (0..0x1000).step_by(4).all(|o| unsafe { ((page + o) as *const u32).read_volatile() } == u32::MAX)
        })?,
        b if dev.bar(0).kind != BarKind::Io => {
            map(b & !0xFFF);
            b
        }
        _ => return Err(String::from("its I2C controller has no registers")),
    };
    // No bus mastering: nothing here uses DMA.
    dev.enable_decode();
    let timing = f.timing.unwrap_or(Timing::at(mhz));
    crate::serial_println!("[TOUCHPAD] controller {:04x}:{:04x} at {:#x}, {:?}", dev.vendor_id, dev.device_id, base, timing);
    let bus = Master::new(Registers { base, dev: dev.clone() }, f.address, timing)?;
    let d = Device::new(bus, f.register)?;
    if d.fingers() == 0 {
        return Err(format!("{:04x}:{:04x} doesn't report fingers", d.vendor, d.product));
    }
    let (w, h) = d.size();
    crate::serial_println!("[TOUCHPAD] {:04x}:{:04x}: {} fingers, {} x {} mm", d.vendor, d.product, d.fingers(), w / 1000, h / 1000);
    Ok(d)
}

/// Hands on what it says, for good.
fn run(mut d: Device<Master<Registers>>) -> ! {
    let mut g = Gestures::new(d.size());
    let mut to = Pointer::default();
    let (mut errors, mut tries, mut last_touch) = (0, 0, 0);
    let (mut heard, mut again) = (false, false);
    let mut rest = REST_MS.0;
    let (mut ps2, mut told) = (crate::task::mouse::packets(), 0);
    let mut since = SinceWake::default();
    WORKS.store(true, Ordering::Relaxed);
    loop {
        let now = ticks();
        let mut failed = core::mem::take(&mut again).then_some("once more");
        if WOKEN.swap(false, Ordering::AcqRel) {
            // What was held is let go: nobody knows any more.
            g = Gestures::new(d.size());
            to.say(gestures::Said::default());
            failed = Some("woken from sleep");
            wait_for_ps2();
            (heard, tries, errors, told, rest) = (false, 0, 0, 0, REST_MS.0);
            since = SinceWake::now();
        } else if failed.is_none() {
            let (said, end) = d.look(now);
            let silent = since.looked(now, said.len() as u32, end.is_err(), d.answer);
            let nothing = said.is_empty();
            g.settings = crate::task::pointer::touchpad();
            for s in said {
                (errors, tries) = (0, 0);
                WORKS.store(true, Ordering::Relaxed);
                match s {
                    Said::Fingers(f) => {
                        if !heard {
                            heard = true;
                            crate::serial_println!("[TOUCHPAD] first report: {:?}", f);
                        }
                        rest = REST_MS.0;
                        let s = g.frame(&f);
                        to.presses(&f, &s);
                        to.say(s);
                    }
                    Said::Mouse(m) => to.say(gestures::Said { dx: m.dx, dy: m.dy, scroll: -m.wheel * 120, left: m.buttons & 1 != 0, right: m.buttons & 2 != 0 }),
                }
            }
            match end {
                Ok(()) if !nothing => {}
                Ok(()) => {
                    errors = 0;
                    if g.busy() {
                        to.say(g.quiet(now));
                    }
                    // (Not for ever: it may be another mouse, a pointing
                    // stick, that somebody uses.)
                    if !heard && told < TRIES && crate::task::mouse::packets().wrapping_sub(ps2) >= STILL_PS2 {
                        told += 1;
                        failed = Some("it reports as a PS/2 mouse");
                    }
                }
                Err(why) => {
                    errors += 1;
                    if g.busy() {
                        to.say(g.quiet(now));
                    }
                    if errors >= ERRORS {
                        failed = Some(why);
                    }
                }
            }
            // Not touched, or not as well as it says: telling it again does
            // an untouched one no harm.
            if silent && failed.is_none() {
                (failed, tries) = (Some("nothing heard since waking"), 0);
            }
        }
        if let Some(why) = failed {
            errors = 0;
            tries += 1;
            ps2 = crate::task::mouse::packets();
            crate::serial_println!("[TOUCHPAD] {}: setting it up again ({})", why, tries);
            let mut r = d.bus().set_up().map_err(String::from).and_then(|()| d.wake());
            // It says so each time, and then fails all the same.
            if r.is_ok() && tries > TRIES {
                r = Err(String::from(why));
            }
            match r {
                Ok(()) => crate::serial_println!("[TOUCHPAD] ready again"),
                Err(e) if tries >= TRIES => {
                    WORKS.store(false, Ordering::Relaxed);
                    to.say(gestures::Said::default());
                    g = Gestures::new(d.size());
                    crate::serial_println!("[TOUCHPAD] {}: a PS/2 mouse again, if it can be; next try in {} s", e, rest / 1000);
                    if rest == REST_MS.0 {
                        crate::task::mouse::start_again();
                        wait_for_ps2();
                    }
                    ps2 = crate::task::mouse::packets();
                    let until = ticks() + rest;
                    while ticks() < until && !WOKEN.load(Ordering::Acquire) {
                        sleep(100);
                    }
                    if crate::task::mouse::packets().wrapping_sub(ps2) >= STILL_PS2 {
                        // It works as that: left alone until a sleep, after
                        // which it may answer again.
                        crate::serial_println!("[TOUCHPAD] a PS/2 mouse until the next sleep");
                        while !WOKEN.load(Ordering::Acquire) {
                            sleep(500);
                        }
                        continue;
                    }
                    rest = (rest * 2).min(REST_MS.1);
                    // One try: if that works, it's listened to again.
                    (again, tries) = (true, TRIES - 1);
                }
                Err(e) => {
                    crate::serial_println!("[TOUCHPAD] {}", e);
                    sleep(500);
                    again = true;
                }
            }
        }
        if g.busy() {
            last_touch = now;
        }
        sleep(if now.saturating_sub(last_touch) < AFTER_MS { TOUCHED_MS } else { IDLE_MS });
    }
}

/// How it does after a sleep, for the log (which sys/sleep.rs saves 10, 30
/// and 60 s after): one that isn't touched and one that lost its voice look
/// the same to `run`.
#[derive(Default)]
struct SinceWake {
    from: u64,
    /// When to say it next, in s; 0: said it all.
    due: u64,
    looks: u32,
    errors: u32,
    reports: u32,
    ps2: u32,
}

impl SinceWake {
    fn now() -> Self {
        SinceWake { from: ticks(), due: 8, ps2: crate::task::mouse::packets(), ..Default::default() }
    }

    /// True: it had some time, and hasn't reported anything.
    fn looked(&mut self, now: u64, reports: u32, failed: bool, answer: u16) -> bool {
        if self.due == 0 {
            return false;
        }
        self.looks += 1;
        self.errors += failed as u32;
        self.reports += reports;
        if now.saturating_sub(self.from) < self.due * 1000 {
            return false;
        }
        crate::serial_println!(
            "[TOUCHPAD] {} s after waking: {} looks, {} errors, {} reports, the last answer began {:#06x}; {} PS/2 reports",
            self.due, self.looks, self.errors, self.reports, answer, crate::task::mouse::packets().wrapping_sub(self.ps2)
        );
        self.due = match self.due {
            8 => 27,
            27 => 56,
            _ => 0,
        };
        self.due != 0 && self.reports == 0
    }
}

/// Hands on what the fingers did as a mouse's movements.
#[derive(Default)]
struct Pointer {
    buttons: u8,
    /// Scrolled, but not a notch yet: programs that read the mouse itself
    /// hear of whole ones.
    part: i32,
    /// The pad's button was down, and how many presses are in the log.
    pressed: bool,
    logged: u32,
}

/// So many presses of the pad's button are put in the log.
const LOGGED: u32 = 40;

impl Pointer {
    /// For the log: where the fingers were at a press, and which button that
    /// was.
    fn presses(&mut self, f: &gestures::Frame, s: &gestures::Said) {
        if f.button && !self.pressed && self.logged < LOGGED {
            self.logged += 1;
            let mm: Vec<_> = f.contacts.iter().flatten().filter(|c| c.down).map(|c| (c.x / 1000, c.y / 1000, c.sure)).collect();
            crate::serial_println!("[TOUCHPAD] pressed with fingers at {:?} mm: {}", mm, if s.right { "right" } else { "left" });
        }
        self.pressed = f.button;
    }

    fn say(&mut self, s: gestures::Said) {
        let buttons = s.left as u8 | (s.right as u8) << 1;
        if (s.dx, s.dy, s.scroll) == (0, 0, 0) && buttons == self.buttons {
            return;
        }
        self.buttons = buttons;
        self.part += s.scroll;
        let notches = self.part / 120;
        self.part %= 120;
        // As a USB mouse's report, which comes in an interrupt.
        x86_64::instructions::interrupts::without_interrupts(|| {
            if crate::nt::raw_input::mouse(s.dx, s.dy, buttons, -notches) {
                crate::task::mouse::add_motion(0, 0, 0, false, false, 0);
                return;
            }
            let b = crate::nt::raw_input::visible_buttons(buttons);
            crate::task::mouse::add_scroll(s.scroll);
            crate::task::mouse::add_motion(s.dx, s.dy, crate::task::pointer::ONE, b & 1 != 0, b & 2 != 0, 0);
        });
    }
}
