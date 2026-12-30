// -----| ACPI devices: battery, charger, lid, embedded controller |-----
//
// A laptop's battery, charger and lid are read by running the firmware's AML
// (sys/aml.rs), most of which asks the embedded controller (EC), a small
// chip reached through two I/O ports. One kernel thread, "acpi", does it all:
// it loads the DSDT and SSDTs and, if they describe a battery, a lid or an
// EC, runs the firmware's start-up methods, then:
//
//   - answers the EC's events (Fn keys, the charger): SCI_EVT in its status,
//     a query, the `_Qxx` method for the number it gives;
//   - runs the methods of general-purpose events (`\_GPE._Lxx`, `_Exx`),
//     but for those that only wake the PC (named in a `_PRW`);
//   - reads the lid every second, the charger every 5 s and the battery every
//     15 s, and at once when a Notify says one changed.
//
// All polled, every 100 ms: the ACPI interrupt (SCI) isn't routed.
//
// Any PC, laptop or not, may also have thermal zones (zones.rs), read every
// 5 or 10 s and at once when a Notify says one changed, and methods to run before
// and after sleep (`_PTS`, `_WAK`). With only those the thread wakes for the
// zones alone, or ends: the interpreter stays (FIRMWARE) for sleep. sleep.rs
// holds it from before `_PTS` to after `_WAK`, so nothing else of the
// firmware's runs, or is cut short, while the PC goes to sleep. With none of
// all this, none of the firmware's methods run.
//
// The screen's backlight is gfx/backlight.rs's; Fn brightness keys arrive here.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering};
use spin::{Mutex, MutexGuard};
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::instructions::port::Port;

use super::aml::{self, Error, Host, Interp, NodeId, Object, R};
use super::zones::{self, Zones};

#[derive(Clone, Debug, Default)]
pub struct Battery {
    /// Of a full charge, 0-100.
    pub percent: u8,
    pub charging: bool,
    pub discharging: bool,
    /// To empty when discharging, to full when charging.
    pub minutes: Option<u32>,
    /// mW or mA (`unit`); 0 if not known.
    pub rate: u32,
    pub remaining: u32,
    pub full: u32,
    pub design: u32,
    pub millivolts: u32,
    pub unit: &'static str,
    pub model: String,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    /// What the thread is doing, or why it stopped.
    pub state: String,
    pub ac: Option<bool>,
    /// There is a battery slot; `battery` is None when it is empty.
    pub has_battery: bool,
    pub battery: Option<Battery>,
    pub lid_open: Option<bool>,
    pub ec: String,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
static LID_CLOSED: AtomicBool = AtomicBool::new(false);
static LOW_BATTERY: AtomicU8 = AtomicU8::new(0);
/// Brightness steps the Fn keys asked for.
static BRIGHTNESS_KEYS: AtomicI32 = AtomicI32::new(0);

pub fn status() -> Status {
    // The power test's laptop: unplugged after a minute and a half.
    #[cfg(feature = "power-test")]
    return Status {
        ac: Some(crate::arch::time::now_ms() < 90_000),
        has_battery: true,
        battery: Some(Battery { percent: 64, minutes: Some(190), ..Default::default() }),
        ..Default::default()
    };
    #[cfg(not(feature = "power-test"))]
    without_interrupts(|| STATUS.lock().clone()).unwrap_or_default()
}

fn update(f: impl FnOnce(&mut Status)) {
    without_interrupts(|| f(STATUS.lock().get_or_insert_with(Status::default)));
}

/// Did the lid close since the last call? (sys/idle.rs: what that does.)
pub fn take_lid_closed() -> bool {
    LID_CLOSED.swap(false, Ordering::AcqRel)
}

/// The charge to warn about, once each time it runs low. (GUI loop.)
pub fn take_low_battery() -> Option<u8> {
    match LOW_BATTERY.swap(0, Ordering::AcqRel) {
        0 => None,
        n => Some(n),
    }
}

/// For the BATTERY command: everything known, a line each.
pub fn report() -> Vec<String> {
    let s = status();
    let mut out = Vec::new();
    out.push(format!("ACPI: {}", if s.state.is_empty() { "not started" } else { &s.state }));
    if !s.ec.is_empty() {
        out.push(format!("Embedded controller: {}", s.ec));
    }
    if let Some(ac) = s.ac {
        out.push(String::from(if ac { "Charger: plugged in" } else { "Charger: not plugged in" }));
    }
    match &s.battery {
        Some(b) => {
            let doing = if b.charging { "charging" } else if b.discharging { "in use" } else { "not in use" };
            let time = b.minutes.map(|m| format!(", {}:{:02} to {}", m / 60, m % 60, if b.charging { "full" } else { "empty" }));
            out.push(format!("Battery: {}%, {}{}", b.percent, doing, time.unwrap_or_default()));
            out.push(format!(
                "  {} of {} {}h (new: {} {}h), {} {}, {}.{:02} V {}",
                b.remaining, b.full, b.unit, b.design, b.unit, b.rate, b.unit, b.millivolts / 1000, b.millivolts % 1000 / 10, b.model
            ));
        }
        None if s.has_battery => out.push(String::from("Battery: not fitted")),
        None => out.push(String::from("Battery: none")),
    }
    if let Some(open) = s.lid_open {
        out.push(String::from(if open { "Lid: open" } else { "Lid: closed" }));
    }
    out.push(crate::gfx::backlight::describe());
    out
}

// -----| What AML reaches |-----

/// The embedded controller's ports.
#[derive(Clone, Copy)]
struct Ec {
    data: u16,
    command: u16,
}

const EC_OBF: u8 = 1 << 0;
const EC_IBF: u8 = 1 << 1;
const EC_SCI: u8 = 1 << 5;
const EC_TIMEOUT_US: u64 = 500_000;

struct Machine {
    ec: Option<Ec>,
    /// The memory-mapped PCI configuration space (MCFG), for bus 0 on.
    ecam: Option<(u64, u8, u8)>,
    facs: u64,
    /// This thread's stack: its lowest address.
    stack: u64,
    lines: u32,
}

fn fail<T>(s: impl Into<String>) -> R<T> {
    Err(Error(s.into()))
}

/// The CPU going to sleep, or waking, for which firmware code runs: it must
/// not be given to other threads, whose devices are stopped. usize::MAX: none.
static ALONE: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Give the CPU up for about `ms`.
fn sleep_ms(ms: u64) {
    if ALONE.load(Ordering::Acquire) == crate::arch::smp::cpu_index() {
        crate::arch::time::delay_ms(ms);
        return;
    }
    // Blocked, so that its CPU can stop its tick and sleep deeply meanwhile.
    if crate::sched::kthread::current_id() != 0 {
        crate::sched::kthread::sleep_for(ms);
        return;
    }
    let end = crate::arch::time::now_ms() + ms;
    while crate::arch::time::now_ms() < end {
        if !crate::sched::kthread::idle_yield() {
            // Idle time, for the Task Manager's CPU.
            let t0 = crate::arch::time::rdtsc();
            x86_64::instructions::interrupts::enable_and_hlt();
            crate::sched::kthread::woke();
            crate::sched::kthread::note_idle(crate::arch::time::rdtsc().wrapping_sub(t0));
        }
    }
}

impl Ec {
    fn status(self) -> u8 {
        // SAFETY: the EC's command port, from its _CRS; reading it is its status.
        unsafe { Port::<u8>::new(self.command).read() }
    }

    fn wait(self, what: &str, done: impl Fn(u8) -> bool) -> R<()> {
        let end = crate::arch::time::now_us() + EC_TIMEOUT_US;
        let spin = crate::arch::time::now_us() + 2_000;
        while !done(self.status()) {
            let now = crate::arch::time::now_us();
            if now > end {
                return fail(format!("the embedded controller didn't {} (status {:#04x})", what, self.status()));
            }
            // Most answers take well under a millisecond.
            if now < spin { crate::arch::time::delay_us(5) } else { sleep_ms(1) }
        }
        Ok(())
    }

    fn send(self, port: u16, v: u8) -> R<()> {
        self.wait("take a byte", |s| s & EC_IBF == 0)?;
        // SAFETY: the EC's own ports; it said it can take a byte.
        unsafe { Port::<u8>::new(port).write(v) };
        Ok(())
    }

    fn receive(self) -> R<u8> {
        self.wait("answer", |s| s & EC_OBF != 0)?;
        // SAFETY: as above; a byte is waiting.
        Ok(unsafe { Port::<u8>::new(self.data).read() })
    }

    fn read(self, at: u8) -> R<u8> {
        self.send(self.command, 0x80)?;
        self.send(self.data, at)?;
        self.receive()
    }

    fn write(self, at: u8, v: u8) -> R<()> {
        self.send(self.command, 0x81)?;
        self.send(self.data, at)?;
        self.send(self.data, v)?;
        self.wait("take a byte", |s| s & EC_IBF == 0)
    }

    /// The number of a waiting event, if there is one.
    fn query(self) -> R<Option<u8>> {
        if self.status() & EC_SCI == 0 {
            return Ok(None);
        }
        self.send(self.command, 0x84)?;
        Ok(Some(self.receive()?).filter(|q| *q != 0))
    }
}

/// A CPU access of exactly this width (a register may care).
///
/// SAFETY: `p` must be mapped.
unsafe fn load(p: u64, bits: u32) -> u64 {
    let v: u64;
    unsafe {
        match bits {
            8 => core::arch::asm!("movzx {0:e}, byte ptr [{1}]", out(reg) v, in(reg) p, options(nostack, preserves_flags)),
            16 => core::arch::asm!("movzx {0:e}, word ptr [{1}]", out(reg) v, in(reg) p, options(nostack, preserves_flags)),
            32 => core::arch::asm!("mov {0:e}, dword ptr [{1}]", out(reg) v, in(reg) p, options(nostack, preserves_flags)),
            _ => core::arch::asm!("mov {0}, qword ptr [{1}]", out(reg) v, in(reg) p, options(nostack, preserves_flags)),
        }
    }
    v
}

/// SAFETY: `p` must be mapped, and the firmware's to write.
unsafe fn save(p: u64, bits: u32, v: u64) {
    unsafe {
        match bits {
            8 => core::arch::asm!("mov byte ptr [{0}], {1}", in(reg) p, in(reg_byte) v as u8, options(nostack, preserves_flags)),
            16 => core::arch::asm!("mov word ptr [{0}], {1:x}", in(reg) p, in(reg) v, options(nostack, preserves_flags)),
            32 => core::arch::asm!("mov dword ptr [{0}], {1:e}", in(reg) p, in(reg) v, options(nostack, preserves_flags)),
            _ => core::arch::asm!("mov qword ptr [{0}], {1}", in(reg) p, in(reg) v, options(nostack, preserves_flags)),
        }
    }
}

impl Machine {
    /// Where physical memory `addr` is mapped, for the firmware's memory and
    /// device registers. VEILOS's own RAM is refused: no table has business
    /// there, so an address in it is a mistake.
    fn memory(&self, addr: u64, bits: u32) -> R<u64> {
        let end = addr.saturating_add(bits as u64 / 8);
        let page = addr & !0xFFF;
        if crate::mm::memory::is_usable_ram_range(page, page + 0x1000) {
            return fail(format!("memory {:#x} is VEILOS's", addr));
        }
        let at = crate::mm::memory::get_phys_mem_offset().as_u64() + addr;
        if !crate::mm::memory::is_mapped(at) || !crate::mm::memory::is_mapped(at + (end - addr) - 1) {
            return fail(format!("memory {:#x} isn't mapped", addr));
        }
        Ok(at)
    }

    /// PCI configuration space past the first 256 bytes, through MCFG.
    fn extended(&self, addr: u64, bits: u32) -> R<u64> {
        match self.ecam {
            Some((base, first, last)) if (first as u64..=last as u64).contains(&(addr >> 20)) => {
                self.memory(base + addr - ((first as u64) << 20), bits)
            }
            _ => fail(format!("PCI configuration offset {:#x} can't be reached", addr & 0xFFF)),
        }
    }
}

fn function(addr: u64) -> crate::hal::pci::PciAddress {
    crate::hal::pci::PciAddress::new((addr >> 20) as u8, (addr >> 15) as u8 & 0x1F, (addr >> 12) as u8 & 7)
}

impl Host for Machine {
    fn read(&mut self, space: u8, addr: u64, bits: u32) -> R<u64> {
        match space {
            // SAFETY: `memory` checked the mapping and that it isn't ours.
            aml::MEMORY => Ok(unsafe { load(self.memory(addr, bits)?, bits) }),
            // SAFETY: the port the firmware's own code names.
            aml::IO if addr <= 0xFFFF => Ok(unsafe {
                match bits {
                    8 => Port::<u8>::new(addr as u16).read() as u64,
                    16 => Port::<u16>::new(addr as u16).read() as u64,
                    _ => Port::<u32>::new(addr as u16).read() as u64,
                }
            }),
            aml::PCI if addr & 0xFFF >= 0x100 => Ok(unsafe { load(self.extended(addr, bits)?, bits) }),
            aml::PCI => {
                let (f, at) = (function(addr), addr as u8);
                Ok(match bits {
                    8 => f.read_u8(at) as u64,
                    16 => f.read_u16(at) as u64,
                    32 => f.read_u32(at) as u64,
                    _ => f.read_u32(at) as u64 | (f.read_u32(at.wrapping_add(4)) as u64) << 32,
                })
            }
            aml::EC => {
                let Some(ec) = self.ec else { return fail("the embedded controller isn't set up yet") };
                let mut v = 0;
                for i in 0..bits / 8 {
                    v |= (ec.read((addr + i as u64) as u8)? as u64) << (8 * i);
                }
                Ok(v)
            }
            n => fail(format!("address space {} isn't supported", n)),
        }
    }

    fn write(&mut self, space: u8, addr: u64, bits: u32, v: u64) -> R<()> {
        match space {
            // SAFETY: as in `read`.
            aml::MEMORY => unsafe { save(self.memory(addr, bits)?, bits, v) },
            aml::IO if addr <= 0xFFFF => unsafe {
                match bits {
                    8 => Port::<u8>::new(addr as u16).write(v as u8),
                    16 => Port::<u16>::new(addr as u16).write(v as u16),
                    _ => Port::<u32>::new(addr as u16).write(v as u32),
                }
            },
            aml::PCI if addr & 0xFFF >= 0x100 => unsafe { save(self.extended(addr, bits)?, bits, v) },
            aml::PCI => {
                let (f, at) = (function(addr), addr as u8);
                match bits {
                    8 => f.write_u8(at, v as u8),
                    16 => f.write_u16(at, v as u16),
                    32 => f.write_u32(at, v as u32),
                    _ => {
                        f.write_u32(at, v as u32);
                        f.write_u32(at.wrapping_add(4), (v >> 32) as u32);
                    }
                }
            }
            aml::EC => {
                let Some(ec) = self.ec else { return fail("the embedded controller isn't set up yet") };
                for i in 0..bits / 8 {
                    ec.write((addr + i as u64) as u8, (v >> (8 * i)) as u8)?;
                }
            }
            n => return fail(format!("address space {} isn't supported", n)),
        }
        Ok(())
    }

    fn sleep_ms(&mut self, ms: u64) {
        sleep_ms(ms);
    }

    fn stall_us(&mut self, us: u64) {
        crate::arch::time::delay_us(us);
    }

    fn now_us(&mut self) -> u64 {
        crate::arch::time::now_us()
    }

    /// The Global Lock is a word in the FACS: bit 1 taken, bit 0 someone
    /// waits (ACPI 5.2.10.1).
    fn global_lock(&mut self, take: bool) -> R<()> {
        if self.facs == 0 {
            return Ok(());
        }
        let at = crate::mm::memory::get_phys_mem_offset().as_u64() + self.facs + 16;
        // SAFETY: the FACS (64-byte aligned, checked in `start`) is mapped
        // with all physical memory; both sides change this word atomically.
        let word = unsafe { &*(at as *const core::sync::atomic::AtomicU32) };
        if !take {
            let old = word.fetch_and(!3, Ordering::AcqRel);
            if old & 1 != 0 {
                super::power::release_global_lock();
            }
            return Ok(());
        }
        let end = crate::arch::time::now_ms() + 1000;
        loop {
            let old = word.load(Ordering::Acquire);
            let new = (old & !1) | 2 | (old >> 1 & 1);
            if word.compare_exchange(old, new, Ordering::AcqRel, Ordering::Acquire).is_ok() && old & 2 == 0 {
                return Ok(());
            }
            if crate::arch::time::now_ms() > end {
                return fail("the firmware kept the Global Lock");
            }
            sleep_ms(1);
        }
    }

    fn log(&mut self, line: &str) {
        self.lines += 1;
        match self.lines {
            0..=60 => crate::serial_println!("[ACPI] {}", line),
            61 => crate::serial_println!("[ACPI] more, not logged"),
            _ => {}
        }
    }

    fn stack_ok(&mut self) -> bool {
        let here = 0u8;
        // Room left for this method, and an interrupt on top.
        self.stack == 0 || &here as *const u8 as u64 > self.stack + 24 * 1024
    }
}

// -----| General-purpose events |-----

/// The FADT's event registers: (first event, status port, bytes of status;
/// as many bytes of enables follow).
pub struct Gpes {
    blocks: Vec<(u32, u16, u16)>,
}

struct Gpe {
    n: u32,
    method: NodeId,
    level: bool,
    /// Times in a row it was found set.
    streak: u32,
}

impl Gpes {
    fn port(&self, n: u32) -> Option<(Port<u8>, u8)> {
        let &(first, port, _) = self.blocks.iter().find(|b| n >= b.0 && n < b.0 + b.2 as u32 * 8)?;
        Some((Port::new(port + ((n - first) / 8) as u16), 1 << ((n - first) % 8)))
    }

    fn from_fadt(fadt: &[u8]) -> Self {
        let block = |legacy: usize, gas: usize, len: usize| -> Option<(u16, u16)> {
            let n = *fadt.get(len)? as u16 / 2;
            // The 64-bit field when it is there and names a port.
            let port = if fadt.get(gas) == Some(&1) && u64_at(fadt, gas + 4) != 0 { u64_at(fadt, gas + 4) as u16 } else { u32_at(fadt, legacy) as u16 };
            (port != 0 && n != 0).then_some((port, n))
        };
        let mut blocks = Vec::new();
        if let Some((port, n)) = block(80, 220, 92) {
            blocks.push((0, port, n));
        }
        if let Some((port, n)) = block(84, 232, 93) {
            blocks.push((fadt.get(94).copied().unwrap_or(0) as u32, port, n));
        }
        Gpes { blocks }
    }

    /// The enable register with event `n`: its port number.
    pub fn enable_number(&self, n: u32) -> u16 {
        self.blocks.iter().find(|b| n >= b.0 && n < b.0 + b.2 as u32 * 8).map_or(0, |b| b.1 + b.2 + ((n - b.0) / 8) as u16)
    }

    pub fn enable_port(&self, n: u32) -> Option<(Port<u8>, u8)> {
        let (_, bit) = self.port(n)?;
        Some((Port::new(self.enable_number(n)), bit))
    }

    /// Every enable register's port.
    pub fn enable_ports(&self) -> Vec<u16> {
        self.blocks.iter().flat_map(|b| (0..b.2).map(move |i| b.1 + b.2 + i)).collect()
    }

    /// The events whose bit is on in the registers `skip` lengths in.
    fn bits(&self, skip: u16) -> Vec<u32> {
        let mut v = Vec::new();
        for &(first, port, len) in &self.blocks {
            for i in 0..len {
                // SAFETY: registers the FADT names; reading changes nothing.
                let byte = unsafe { Port::<u8>::new(port + len * skip + i).read() };
                v.extend((0..8).filter(|b| byte & 1 << b != 0).map(|b| first + i as u32 * 8 + b));
            }
        }
        v
    }

    pub fn set(&self) -> Vec<u32> {
        self.bits(0)
    }

    pub fn enabled(&self) -> Vec<u32> {
        self.bits(1)
    }

    pub fn is_set(&self, n: u32) -> bool {
        // SAFETY: a status register the FADT names.
        self.port(n).is_some_and(|(mut p, bit)| unsafe { p.read() } & bit != 0)
    }

    pub fn clear(&self, n: u32) {
        if let Some((mut p, bit)) = self.port(n) {
            // SAFETY: as above; writing 1 clears that bit alone.
            unsafe { p.write(bit) };
        }
    }
}

/// This PC's event registers (none without an FADT).
pub fn gpes() -> Gpes {
    crate::arch::smp::acpi_table(b"FACP").map(table).map_or(Gpes { blocks: Vec::new() }, Gpes::from_fadt)
}

/// The PCI devices with a `_PRW`: where (device and function of each step
/// from bus 0), the event that carries their wake signal, and the deepest
/// sleep it works from.
static WAKERS: Mutex<Vec<(Vec<(u8, u8)>, u32, u8)>> = Mutex::new(Vec::new());

/// The events that say the PCI device at `path`, or a bridge above it, wants
/// the PC awake, and that work in S3.
pub fn wake_events(path: &[(u8, u8)]) -> Vec<u32> {
    let mut v: Vec<u32> = WAKERS.lock().iter().filter(|w| w.2 >= 3 && path.starts_with(&w.0)).map(|w| w.1).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Read every PCI device's `_PRW`.
fn find_wakers(i: &mut Interp<Machine>) {
    let mut found = Vec::new();
    for n in 0..i.node_count() {
        if !i.is_device(n) || i.child(n, "_PRW").is_none() {
            continue;
        }
        // Up to the PCI root, an `_ADR` at each step.
        let (mut at, mut path, mut root) = (n, Vec::new(), false);
        while at != 0 && path.len() < 16 {
            if i.has_id(at, "PNP0A08") || i.has_id(at, "PNP0A03") {
                root = true;
                break;
            }
            let Some(Ok(Object::Int(adr))) = i.call(at, "_ADR", &[]) else { break };
            path.push(((adr >> 16) as u8, adr as u8));
            at = i.parent(at);
        }
        if !root || path.is_empty() {
            continue;
        }
        path.reverse();
        if let Some(Ok(Object::Pkg(p))) = i.call(n, "_PRW", &[]) {
            if let [Object::Int(event), Object::Int(deepest), ..] = p.borrow()[..] {
                found.push((path, event as u32, deepest as u8));
            }
        }
    }
    let mut events: Vec<u32> = found.iter().map(|w| w.1).collect();
    events.sort_unstable();
    events.dedup();
    crate::serial_println!("[ACPI] {} PCI device(s) may wake the PC, by events {:x?}", found.len(), events);
    *WAKERS.lock() = found;
}

// -----| The thread |-----

/// A table's bytes, from its physical address.
fn table(addr: u64) -> &'static [u8] {
    let at = crate::mm::memory::get_phys_mem_offset().as_u64() + addr;
    // SAFETY: a table the RSDP leads to, mapped with all physical memory (at
    // any alignment); its length is in its header.
    unsafe {
        let len = core::ptr::read_unaligned((at + 4) as *const u32) as usize;
        core::slice::from_raw_parts(at as *const u8, len.min(4 << 20))
    }
}

fn u32_at(t: &[u8], at: usize) -> u32 {
    t.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_at(t: &[u8], at: usize) -> u64 {
    u32_at(t, at) as u64 | (u32_at(t, at + 4) as u64) << 32
}

/// The event that opening the lid wakes the PC by, during a sleep it may.
static LID_WAKES: Mutex<Option<u32>> = Mutex::new(None);

pub fn lid_wake() -> Option<u32> {
    *LID_WAKES.lock()
}

/// Start the thread (once, when the desktop starts).
pub fn start() {
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire);
    let cpu = if online & !1 != 0 { 63 - (online & !1).leading_zeros() as usize } else { 0 };
    crate::sched::kthread::spawn_on(cpu, "acpi", || {
        let why = run();
        crate::serial_println!("[ACPI] {}", why);
        update(|s| s.state = why);
    });
}

/// Everything the thread does. Returns why it ended.
fn run() -> String {
    crate::gfx::backlight::init();
    let Some(fadt) = crate::arch::smp::acpi_table(b"FACP").map(table) else { return String::from("no ACPI") };
    let dsdt = match u64_at(fadt, 140) {
        0 => u32_at(fadt, 40) as u64,
        a => a,
    };
    if dsdt == 0 {
        return String::from("no DSDT");
    }
    let facs = match u32_at(fadt, 36) as u64 {
        0 => u64_at(fadt, 132),
        a => a,
    };
    let ecam = crate::arch::smp::acpi_table(b"MCFG").map(table).filter(|t| t.len() >= 60).map(|t| (u64_at(t, 44), t[54], t[55]));
    // Held until everything is set up: a sleep asked for meanwhile waits.
    let mut held = FIRMWARE.lock();
    let stack = this_stack();
    let machine = Machine { ec: None, ecam, facs: if facs % 64 == 0 { facs } else { 0 }, stack, lines: 0 };
    let mut i = Interp::new(machine);
    let mut tables = alloc::vec![dsdt];
    tables.extend(crate::arch::smp::acpi_tables().into_iter().filter(|t| table(*t).starts_with(b"SSDT")));
    for t in &tables {
        let bytes = table(*t);
        if let Err(e) = i.load(bytes) {
            i.host.log(&format!("a table of {} bytes: {}", bytes.len(), e.0));
        }
    }
    crate::serial_println!("[ACPI] {} table(s), {} objects, {} problem(s)", tables.len(), i.node_count(), i.problems);

    find_wakers(&mut i);

    // Only a laptop has any of these.
    let has = |i: &mut Interp<Machine>, id: &str| (0..i.node_count()).any(|n| i.is_device(n) && i.has_id(n, id));
    let laptop = ["PNP0C0A", "PNP0C0D", "PNP0C09"].iter().any(|id| has(&mut i, id));
    let light = crate::gfx::backlight::present();
    let zoned = zones::present(&i);
    let sleeps = i.find(PTS).is_some() || i.find(WAK).is_some();
    if !laptop && !light && !zoned && !sleeps {
        return String::from("no battery, lid, embedded controller or thermal zone");
    }
    update(|s| s.state = String::from("starting"));
    let mut p = Pc::new(i, fadt);
    if laptop || zoned || sleeps {
        p.start(laptop);
    }
    let zoned = !p.zones.is_empty();
    let every = p.zones.every_ms();
    *held = Some(Held(p));
    drop(held);
    if !laptop && !light && !zoned {
        return String::from("no battery, lid, embedded controller or thermal zone; its sleep methods are run");
    }
    update(|s| s.state = String::from("running"));
    loop {
        // Busy: the PC is going to sleep.
        if let Some(mut held) = FIRMWARE.try_lock() {
            if let Some(Held(p)) = held.as_mut() {
                p.i.host.stack = this_stack();
                p.tick();
            }
        }
        if laptop || light {
            sleep_ms(100);
        } else {
            let until = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + every;
            crate::sched::kthread::block(Some(until));
        }
    }
}

// -----| The interpreter, for the thread and for sleep |-----

/// The interpreter shares parts of itself with itself by `Rc`, never with
/// anything outside: whoever holds FIRMWARE has all of it.
struct Held(Pc);
unsafe impl Send for Held {}

static FIRMWARE: Mutex<Option<Held>> = Mutex::new(None);

const PTS: &str = "\\_PTS";
const WAK: &str = "\\_WAK";

/// The running thread's stack: its lowest address (0: a CPU's first one).
fn this_stack() -> u64 {
    crate::sched::kthread::current_stack().map_or(0, |s| s.0)
}

/// Do `f` while no firmware code runs, and none starts. None if some does.
pub fn while_idle<T>(f: impl FnOnce() -> T) -> Option<T> {
    let _held = FIRMWARE.try_lock()?;
    Some(f())
}

/// The firmware's code, held for a sleep.
pub struct ForSleep(MutexGuard<'static, Option<Held>>);

/// Before a sleep: once nothing of the firmware's runs, keep it so.
pub fn hold_for_sleep() -> Result<ForSleep, String> {
    let end = crate::arch::time::now_ms() + 12_000;
    loop {
        if let Some(held) = FIRMWARE.try_lock() {
            return Ok(ForSleep(held));
        }
        if crate::arch::time::now_ms() > end {
            return Err(String::from("the firmware's own code is still running"));
        }
        sleep_ms(1);
    }
}

impl ForSleep {
    /// Tell the firmware the PC goes to sleep: `_PTS(3)`, once the devices
    /// have stopped.
    pub fn going(&mut self) {
        self.lid_wakes(true);
        self.run(PTS);
    }

    /// Tell it the PC is awake, or stayed awake after `going`: `_WAK(3)`,
    /// before the devices start.
    pub fn awake(&mut self) {
        self.run(WAK);
        self.lid_wakes(false);
        if let Some(Held(p)) = self.0.as_mut() {
            // Closed or open meanwhile, and the charger.
            p.next_lid = 0;
            p.next_charger = 0;
            p.zones.slept();
            p.next_zones = 0;
        }
    }

    /// Let opening the lid wake the PC, where the firmware has an event for
    /// that (`_PRW`), or no longer. `_DSW`, or before it `_PSW`, tells the
    /// embedded controller.
    fn lid_wakes(&mut self, on: bool) {
        let was = LID_WAKES.lock().take();
        let Some(Held(p)) = self.0.as_mut() else { return };
        let Some(lid) = p.lid else { return };
        if on && !(crate::sys::idle::lid_may_wake() && crate::sys::sleeptest::round().is_none()) || !on && was.is_none() {
            return;
        }
        p.i.host.stack = this_stack();
        let event = match p.i.call(lid, "_PRW", &[]) {
            Some(Ok(Object::Pkg(v))) => match v.borrow()[..] {
                [Object::Int(event), Object::Int(deepest), ..] if deepest >= 3 => event as u32,
                _ => return,
            },
            _ => return,
        };
        if on {
            // What the controller still has to say would wake it at once.
            p.poll_ec();
        }
        let told = p
            .i
            .call(lid, "_DSW", &[Object::Int(on as u64), Object::Int(0), Object::Int(if on { 3 } else { 0 })])
            .or_else(|| p.i.call(lid, "_PSW", &[Object::Int(on as u64)]));
        if let Some(Err(e)) = told {
            crate::serial_println!("[ACPI] the lid can't wake the PC: {}", e.0);
            return;
        }
        if on {
            *LID_WAKES.lock() = Some(event);
        }
    }

    fn run(&mut self, name: &str) {
        let Some(Held(p)) = self.0.as_mut() else { return };
        let Some(id) = p.i.find(name) else { return };
        p.i.host.stack = this_stack();
        ALONE.store(crate::arch::smp::cpu_index(), Ordering::Release);
        let t = crate::arch::time::now_ms();
        let r = p.i.run(id, &[Object::Int(3)]);
        ALONE.store(usize::MAX, Ordering::Release);
        let took = crate::arch::time::now_ms().saturating_sub(t);
        match r {
            // _WAK's answer: why it didn't sleep, if it didn't.
            Ok(Object::Pkg(v)) if v.borrow().first().and_then(|o| o.as_int()).is_some_and(|v| v != 0) => {
                crate::serial_println!("[ACPI] {}(3): {} ms; it says {:#x}", name, took, v.borrow()[0].as_int().unwrap_or(0));
            }
            Ok(_) => crate::serial_println!("[ACPI] {}(3): {} ms", name, took),
            Err(e) => crate::serial_println!("[ACPI] {}(3): {} ms: {}", name, took, e.0),
        }
    }
}

/// The devices found, and the interpreter that reads them.
struct Pc {
    i: Interp<Machine>,
    gpes: Gpes,
    events: Vec<Gpe>,
    ec: Option<(NodeId, Option<u32>)>,
    battery: Vec<NodeId>,
    charger: Vec<NodeId>,
    lid: Option<NodeId>,
    next_lid: u64,
    next_charger: u64,
    next_battery: u64,
    /// The charge last warned about, until it charges.
    warned: bool,
    /// Errors in a row reading the battery: said once.
    failing: bool,
    ec_errors: u32,
    zones: Zones,
    next_zones: u64,
}

impl Pc {
    fn new(i: Interp<Machine>, fadt: &[u8]) -> Self {
        Pc {
            i,
            gpes: Gpes::from_fadt(fadt),
            events: Vec::new(),
            ec: None,
            battery: Vec::new(),
            charger: Vec::new(),
            lid: None,
            next_lid: 0,
            next_charger: 0,
            next_battery: 0,
            warned: false,
            failing: false,
            ec_errors: 0,
            zones: Zones::default(),
            next_zones: 0,
        }
    }

    fn start(&mut self, laptop: bool) {
        self.i.start();
        self.start_ec();
        self.zones = Zones::find(&mut self.i);
        for z in self.zones.info(&self.i) {
            crate::serial_println!("[ACPI] thermal zone {}", super::cooling::describe(&z).join(";"));
        }
        if !laptop {
            return;
        }
        self.battery = self.i.devices("PNP0C0A");
        self.charger = self.i.devices("ACPI0003");
        self.lid = self.i.devices("PNP0C0D").first().copied();
        self.find_events();
        let names = |i: &Interp<Machine>, v: &[NodeId]| v.iter().map(|n| i.path_of(*n)).collect::<Vec<_>>().join(" ");
        let lid: Vec<NodeId> = self.lid.into_iter().collect();
        crate::serial_println!(
            "[ACPI] battery [{}], charger [{}], lid [{}], events {:x?}",
            names(&self.i, &self.battery), names(&self.i, &self.charger), names(&self.i, &lid),
            self.events.iter().map(|e| e.n).collect::<Vec<_>>()
        );
        let has = !self.battery.is_empty();
        update(|s| s.has_battery = has);
        crate::drivers::touchpad::start(crate::drivers::touchpad::firmware::find(&mut self.i, |l| crate::serial_println!("[ACPI] I2C input {}", l)));
    }

    /// The embedded controller: its ports from `_CRS`, then `_REG` tells the
    /// firmware's code it can be used.
    fn start_ec(&mut self) {
        let Some(node) = self.i.devices("PNP0C09").first().copied() else { return };
        let name = self.i.path_of(node);
        let ports = match self.i.call(node, "_CRS", &[]) {
            Some(Ok(Object::Buf(b))) => io_ports(&b.borrow()),
            _ => Vec::new(),
        };
        let [data, command] = ports[..] else {
            crate::serial_println!("[ACPI] {}: no ports in its _CRS", name);
            return;
        };
        let ec = Ec { data, command };
        if ec.status() == 0xFF {
            crate::serial_println!("[ACPI] {}: nothing answers at ports {:#x}/{:#x}", name, data, command);
            return;
        }
        // A byte left from before belongs to nobody.
        if ec.status() & EC_OBF != 0 {
            let _ = ec.receive();
        }
        let gpe = match self.i.call(node, "_GPE", &[]) {
            Some(Ok(Object::Int(n))) => Some(n as u32),
            _ => None,
        };
        self.i.host.ec = Some(ec);
        if let Some(Err(e)) = self.i.call(node, "_REG", &[Object::Int(aml::EC as u64), Object::Int(1)]) {
            crate::serial_println!("[ACPI] {}._REG: {}", name, e.0);
        }
        self.ec = Some((node, gpe));
        let text = format!("{} at ports {:#x}/{:#x}, event {:x?}", name, data, command, gpe);
        crate::serial_println!("[ACPI] embedded controller {}", text);
        update(|s| s.ec = text);
    }

    /// The events with a method, but for the EC's own and those that wake.
    fn find_events(&mut self) {
        let mut skip: Vec<u32> = self.ec.and_then(|e| e.1).into_iter().collect();
        for n in 0..self.i.node_count() {
            if !self.i.is_device(n) {
                continue;
            }
            if let Some(Ok(Object::Pkg(p))) = self.i.call(n, "_PRW", &[]) {
                if let Some(Object::Int(g)) = p.borrow().first() {
                    skip.push(*g as u32);
                }
            }
        }
        let Some(root) = self.i.find("\\_GPE") else { return };
        for (name, method) in self.i.children(root) {
            let level = match &name[..2] {
                b"_L" => true,
                b"_E" => false,
                _ => continue,
            };
            let Some(n) = core::str::from_utf8(&name[2..]).ok().and_then(|s| u32::from_str_radix(s, 16).ok()) else { continue };
            if skip.contains(&n) || self.gpes.port(n).is_none() {
                continue;
            }
            // From before VEILOS: not news.
            self.gpes.clear(n);
            self.events.push(Gpe { n, method, level, streak: 0 });
        }
    }

    fn tick(&mut self) {
        self.poll_ec();
        self.poll_events();
        for (node, code) in self.i.take_notifies() {
            self.notified(node, code);
        }
        let now = crate::arch::time::now_ms();
        if now >= self.next_lid {
            self.next_lid = now + 1000;
            self.read_lid();
        }
        if now >= self.next_charger {
            self.next_charger = now + 5000;
            self.read_charger();
        }
        if now >= self.next_battery {
            self.next_battery = now + 15_000;
            self.read_battery();
        }
        if now >= self.next_zones && !self.zones.is_empty() {
            self.next_zones = now + self.zones.every_ms();
            self.zones.tick(&mut self.i);
            super::cooling::zones_read(self.zones.info(&self.i));
        }
        let steps = BRIGHTNESS_KEYS.swap(0, Ordering::AcqRel);
        crate::gfx::backlight::tick(steps);
    }

    fn poll_ec(&mut self) {
        let (Some((node, gpe)), Some(ec)) = (self.ec, self.i.host.ec) else { return };
        // A few at most: one that never stops mustn't hold the thread.
        for _ in 0..8 {
            match ec.query() {
                Ok(Some(q)) => {
                    let name = format!("_Q{:02X}", q);
                    match self.i.call(node, &name, &[]) {
                        Some(Ok(_)) => {}
                        Some(Err(e)) => self.i.host.log(&format!("{}: {}", name, e.0)),
                        None => self.i.host.log(&format!("the embedded controller sent {:#04x}, which has no method", q)),
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    self.ec_errors += 1;
                    if self.ec_errors <= 5 {
                        self.i.host.log(&e.0);
                    }
                    break;
                }
            }
        }
        if let Some(g) = gpe {
            if self.gpes.is_set(g) {
                self.gpes.clear(g);
            }
        }
    }

    fn poll_events(&mut self) {
        let mut events = core::mem::take(&mut self.events);
        events.retain_mut(|e| {
            if !self.gpes.is_set(e.n) {
                e.streak = 0;
                return true;
            }
            if !e.level {
                self.gpes.clear(e.n);
            }
            if let Err(x) = self.i.run(e.method, &[]) {
                self.i.host.log(&format!("event {:#x}: {}", e.n, x.0));
            }
            if e.level {
                self.gpes.clear(e.n);
            }
            e.streak += 1;
            if e.streak == 50 {
                crate::serial_println!("[ACPI] event {:#x} never stops: ignored from now on", e.n);
            }
            e.streak < 50
        });
        self.events = events;
    }

    fn notified(&mut self, node: NodeId, code: u64) {
        if self.battery.contains(&node) || self.charger.contains(&node) {
            self.next_battery = 0;
            self.next_charger = 0;
        } else if self.lid == Some(node) {
            self.next_lid = 0;
        } else if code == 0x80 && self.i.has_id(node, "PNP0C0C") {
            super::power::press_button();
        } else if self.zones.notified(&mut self.i, node, code) {
            self.next_zones = 0;
        } else if code == 0x86 || code == 0x87 {
            // A display output: brighter, dimmer.
            BRIGHTNESS_KEYS.fetch_add(if code == 0x86 { 1 } else { -1 }, Ordering::AcqRel);
        } else {
            let p = self.i.path_of(node);
            self.i.host.log(&format!("{} was told {:#x}", p, code));
        }
    }

    fn read_lid(&mut self) {
        let Some(Some(Ok(Object::Int(v)))) = self.lid.map(|n| self.i.call(n, "_LID", &[])) else { return };
        let open = v != 0;
        let was = status().lid_open;
        if was == Some(open) {
            return;
        }
        update(|s| s.lid_open = Some(open));
        crate::serial_println!("[ACPI] lid {}", if open { "open" } else { "closed" });
        // Only a lid seen open can close: one that always reads closed (a
        // sensor that means something else) must not black out the screen.
        if was == Some(true) {
            LID_CLOSED.store(true, Ordering::Release);
            crate::gfx::backlight::set_off(true);
        } else {
            // Opened: someone is there.
            crate::security::users::note_input();
            crate::gfx::backlight::set_off(false);
        }
    }

    fn read_charger(&mut self) {
        let mut on = None;
        for n in self.charger.clone() {
            if let Some(Ok(Object::Int(v))) = self.i.call(n, "_PSR", &[]) {
                on = Some(on.unwrap_or(false) || v != 0);
            }
        }
        if on.is_some() && status().ac != on {
            crate::serial_println!("[ACPI] charger {}", if on == Some(true) { "plugged in" } else { "not plugged in" });
            update(|s| s.ac = on);
            self.next_battery = 0;
        }
    }

    fn read_battery(&mut self) {
        let mut total: Option<Battery> = None;
        for n in self.battery.clone() {
            // _STA bit 4: a battery is in its slot.
            if self.i.status(n) & 0x10 == 0 {
                continue;
            }
            match self.one_battery(n) {
                Ok(b) => {
                    total = Some(match total {
                        None => b,
                        Some(t) => together(t, b),
                    })
                }
                Err(e) => {
                    if !self.failing {
                        self.failing = true;
                        let p = self.i.path_of(n);
                        crate::serial_println!("[ACPI] {}: {}", p, e.0);
                    }
                    return;
                }
            }
        }
        self.failing = false;
        let was = status().battery;
        if let Some(b) = &total {
            if was.is_none() {
                crate::serial_println!(
                    "[ACPI] battery {}%: {} of {} {}h (new: {}), rate {}, {} mV, charging {}, discharging {}, '{}'",
                    b.percent, b.remaining, b.full, b.unit, b.design, b.rate, b.millivolts, b.charging, b.discharging, b.model
                );
            }
            // Once as it runs down past 10%.
            if !b.discharging {
                self.warned = false;
            } else if b.percent <= 10 && !self.warned {
                self.warned = true;
                LOW_BATTERY.store(b.percent.max(1), Ordering::Release);
            }
        }
        update(|s| s.battery = total);
    }

    fn one_battery(&mut self, n: NodeId) -> R<Battery> {
        // _BIX is _BIF with a revision in front and a cycle count inside.
        let (info, first, model) = match self.i.call(n, "_BIX", &[]) {
            Some(Ok(o)) => (o, 1, 16),
            _ => (self.i.call(n, "_BIF", &[]).unwrap_or_else(|| fail("no _BIF"))?, 0, 9),
        };
        let state = self.i.call(n, "_BST", &[]).unwrap_or_else(|| fail("no _BST"))?;
        let (Object::Pkg(info), Object::Pkg(state)) = (info, state) else { return fail("_BIF or _BST gave no package") };
        let (info, state) = (info.borrow(), state.borrow());
        // 0xFFFFFFFF: not known.
        let num = |v: &[Object], i: usize| v.get(i).and_then(|o| o.as_int()).map(|v| v as u32).filter(|v| *v != u32::MAX).unwrap_or(0);
        let flags = num(&state, 0);
        let mut b = Battery {
            percent: 0,
            charging: flags & 2 != 0,
            discharging: flags & 1 != 0,
            minutes: None,
            rate: num(&state, 1),
            remaining: num(&state, 2),
            full: num(&info, first + 2),
            design: num(&info, first + 1),
            millivolts: num(&state, 3),
            unit: if num(&info, first) == 0 { "mW" } else { "mA" },
            model: info.get(model).and_then(|o| o.text()).map(|s| String::from(s.trim())).unwrap_or_default(),
        };
        // Some firmware gives a rate as a negative 16-bit number.
        if b.rate > 0x7FFF_FFFF {
            b.rate = b.rate.wrapping_neg();
        }
        if b.full == 0 {
            b.full = b.design;
        }
        finish(&mut b);
        Ok(b)
    }
}

/// The percentage and time from the rest.
fn finish(b: &mut Battery) {
    b.percent = if b.full == 0 { 0 } else { (b.remaining as u64 * 100 / b.full as u64).min(100) as u8 };
    let left = if b.charging { b.full.saturating_sub(b.remaining) } else { b.remaining };
    b.minutes = ((b.charging || b.discharging) && b.rate > 0).then(|| (left as u64 * 60 / b.rate as u64) as u32).filter(|m| *m < 100 * 60);
}

/// Two batteries as one.
fn together(mut a: Battery, b: Battery) -> Battery {
    a.charging |= b.charging;
    a.discharging |= b.discharging;
    a.rate += b.rate;
    a.remaining += b.remaining;
    a.full += b.full;
    a.design += b.design;
    finish(&mut a);
    a
}

/// The I/O ports a resource template lists, in order (the first of each range).
fn io_ports(b: &[u8]) -> Vec<u16> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < b.len() {
        let tag = b[at];
        if tag & 0x80 != 0 {
            // A large item: two bytes of length.
            let Some(n) = b.get(at + 1..at + 3) else { break };
            at += 3 + u16::from_le_bytes([n[0], n[1]]) as usize;
            continue;
        }
        let word = |i: usize| b.get(at + i..at + i + 2).map(|w| u16::from_le_bytes([w[0], w[1]]));
        match tag >> 3 {
            0x08 => out.extend(word(2)),
            0x09 => out.extend(word(1)),
            0x0F => break,
            _ => {}
        }
        at += 1 + (tag & 7) as usize;
    }
    out
}
