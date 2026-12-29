// =============================================================================
// VEILOS: xHCI host controller (USB 1.1/2.0/3.x)
// =============================================================================
//
// One `Controller` per xHCI function. Start-up: take it from the firmware
// (USB legacy support capability: the BIOS keeps emulating a PS/2 keyboard
// through SMIs until asked), reset it, give it a device context array,
// scratchpad pages, a command ring and one event ring, and run it. Then each
// root port with something connected is reset, given a slot, addressed and
// configured (`enumerate`).
//
// All DMA memory comes from memory::DmaRegion (below 4 GiB, contiguous,
// zeroed). Rings are one page: 255 TRBs and a link TRB back to the start.
//
// Events: `process_events` reads the event ring when a command or transfer
// waits for its completion (it spins), and from the controller's interrupt
// (MSI, else MSI-X, to the BSP: `interrupt`) for keyboard and mouse reports
// and hot-plug. A controller without either, or a machine without a LAPIC,
// is polled from the BSP's timer tick instead (`poll_all`, every 1 ms). With
// the interrupt, the tick still looks every 10 ms, in case an interrupt came
// while the controller was busy and its events were read without the
// interrupter being re-armed.

use alloc::{format, string::String, sync::Arc, vec, vec::Vec};
use spin::Mutex;

use crate::mm::memory::DmaRegion;

use super::{Endpoint, Interface, Setup};

const RING_TRBS: usize = 256;
const EVENT_TRBS: usize = 256;

// TRB types.
const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_EP: u32 = 12;
const TRB_EVALUATE_CTX: u32 = 13;
const TRB_RESET_EP: u32 = 14;
const TRB_STOP_EP: u32 = 15;
const TRB_SET_TR_DEQUEUE: u32 = 16;
const TRB_DISABLE_SLOT: u32 = 10;
const EV_PORT_STATUS: u32 = 34;
const EV_TRANSFER: u32 = 32;
const EV_COMMAND: u32 = 33;

// TRB control bits.
const TRB_CYCLE: u32 = 1 << 0;
const TRB_TC: u32 = 1 << 1; // link: toggle cycle
const TRB_ISP: u32 = 1 << 2;
const TRB_CH: u32 = 1 << 4;
const TRB_IOC: u32 = 1 << 5;
const TRB_IDT: u32 = 1 << 6;

// Completion codes.
pub const CC_SUCCESS: u8 = 1;
pub const CC_STALL: u8 = 6;
pub const CC_SHORT_PACKET: u8 = 13;

// PORTSC bits.
const PORT_CCS: u32 = 1 << 0;
const PORT_PED: u32 = 1 << 1;
const PORT_PR: u32 = 1 << 4;
const PORT_PP: u32 = 1 << 9;
const PORT_PRC: u32 = 1 << 21;
const PORT_LWS: u32 = 1 << 16;
/// The link's state: 0 in use (U0), 3 suspended (U3).
const PORT_PLS: u32 = 0xF << 5;
const PORT_CHANGES: u32 = 0x7F << 17;
/// Wake when something is plugged in or out, or draws too much.
const PORT_WAKE_ON: u32 = 0b111 << 25;
/// Write-1-to-clear change bits, PED (writing 1 disables the port), PR and
/// LWS: what a read-modify-write of PORTSC must not write back.
const PORT_WRITE_MASK: u32 = !(PORT_PED | PORT_PR | (1 << 16) | (0x7F << 17));

/// Memory for as long as the controller runs.
fn dma(bytes: usize) -> Option<(u64, *mut u8)> {
    DmaRegion::new(bytes).map(|r| r.leak())
}

// -----| rings |-----

/// A producer ring (the command ring, or one endpoint's transfer ring).
struct Ring {
    /// Its memory, given back with it.
    _mem: DmaRegion,
    phys: u64,
    trbs: *mut u32,
    enqueue: usize,
    cycle: bool,
}

impl Ring {
    fn new() -> Option<Self> {
        let mem = DmaRegion::new(RING_TRBS * 16)?;
        let phys = mem.phys();
        let ring = Self { phys, trbs: mem.as_mut_ptr(), _mem: mem, enqueue: 0, cycle: true };
        // The last TRB links back to the first and toggles the cycle state.
        ring.write(RING_TRBS - 1, phys, 0, TRB_LINK << 10 | TRB_TC);
        Some(ring)
    }

    fn write(&self, i: usize, param: u64, status: u32, control: u32) {
        unsafe {
            let t = self.trbs.add(i * 4);
            t.write_volatile(param as u32);
            t.add(1).write_volatile((param >> 32) as u32);
            t.add(2).write_volatile(status);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            // The control word (with the cycle bit) last: it hands the TRB over.
            t.add(3).write_volatile(control);
        }
    }

    /// Queue a TRB; returns its physical address.
    fn push(&mut self, param: u64, status: u32, control: u32) -> u64 {
        let at = self.phys + (self.enqueue * 16) as u64;
        let control = (control & !TRB_CYCLE) | self.cycle as u32;
        self.write(self.enqueue, param, status, control);
        self.enqueue += 1;
        if self.enqueue == RING_TRBS - 1 {
            // Hand the link TRB over too (chained if this TD continues).
            let chain = control & TRB_CH;
            self.write(RING_TRBS - 1, self.phys, 0, TRB_LINK << 10 | TRB_TC | chain | self.cycle as u32);
            self.enqueue = 0;
            self.cycle = !self.cycle;
        }
        at
    }

    /// Where the next TRB goes, with the cycle state (for Set TR Dequeue).
    fn dequeue_pointer(&self) -> u64 {
        self.phys + (self.enqueue * 16) as u64 | self.cycle as u64
    }
}

/// The consumer side of the controller's event ring.
struct EventRing {
    phys: u64,
    trbs: *mut u32,
    dequeue: usize,
    cycle: bool,
}

impl EventRing {
    fn next(&mut self) -> Option<[u32; 4]> {
        let t = unsafe { self.trbs.add(self.dequeue * 4) };
        let control = unsafe { t.add(3).read_volatile() };
        if (control & 1 != 0) != self.cycle {
            return None;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let ev = unsafe { [t.read_volatile(), t.add(1).read_volatile(), t.add(2).read_volatile(), control] };
        self.dequeue += 1;
        if self.dequeue == EVENT_TRBS {
            self.dequeue = 0;
            self.cycle = !self.cycle;
        }
        Some(ev)
    }
}

// -----| devices |-----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HidKind {
    Keyboard,
    Mouse,
    /// Not HID: a hub's status-change endpoint (a bitmap of ports that changed).
    Hub,
    /// Not HID: a Bluetooth adapter's HCI event endpoint (bt.rs).
    Bluetooth,
    /// Not HID: a Bluetooth adapter's bulk-IN endpoint, ACL data (bt.rs).
    BluetoothAcl,
}

/// An interrupt-IN endpoint delivering reports.
struct HidEndpoint {
    /// What `buf` is in, given back with it.
    _mem: DmaRegion,
    dci: u8,
    kind: HidKind,
    buf_phys: u64,
    buf: *mut u8,
    len: usize,
    /// The keyboard's previous report (for key-up/key-down).
    last: [u8; 8],
    /// Its interface, and the lock lights last sent to it (0xFF: none yet).
    iface: u8,
    lights: u8,
    /// Non-zero: the last transfer failed with this completion code and the
    /// endpoint waits for `service` to reset it.
    failed: u8,
    /// A mouse read in its own report format: where things are in it. None:
    /// the boot format.
    layout: Option<super::hid_report::Mouse>,
    /// Its reports aren't in the format expected (a mouse read in the boot
    /// format, about to sleep).
    ignore: bool,
}

/// What a finished transfer reported: completion code, bytes not
/// transferred, and the TRB the event names.
#[derive(Clone, Copy)]
struct Done {
    cc: u8,
    remaining: u32,
    trb: u64,
}

struct Slot {
    /// The device's context and the input context, given back with it. Only
    /// once the controller has let go of the slot (`remove`, `restart`).
    _mem: [DmaRegion; 2],
    at: Attach,
    dev_ctx: *mut u8,
    in_phys: u64,
    in_ctx: *mut u8,
    rings: [Option<Ring>; 32],
    done: [Option<Done>; 32],
    hid: Vec<HidEndpoint>,
    /// A hub: its ports, USB 3 or not, and the ports its status-change
    /// endpoint has reported (bit n = port n), for `service_hotplug`.
    hub: Option<(u8, bool)>,
    hub_changes: u32,
    /// Its configuration says it can wake the PC.
    can_wake: bool,
}

impl Slot {
    /// The device is gone: so are the keys held on it.
    fn release_keys(&mut self) {
        for h in self.hid.iter_mut().filter(|h| h.kind == HidKind::Keyboard) {
            super::hid::keyboard_gone(&mut h.last);
        }
    }
}

/// A mass-storage interface found while enumerating; attached once the
/// controller is unlocked (mounting it reads through the controller).
pub struct MscFound {
    pub slot: u8,
    /// The slot's generation: a removed device's slot id can be reused, and
    /// its disk must then stop talking to whatever got it.
    pub generation: u32,
    pub interface: u8,
    pub bulk_in: Endpoint,
    pub bulk_out: Endpoint,
    /// Where it is plugged in ("3", "3.2"): a disk that comes back there
    /// after sleep is the same disk.
    pub path: String,
}

/// A Bluetooth adapter (HCI over USB: class E0, subclass 1, protocol 1),
/// its event endpoint already running; handed to bt.rs.
pub struct BtFound {
    pub slot: u8,
    pub generation: u32,
    pub interface: u8,
    pub vendor: u16,
    pub product: u16,
    /// Its bulk-OUT endpoint (DCI) for ACL data, if it has one.
    pub acl_out: Option<u8>,
}

/// Where a device hangs: which root port, through which hubs, at what speed.
#[derive(Clone, Copy)]
struct Attach {
    root_port: u8,
    /// xHCI route string: the hub port at each tier below the root, 4 bits each.
    route: u32,
    /// Hubs between the root port and this device.
    tier: u8,
    /// xHCI speed: 1 full, 2 low, 3 high, 4+ SuperSpeed.
    speed: u8,
    /// A low/full-speed device behind a high-speed hub: that hub's slot and
    /// port (its transaction translator).
    tt: Option<(u8, u8)>,
    /// The hub slot and port it is plugged into (slot 0: a root port).
    parent: (u8, u8),
}

impl Attach {
    /// "3" for root port 3, "3.2.1" behind hubs.
    fn path(&self) -> String {
        let mut s = format!("{}", self.root_port);
        for t in 0..self.tier {
            s += &format!(".{}", (self.route >> (4 * t)) & 0xF);
        }
        s
    }
}

// Hub class requests (USB 2.0 11.24, USB 3.2 10.14).
const HUB_PORT_RESET: u16 = 4;
const HUB_PORT_POWER: u16 = 8;
const HUB_C_PORT_CONNECTION: u16 = 16;
const HUB_C_PORT_RESET: u16 = 20;
const HUB_C_PORT_LINK_STATE: u16 = 25;
const HUB_C_BH_PORT_RESET: u16 = 29;

pub struct Controller {
    pub name: String,
    /// Capability registers (BAR0), and where the DCBAA and event ring
    /// segment table are: set up again after S3 (`restart`).
    base: u64,
    dcbaa_phys: u64,
    erst_phys: u64,
    op: u64,
    rt: u64,
    db: u64,
    ctx_size: usize,
    max_slots: u8,
    max_ports: u8,
    dcbaa: *mut u64,
    cmd: Ring,
    events: EventRing,
    cmd_done: Option<Done>,
    slots: Vec<Option<Slot>>,
    /// A page for control-transfer data.
    ctl_phys: u64,
    ctl: *mut u8,
    /// Root ports with a status change since the last `service_hotplug`.
    root_changes: Vec<u8>,
    /// Something for `service_hotplug`: a root port or hub port changed.
    hotplug: bool,
    /// Per slot id: bumped each time a device using it goes away.
    gens: Vec<u32>,
    /// How its events arrive: "MSI", "MSI-X" or "polled".
    irq: &'static str,
    /// Bluetooth adapters set up since the last look (for bt.rs).
    bt_found: Vec<BtFound>,
    /// A page for ACL data going out to a Bluetooth adapter (`acl_send`).
    bt_dma: Option<(u64, *mut u8)>,
}

// Its raw pointers are DMA memory and MMIO owned by this controller, used
// under its lock.
unsafe impl Send for Controller {}

static CONTROLLERS: Mutex<Vec<Arc<Mutex<Controller>>>> = Mutex::new(Vec::new());

/// Every controller delivers its events by interrupt (none is polled).
static ALL_IRQ: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);
/// Interrupts taken, for DMESG/diagnostics.
pub static IRQS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Root ports and hub ports that changed (a device plugged in, pulled out,
/// or dropped and reconnected by its hub): set up or forget what is there
/// now. From the USB hot-plug task, outside interrupt context: setting a
/// device up takes a few hundred milliseconds.
pub fn service_hotplug() {
    let list: Vec<Arc<Mutex<Controller>>> = CONTROLLERS.lock().clone();
    for c in list {
        let found = {
            let mut g = c.lock();
            g.process_events();
            g.send_lock_lights();
            if !g.hotplug {
                continue;
            }
            g.service()
        };
        for m in found {
            super::msc::attach(c.clone(), m);
        }
        let bt: Vec<BtFound> = core::mem::take(&mut c.lock().bt_found);
        for b in bt {
            super::bt::attach(c.clone(), b);
        }
    }
    super::bt::start_pending();
}

fn r32(a: u64) -> u32 {
    unsafe { (a as *const u32).read_volatile() }
}
fn w32(a: u64, v: u32) {
    unsafe { (a as *mut u32).write_volatile(v) }
}
fn w64(a: u64, v: u64) {
    w32(a, v as u32);
    w32(a + 4, (v >> 32) as u32);
}

/// Identity-map an MMIO range, uncached, as the other drivers do.
fn map_mmio(phys: u64, size: u64) {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut frames = crate::mm::memory::GlobalFrameAllocator;
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_CACHE;
    for off in (0..size).step_by(4096) {
        let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(phys + off));
        let frame = PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(phys + off));
        if let Ok(f) = unsafe { mapper.map_to(page, frame, flags, &mut frames) } {
            f.flush();
        }
    }
}

/// HAL probe: start the controller and every device on its root ports.
pub fn probe(dev: &crate::hal::pci::PciDevice) -> Result<(), String> {
    let bar = dev.bar(0);
    let base = bar.mem_base().ok_or_else(|| String::from("no memory BAR0"))?;
    dev.enable_for_driver();
    map_mmio(base, (bar.size as u64).max(0x10000));
    let name = format!("{:02x}:{:02x}.{}", dev.bus, dev.device, dev.function);
    let mut c = Controller::start(base, name)?;
    let how = route_interrupt(dev, bar.size as u64);
    match how {
        Some(how) => {
            c.irq = how;
            c.enable_interrupter();
            crate::serial_println!("[XHCI] {}: interrupts by {} (vector {:#x})", c.name, how, crate::arch::interrupts::USB_VECTOR);
        }
        None => {
            ALL_IRQ.store(false, core::sync::atomic::Ordering::Relaxed);
            crate::serial_println!("[XHCI] {}: no MSI/MSI-X, polled", c.name);
        }
    }
    let found = c.scan_ports();
    let c = Arc::new(Mutex::new(c));
    CONTROLLERS.lock().push(c.clone());
    for m in found {
        super::msc::attach(c.clone(), m);
    }
    let bt: Vec<BtFound> = core::mem::take(&mut c.lock().bt_found);
    for b in bt {
        super::bt::attach(c.clone(), b);
    }
    Ok(())
}

/// Intel controllers that keep their wake signal on after a wake until told
/// otherwise, which would end the next sleep at once: Sunrise Point,
/// Cherryview, Broxton, Apollo Lake, Denverton, Comet Lake. A bit in a
/// register of Intel's own (PMCTRL) clears it.
fn clear_wake_signal(dev: &crate::hal::pci::PciDevice, base: u64) {
    const PMCTRL: u64 = 0x80A4;
    const STUCK: [u16; 8] = [0xA12F, 0x9D2F, 0x22B5, 0x0AA8, 0x1AA8, 0x5AA8, 0x19D0, 0xA3AF];
    if dev.vendor_id == 0x8086 && STUCK.contains(&dev.device_id) && dev.bar(0).size as u64 > PMCTRL {
        w32(base + PMCTRL, r32(base + PMCTRL) | 1 << 28);
        let _ = r32(base + PMCTRL);
    }
}

/// Before S3: stop the controller (no DMA while it is off). If keyboards or
/// mice may wake the PC, they are told so and every port is suspended first:
/// one that is touched then signals on its port, and the controller asks for
/// the wake. Nothing else plugged in may, nor plugging something in or out.
pub fn suspend(dev: &crate::hal::pci::PciDevice) {
    let name = format!("{:02x}:{:02x}.{}", dev.bus, dev.device, dev.function);
    let list: Vec<Arc<Mutex<Controller>>> = CONTROLLERS.lock().clone();
    for c in list {
        let mut c = c.lock();
        if c.name == name {
            let wakers = match crate::hal::wake::input_wanted() {
                crate::hal::wake::Input::Off => Vec::new(),
                which => c.arm_input(which == crate::hal::wake::Input::All),
            };
            w32(c.op, r32(c.op) & !(1 | 1 << 2));
            crate::arch::time::spin_until(100_000, || r32(c.op + 4) & 1 != 0);
            if wakers.is_empty() {
                continue;
            }
            // Its state saved (CSS), as it must be before its power changes.
            w32(c.op, r32(c.op) | 1 << 8);
            if !crate::arch::time::spin_until(100_000, || r32(c.op + 4) & 1 << 8 == 0) {
                crate::serial_println!("[XHCI] {}: its state wasn't saved for sleep", c.name);
            }
            clear_wake_signal(dev, c.base);
            crate::serial_println!("[XHCI] {}: may wake the PC: {}", c.name, wakers.join(", "));
            crate::hal::wake::arm(dev);
        }
    }
}

/// After S3: the controller set up again and its devices found again.
/// Keyboards and mice work as when plugged in; a USB disk goes back to the
/// disk it was (msc::attach_after_wake), so a root volume on it carries on.
pub fn resume(dev: &crate::hal::pci::PciDevice) -> Result<(), String> {
    let name = format!("{:02x}:{:02x}.{}", dev.bus, dev.device, dev.function);
    let list: Vec<Arc<Mutex<Controller>>> = CONTROLLERS.lock().clone();
    let c = list.into_iter().find(|c| c.lock().name == name).ok_or_else(|| String::from("not set up"))?;
    let found = {
        let mut g = c.lock();
        clear_wake_signal(dev, g.base);
        g.restart()?;
        if g.irq != "polled" {
            match route_interrupt(dev, dev.bar(0).size as u64) {
                Some(how) => {
                    g.irq = how;
                    g.enable_interrupter();
                }
                None => {
                    g.irq = "polled";
                    ALL_IRQ.store(false, core::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        g.scan_ports()
    };
    for m in found {
        super::msc::attach_after_wake(c.clone(), m);
    }
    let bt: Vec<BtFound> = core::mem::take(&mut c.lock().bt_found);
    for b in bt {
        super::bt::attach(c.clone(), b);
    }
    Ok(())
}

/// Point the controller's MSI (or, without it, MSI-X entry 0) at
/// `interrupts::USB_VECTOR` on this CPU (the BSP, which binds devices).
/// None if it has neither, or there is no LAPIC to receive it.
fn route_interrupt(dev: &crate::hal::pci::PciDevice, bar_size: u64) -> Option<&'static str> {
    if crate::arch::smp::LAPIC_BASE.load(core::sync::atomic::Ordering::Relaxed) == 0 {
        return None;
    }
    let apic = u8::try_from(crate::arch::smp::current_apic_id()).ok()?;
    let vector = crate::arch::interrupts::USB_VECTOR;
    if dev.enable_msi(vector, apic) {
        return Some("MSI");
    }
    let m = dev.msix()?;
    let table_base = dev.bar(m.table_bar as usize).mem_base()?;
    let table = table_base + m.table_offset as u64;
    // BAR0 is mapped already (`probe`); another BAR, or past the part of
    // BAR0 mapped, needs its page.
    if m.table_bar != 0 || m.table_offset as u64 + 16 > bar_size.max(0x10000) {
        map_mmio(table & !0xFFF, 0x1000);
    }
    dev.enable_msix(table, vector, apic).then_some("MSI-X")
}

/// The xHCI interrupt (`interrupts::USB_VECTOR`, every controller): read
/// each one's events. A controller locked by a transfer or command waiting
/// for its completion is skipped: that waiter reads the events.
pub fn interrupt() {
    IRQS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    poll_all();
}

/// The terminal's USB command: each controller, how its events arrive, and
/// the devices on it.
pub fn status() -> Vec<String> {
    let mut out = vec![format!(
        "  xHCI interrupts taken: {}",
        IRQS.load(core::sync::atomic::Ordering::Relaxed)
    )];
    let list: Vec<Arc<Mutex<Controller>>> = CONTROLLERS.lock().clone();
    if list.is_empty() {
        out.push(String::from("  No xHCI controller"));
    }
    for c in list {
        let c = c.lock();
        out.push(format!("  Controller {}: events by {}", c.name, c.irq));
        for (id, s) in c.slots.iter().enumerate() {
            let Some(s) = s else { continue };
            let speed = match s.at.speed {
                1 => "full",
                2 => "low",
                3 => "high",
                _ => "super",
            };
            let what = if let Some((ports, usb3)) = s.hub {
                format!("{} hub, {} ports", if usb3 { "USB 3" } else { "USB 2" }, ports)
            } else if !s.hid.is_empty() {
                let kinds: Vec<&str> = s.hid.iter().map(|h| match h.kind {
                    HidKind::Keyboard => "keyboard",
                    HidKind::Mouse => "mouse",
                    HidKind::Hub => "hub",
                    HidKind::Bluetooth => "Bluetooth",
                    HidKind::BluetoothAcl => "Bluetooth data",
                }).collect();
                kinds.join(" + ")
            } else {
                String::from("other")
            };
            out.push(format!("    slot {:>2}  port {:<7} {:<5}  {}", id, s.at.path(), speed, what));
        }
    }
    out
}

/// From the BSP's timer tick (`now` in ms): poll when some controller has no
/// interrupt, else every 10 ms as a safety net (20 while the BSP rests).
pub fn tick(now: u64) {
    use core::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    if polled() || now.wrapping_sub(LAST.load(Ordering::Relaxed)) >= 10 {
        LAST.store(now, Ordering::Relaxed);
        poll_all();
    }
}

/// Some controller has no interrupt: the BSP's tick is to look at it.
pub fn polled() -> bool {
    !ALL_IRQ.load(core::sync::atomic::Ordering::Relaxed)
}

/// Keyboard and mouse reports, on every controller not busy with a
/// transfer, and re-arm its interrupter. From the interrupt, the timer tick,
/// and the power code's key wait (interrupts off).
pub fn poll_all() {
    let Some(list) = CONTROLLERS.try_lock() else { return };
    for c in list.iter() {
        if let Some(mut c) = c.try_lock() {
            c.process_events();
            c.rearm();
        }
    }
}

impl Controller {
    fn start(base: u64, name: String) -> Result<Self, String> {
        let caplength = r32(base) & 0xFF;
        let hcs1 = r32(base + 4);
        let hcs2 = r32(base + 8);
        let hcc1 = r32(base + 0x10);
        let op = base + caplength as u64;
        let rt = base + (r32(base + 0x18) & !0x1F) as u64;
        let db = base + (r32(base + 0x14) & !0x3) as u64;
        let max_slots = (hcs1 & 0xFF) as u8;
        let max_ports = (hcs1 >> 24) as u8;
        let ctx_size = if hcc1 & (1 << 2) != 0 { 64 } else { 32 };
        crate::serial_println!(
            "[XHCI] {}: version {:x}.{:02x}, {} slots, {} ports, {}-byte contexts",
            name, r32(base) >> 24, (r32(base) >> 16) & 0xFF, max_slots, max_ports, ctx_size
        );

        take_from_firmware(base, hcc1);

        // Stop, then reset.
        w32(op, r32(op) & !1);
        if !crate::arch::time::spin_until(100_000, || r32(op + 4) & 1 != 0) {
            return Err(String::from("didn't halt"));
        }
        w32(op, r32(op) | 2);
        if !crate::arch::time::spin_until(1_000_000, || r32(op) & 2 == 0 && r32(op + 4) & (1 << 11) == 0) {
            return Err(String::from("reset didn't finish"));
        }

        w32(op + 0x38, max_slots as u32); // CONFIG: MaxSlotsEn

        // Device context base address array, with scratchpad pages in slot 0.
        let (dcbaa_phys, dcbaa) = dma(2048).ok_or_else(|| String::from("no DMA memory"))?;
        let dcbaa = dcbaa as *mut u64;
        let scratch = ((hcs2 >> 21) & 0x1F) << 5 | (hcs2 >> 27);
        if scratch > 0 {
            let (arr_phys, arr) = dma(scratch as usize * 8).ok_or_else(|| String::from("no DMA memory"))?;
            for i in 0..scratch as usize {
                let (p, _) = dma(4096).ok_or_else(|| String::from("no DMA memory"))?;
                unsafe { (arr as *mut u64).add(i).write_volatile(p) };
            }
            unsafe { dcbaa.write_volatile(arr_phys) };
        }
        w64(op + 0x30, dcbaa_phys);

        let cmd = Ring::new().ok_or_else(|| String::from("no DMA memory"))?;
        w64(op + 0x18, cmd.phys | 1); // CRCR, ring cycle state 1

        // One event ring segment for interrupter 0 (its interrupt is turned
        // on by `probe`, once MSI is set up).
        let (ev_phys, ev) = dma(EVENT_TRBS * 16).ok_or_else(|| String::from("no DMA memory"))?;
        let (erst_phys, erst) = dma(64).ok_or_else(|| String::from("no DMA memory"))?;
        unsafe {
            (erst as *mut u64).write_volatile(ev_phys);
            (erst as *mut u32).add(2).write_volatile(EVENT_TRBS as u32);
        }
        let ir = rt + 0x20;
        w32(ir + 8, 1); // ERSTSZ
        w64(ir + 0x18, ev_phys); // ERDP
        w64(ir + 0x10, erst_phys); // ERSTBA (last: it starts the event ring)

        let (ctl_phys, ctl) = dma(4096).ok_or_else(|| String::from("no DMA memory"))?;

        w32(op, r32(op) | 1); // Run
        if !crate::arch::time::spin_until(100_000, || r32(op + 4) & 1 == 0) {
            return Err(String::from("didn't start"));
        }

        let mut slots = Vec::new();
        slots.resize_with(max_slots as usize + 1, || None);
        Ok(Self {
            name,
            base,
            dcbaa_phys,
            erst_phys,
            op,
            rt,
            db,
            ctx_size,
            max_slots,
            max_ports,
            dcbaa,
            cmd,
            events: EventRing { phys: ev_phys, trbs: ev as *mut u32, dequeue: 0, cycle: true },
            cmd_done: None,
            slots,
            ctl_phys,
            ctl,
            root_changes: Vec::new(),
            hotplug: false,
            gens: vec![0; max_slots as usize + 1],
            irq: "polled",
            bt_found: Vec::new(),
            bt_dma: None,
        })
    }

    /// After S3: the controller reset and set up again on the same memory
    /// (DCBAA, scratchpad, command and event rings), running, with no
    /// devices: every slot's generation moves on, so what used them stops,
    /// and `scan_ports` sets up what is plugged in now.
    fn restart(&mut self) -> Result<(), String> {
        let op = self.op;
        take_from_firmware(self.base, r32(self.base + 0x10));
        w32(op, r32(op) & !1);
        if !crate::arch::time::spin_until(100_000, || r32(op + 4) & 1 != 0) {
            return Err(String::from("didn't halt"));
        }
        w32(op, r32(op) | 2);
        if !crate::arch::time::spin_until(1_000_000, || r32(op) & 2 == 0 && r32(op + 4) & (1 << 11) == 0) {
            return Err(String::from("reset didn't finish"));
        }
        w32(op + 0x38, self.max_slots as u32);
        for i in 1..=self.max_slots as usize {
            unsafe { self.dcbaa.add(i).write_volatile(0) };
        }
        w64(op + 0x30, self.dcbaa_phys);
        unsafe { core::ptr::write_bytes(self.cmd.trbs as *mut u8, 0, RING_TRBS * 16) };
        self.cmd.enqueue = 0;
        self.cmd.cycle = true;
        self.cmd.write(RING_TRBS - 1, self.cmd.phys, 0, TRB_LINK << 10 | TRB_TC);
        w64(op + 0x18, self.cmd.phys | 1);
        unsafe { core::ptr::write_bytes(self.events.trbs as *mut u8, 0, EVENT_TRBS * 16) };
        self.events.dequeue = 0;
        self.events.cycle = true;
        let ir = self.rt + 0x20;
        w32(ir + 8, 1);
        w64(ir + 0x18, self.events.phys);
        w64(ir + 0x10, self.erst_phys);
        w32(op, r32(op) | 1);
        if !crate::arch::time::spin_until(100_000, || r32(op + 4) & 1 == 0) {
            return Err(String::from("didn't start"));
        }
        for s in self.slots.iter_mut() {
            if let Some(mut s) = s.take() {
                s.release_keys();
            }
        }
        for g in self.gens.iter_mut() {
            *g = g.wrapping_add(1);
        }
        self.cmd_done = None;
        self.root_changes.clear();
        self.hotplug = false;
        self.bt_found.clear();
        Ok(())
    }

    // -----| waking the PC |-----

    /// Let the keyboards (and with `mice` the mice) wake the PC, and suspend
    /// every port. The devices armed, by name; none: nothing was changed.
    fn arm_input(&mut self, mice: bool) -> Vec<String> {
        let mut todo: Vec<(u8, String)> = Vec::new();
        for (slot, s) in self.slots.iter().enumerate() {
            let Some(s) = s else { continue };
            let has = |k: HidKind| s.hid.iter().any(|h| h.kind == k);
            let what = match (has(HidKind::Keyboard), has(HidKind::Mouse)) {
                (true, true) => "keyboard and mouse",
                (true, false) => "keyboard",
                (false, true) if mice => "mouse",
                _ => continue,
            };
            let name = format!("{} on port {}", what, s.at.path());
            if s.can_wake {
                todo.push((slot as u8, name));
            } else {
                crate::serial_println!("[XHCI] {}: {} can't wake a PC", self.name, name);
            }
        }
        let mut armed = Vec::new();
        for (slot, name) in todo {
            // Some mice may only wake a PC from their own report format, not
            // the boot one VEILOS reads them in.
            self.mouse_format(slot, false);
            // SET_FEATURE, DEVICE_REMOTE_WAKEUP.
            match self.control_out(slot, Setup { request_type: 0, request: 3, value: 1, index: 0, length: 0 }) {
                Ok(()) => {
                    // GET_STATUS, bit 1: some take the request and ignore it.
                    let st = self.control_in(slot, Setup { request_type: 0x80, request: 0, value: 0, index: 0, length: 2 });
                    if !matches!(&st, Ok(s) if s.first().is_some_and(|b| b & 2 != 0)) {
                        crate::serial_println!("[XHCI] {}: {} was told to wake the PC, but doesn't say it will: {:02x?}", self.name, name, st);
                    }
                    armed.push(name)
                }
                Err(why) => {
                    crate::serial_println!("[XHCI] {}: {} won't wake the PC: {}", self.name, name, why);
                    self.mouse_format(slot, true);
                }
            }
        }
        if armed.is_empty() {
            return armed;
        }
        // Every endpoint stopped (SP: for a suspend), so nothing is under way
        // on a port that goes quiet. One not running refuses: no matter.
        let eps: Vec<(u8, u8)> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|s| (i as u8, s)))
            .flat_map(|(i, s)| (1..32u8).filter(|&d| s.rings[d as usize].is_some()).map(move |d| (i, d)))
            .collect();
        for (slot, dci) in eps {
            let _ = self.ring_command(0, 0, TRB_STOP_EP << 10 | (slot as u32) << 24 | 1 << 23 | (dci as u32) << 16);
        }
        let ports: Vec<u64> = (1..=self.max_ports).map(|p| self.portsc(p)).collect();
        let keep = PORT_WRITE_MASK & !PORT_WAKE_ON;
        let mut suspended = Vec::new();
        for &p in &ports {
            let sc = r32(p);
            if sc & PORT_PED != 0 && sc & PORT_PLS == 0 {
                w32(p, sc & keep & !PORT_PLS | PORT_LWS | 3 << 5);
                suspended.push(p);
            }
        }
        if !crate::arch::time::spin_until(100_000, || suspended.iter().all(|&p| r32(p) & PORT_PLS == 3 << 5)) {
            let left: Vec<String> = suspended.iter().map(|&p| r32(p)).filter(|sc| sc & PORT_PLS != 3 << 5).map(|sc| format!("{:#x}", sc)).collect();
            crate::serial_println!("[XHCI] {}: port(s) not suspended: {}", self.name, left.join(" "));
        }
        // A device may signal once it has been quiet for 5 ms.
        crate::arch::time::delay_ms(10);
        // Changes left standing would ask for a wake at once.
        for &p in &ports {
            w32(p, r32(p) & keep | PORT_CHANGES);
        }
        self.process_events();
        w32(self.op + 4, 1 << 4 | 1 << 3); // USBSTS: port change, interrupt
        // Stopping them wasn't a fault, and `restart` sets everything up.
        self.root_changes.clear();
        self.hotplug = false;
        for h in self.slots.iter_mut().flatten().flat_map(|s| s.hid.iter_mut()) {
            h.failed = 0;
        }
        armed
    }

    /// Tell the mice on `slot` that are read in the boot format to report in
    /// that, or in their own (SET_PROTOCOL), which isn't read. The others
    /// are in their own already.
    fn mouse_format(&mut self, slot: u8, boot: bool) {
        let Some(s) = self.slots[slot as usize].as_mut() else { return };
        let mut mice = Vec::new();
        for h in s.hid.iter_mut().filter(|h| h.kind == HidKind::Mouse && h.layout.is_none()) {
            h.ignore = true;
            mice.push(h.iface);
        }
        for iface in mice {
            let done = self.control_out(slot, Setup { request_type: 0x21, request: 0x0B, value: !boot as u16, index: iface as u16, length: 0 });
            if let Err(why) = &done {
                crate::serial_println!("[XHCI] {}: slot {}'s mouse didn't change its report format: {}", self.name, slot, why);
            }
            if boot == done.is_ok() {
                if let Some(s) = self.slots[slot as usize].as_mut() {
                    s.hid.iter_mut().filter(|h| h.kind == HidKind::Mouse && h.iface == iface).for_each(|h| h.ignore = false);
                }
            }
        }
    }

    // -----| events |-----

    /// Interrupter 0 on: an interrupt per batch of events, at most one every
    /// 250 us (IMOD), and USBCMD.INTE. Before `scan_ports`, which waits for
    /// its commands' completions itself.
    fn enable_interrupter(&mut self) {
        let ir = self.rt + 0x20;
        w32(ir + 4, 1000); // IMODI, in 250 ns units
        w32(ir, 0b11); // IMAN: IE, and clear IP
        w32(self.op, r32(self.op) | 1 << 2); // USBCMD.INTE
    }

    /// Clear the Event Handler Busy bit if it is set. The controller sets it
    /// with each interrupt and sends no more until it is cleared, which
    /// `process_events` does only when it read some events: if a waiter read
    /// them before the controller set EHB, it would stay set.
    fn rearm(&mut self) {
        let ir = self.rt + 0x20;
        if r32(ir + 0x18) & 1 << 3 != 0 {
            w64(ir + 0x18, self.events.phys + (self.events.dequeue * 16) as u64 | 1 << 3);
        }
    }

    /// Read every event the controller has posted: command completions and
    /// transfer completions are recorded for whoever waits on them;
    /// keyboard and mouse reports are handled and their transfer queued
    /// again.
    pub fn process_events(&mut self) {
        let mut any = false;
        while let Some(ev) = self.events.next() {
            any = true;
            let param = ev[0] as u64 | (ev[1] as u64) << 32;
            let cc = (ev[2] >> 24) as u8;
            let kind = (ev[3] >> 10) & 0x3F;
            let slot = (ev[3] >> 24) as usize;
            match kind {
                // For a command, `remaining` holds the slot id it names.
                EV_COMMAND => self.cmd_done = Some(Done { cc, remaining: slot as u32, trb: param }),
                EV_TRANSFER => {
                    let dci = ((ev[3] >> 16) & 0x1F) as usize;
                    let remaining = ev[2] & 0xFF_FFFF;
                    self.transfer_done(slot, dci, Done { cc, remaining, trb: param });
                }
                EV_PORT_STATUS => {
                    let port = (ev[0] >> 24) as u8;
                    if !self.root_changes.contains(&port) {
                        self.root_changes.push(port);
                    }
                    self.hotplug = true;
                }
                _ => {}
            }
        }
        if any {
            let ir = self.rt + 0x20;
            w64(ir + 0x18, self.events.phys + (self.events.dequeue * 16) as u64 | 1 << 3);
        }
    }

    fn transfer_done(&mut self, slot: usize, dci: usize, done: Done) {
        let db = self.db;
        let Some(Some(s)) = self.slots.get_mut(slot) else { return };
        if let Some(h) = s.hid.iter_mut().find(|h| h.dci as usize == dci) {
            if !matches!(done.cc, CC_SUCCESS | CC_SHORT_PACKET) {
                // The endpoint has halted (a transaction error after the
                // controller's retries, a stall): queueing more would do
                // nothing. `service` resets it; commands can't be waited
                // for here, in the timer interrupt.
                h.failed = done.cc;
                if h.kind == HidKind::Keyboard {
                    super::hid::keyboard_gone(&mut h.last);
                }
                self.hotplug = true;
                return;
            }
            let len = h.len.saturating_sub(done.remaining as usize);
            let report = unsafe { core::slice::from_raw_parts(h.buf, len) };
            match h.kind {
                HidKind::Keyboard => super::hid::keyboard_report(report, &mut h.last),
                HidKind::Mouse if h.ignore => {}
                HidKind::Mouse => super::hid::mouse_report(report, h.layout.as_ref()),
                HidKind::Bluetooth => super::bt::event_bytes(slot as u8, report),
                HidKind::BluetoothAcl => super::bt::acl_bytes(slot as u8, report),
                HidKind::Hub => {
                    let mut bits = 0u32;
                    for (i, b) in report.iter().take(4).enumerate() {
                        bits |= (*b as u32) << (8 * i);
                    }
                    s.hub_changes |= bits & !1; // bit 0: the hub itself
                    if s.hub_changes != 0 {
                        self.hotplug = true;
                    }
                }
            }
            if let Some(ring) = s.rings[dci].as_mut() {
                ring.push(h.buf_phys, h.len as u32, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP);
                w32(db + 4 * slot as u64, dci as u32);
            }
            return;
        }
        s.done[dci] = Some(done);
    }

    fn ring_command(&mut self, param: u64, status: u32, control: u32) -> Result<Done, String> {
        self.cmd_done = None;
        let trb = self.cmd.push(param, status, control);
        w32(self.db, 0);
        let mut result = None;
        crate::arch::time::spin_until(1_000_000, || {
            self.process_events();
            if let Some(d) = self.cmd_done.filter(|d| d.trb == trb) {
                result = Some(d);
            }
            result.is_some()
        });
        result.ok_or_else(|| format!("command {} timed out", (control >> 10) & 0x3F))
    }

    /// Run a command; returns the slot id its completion names.
    fn command(&mut self, param: u64, control: u32) -> Result<u8, String> {
        let d = self.ring_command(param, 0, control)?;
        if d.cc != CC_SUCCESS {
            return Err(format!("command {} failed: code {}", (control >> 10) & 0x3F, d.cc));
        }
        Ok(d.remaining as u8)
    }

    /// Wait for the transfer ending at `last_trb` on (slot, dci).
    fn wait_transfer(&mut self, slot: u8, dci: u8, timeout_us: u64) -> Option<Done> {
        let mut out = None;
        crate::arch::time::spin_until(timeout_us, || {
            self.process_events();
            if let Some(Some(s)) = self.slots.get_mut(slot as usize) {
                out = s.done[dci as usize].take();
            }
            out.is_some()
        });
        out
    }

    // -----| contexts |-----

    fn in_ctx(&self, slot: u8, index: usize) -> *mut u32 {
        let s = self.slots[slot as usize].as_ref().unwrap();
        unsafe { s.in_ctx.add(index * self.ctx_size) as *mut u32 }
    }

    fn clear_input(&self, slot: u8) {
        let s = self.slots[slot as usize].as_ref().unwrap();
        unsafe { core::ptr::write_bytes(s.in_ctx, 0, 33 * self.ctx_size) };
    }

    /// Fill endpoint `dci`'s input context.
    fn set_ep(&self, slot: u8, dci: u8, ep_type: u32, max_packet: u32, interval: u32, ring: u64) {
        let e = self.in_ctx(slot, 1 + dci as usize);
        unsafe {
            e.write_volatile(interval << 16);
            e.add(1).write_volatile(3 << 1 | ep_type << 3 | max_packet << 16); // CErr 3
            e.add(2).write_volatile(ring as u32 | 1); // DCS 1
            e.add(3).write_volatile((ring >> 32) as u32);
            let avg = if ep_type == 4 { 8 } else { max_packet };
            e.add(4).write_volatile(avg | max_packet << 16);
        }
    }

    // -----| ports and enumeration |-----

    /// Reset each root port with a device and set the device up. Returns
    /// the mass-storage devices, for msc::attach once unlocked.
    fn scan_ports(&mut self) -> Vec<MscFound> {
        // USB 3 links train on their own after the controller starts.
        crate::arch::time::delay_ms(100);
        let mut found = Vec::new();
        for port in 1..=self.max_ports {
            let portsc = self.op + 0x400 + 0x10 * (port as u64 - 1);
            let sc = r32(portsc);
            if sc & PORT_PP == 0 {
                w32(portsc, (sc & PORT_WRITE_MASK) | PORT_PP);
                crate::arch::time::delay_ms(20);
            }
            self.attach_root_port(port, &mut found);
        }
        // Changes seen so far are what was just set up; hot-plug starts now.
        self.process_events();
        self.root_changes.clear();
        self.hotplug = false;
        found
    }

    fn portsc(&self, port: u8) -> u64 {
        self.op + 0x400 + 0x10 * (port as u64 - 1)
    }

    /// Set up the device on root port `port`, if one is connected.
    fn attach_root_port(&mut self, port: u8, found: &mut Vec<MscFound>) {
        let portsc = self.portsc(port);
        // Its change bits (connect, enable, reset...) were for the old state.
        w32(portsc, (r32(portsc) & PORT_WRITE_MASK) | 0x7F << 17);
        if r32(portsc) & PORT_CCS == 0 {
            return;
        }
        if r32(portsc) & PORT_PED == 0 {
            w32(portsc, (r32(portsc) & PORT_WRITE_MASK) | PORT_PR);
            crate::arch::time::spin_until(500_000, || r32(portsc) & PORT_PRC != 0);
            w32(portsc, (r32(portsc) & PORT_WRITE_MASK) | PORT_PRC);
            crate::arch::time::delay_ms(10); // recovery after reset
        }
        let sc = r32(portsc);
        if sc & PORT_PED == 0 {
            crate::serial_println!("[XHCI] {} port {}: device didn't enable (PORTSC {:#x})", self.name, port, sc);
            return;
        }
        let speed = ((sc >> 10) & 0xF) as u8;
        let at = Attach { root_port: port, route: 0, tier: 0, speed, tt: None, parent: (0, port) };
        if let Err(e) = self.enumerate(at, found) {
            crate::serial_println!("[XHCI] {} port {}: {}", self.name, port, e);
        }
    }

    /// Set up the device at `at`: a hub's own devices too. Mass-storage
    /// devices found go to `found`. On failure the slot is given back.
    fn enumerate(&mut self, at: Attach, found: &mut Vec<MscFound>) -> Result<(), String> {
        let slot = self.command(0, TRB_ENABLE_SLOT << 10)?;
        if slot == 0 || slot > self.max_slots {
            return Err(format!("bad slot id {}", slot));
        }
        let r = self.setup_device(slot, at, found);
        if r.is_err() {
            self.remove(slot);
        }
        r
    }

    fn setup_device(&mut self, slot: u8, at: Attach, found: &mut Vec<MscFound>) -> Result<(), String> {
        let (port, speed) = (at.root_port, at.speed);
        let dev_mem = DmaRegion::new(4096).ok_or("no DMA memory")?;
        let in_mem = DmaRegion::new(4096).ok_or("no DMA memory")?;
        let ep0 = Ring::new().ok_or("no DMA memory")?;
        let (dev_ctx, in_phys, in_ctx) = (dev_mem.as_mut_ptr(), in_mem.phys(), in_mem.as_mut_ptr());
        unsafe { self.dcbaa.add(slot as usize).write_volatile(dev_mem.phys()) };
        let ep0_phys = ep0.phys;
        let mut rings: [Option<Ring>; 32] = Default::default();
        rings[1] = Some(ep0);
        self.slots[slot as usize] = Some(Slot {
            _mem: [dev_mem, in_mem], at, dev_ctx, in_phys, in_ctx, rings, done: [None; 32], hid: Vec::new(), hub: None, hub_changes: 0, can_wake: false,
        });

        // Address Device: slot context and EP0.
        let mut mps0: u32 = match speed { 1 | 2 => 8, 3 => 64, _ => 512 };
        self.clear_input(slot);
        unsafe {
            let ctrl = self.in_ctx(slot, 0);
            ctrl.add(1).write_volatile(0b11); // add slot + EP0
            let sc = self.in_ctx(slot, 1);
            sc.write_volatile(at.route | (speed as u32) << 20 | 1 << 27);
            sc.add(1).write_volatile((port as u32) << 16);
            if let Some((hub_slot, hub_port)) = at.tt {
                sc.add(2).write_volatile(hub_slot as u32 | (hub_port as u32) << 8);
            }
        }
        self.set_ep(slot, 1, 4, mps0, 0, ep0_phys);
        self.command(in_phys, TRB_ADDRESS_DEVICE << 10 | (slot as u32) << 24)?;

        // The device descriptor: first 8 bytes for EP0's real packet size.
        let d8 = self.control_in(slot, Setup::get_descriptor(super::DESC_DEVICE, 0, 8))?;
        if d8.len() < 8 {
            return Err(String::from("short device descriptor"));
        }
        let real = if speed >= 4 { 1u32 << d8[7] } else { d8[7] as u32 };
        if real != mps0 && real != 0 {
            mps0 = real;
            self.clear_input(slot);
            unsafe { self.in_ctx(slot, 0).add(1).write_volatile(0b10) };
            self.set_ep(slot, 1, 4, mps0, 0, ep0_phys);
            self.command(in_phys, TRB_EVALUATE_CTX << 10 | (slot as u32) << 24)?;
        }
        let dev = self.control_in(slot, Setup::get_descriptor(super::DESC_DEVICE, 0, 18))?;
        if dev.len() < 18 {
            return Err(String::from("short device descriptor"));
        }
        let (vid, pid) = (u16::from_le_bytes([dev[8], dev[9]]), u16::from_le_bytes([dev[10], dev[11]]));
        let c9 = self.control_in(slot, Setup::get_descriptor(super::DESC_CONFIG, 0, 9))?;
        if c9.len() < 9 {
            return Err(String::from("short configuration descriptor"));
        }
        let total = u16::from_le_bytes([c9[2], c9[3]]).min(4096);
        let config_value = c9[5];
        if let Some(s) = self.slots[slot as usize].as_mut() {
            s.can_wake = c9[7] & 1 << 5 != 0;
        }
        let cfg = self.control_in(slot, Setup::get_descriptor(super::DESC_CONFIG, 0, total))?;
        let interfaces = super::parse_config(&cfg);
        crate::serial_println!(
            "[XHCI] {} port {} slot {}: {:04x}:{:04x}, speed {}, class {:02x}, {} interface(s)",
            self.name, at.path(), slot, vid, pid, speed, dev[4], interfaces.len()
        );
        if let Some(hub) = interfaces.iter().find(|i| i.class == 9).cloned() {
            return self.setup_hub(slot, at, config_value, &hub, found);
        }

        // What VEILOS can drive: boot keyboards and mice, bulk-only SCSI storage.
        let keyboard = interfaces.iter().find(|i| i.class == 3 && i.subclass == 1 && i.protocol == 1).cloned();
        let mouse = interfaces.iter().find(|i| i.class == 3 && i.subclass == 1 && i.protocol == 2).cloned();
        let storage = interfaces.iter().find(|i| i.class == 8 && i.subclass == 6 && i.protocol == 0x50).cloned();
        // Its first interface (alternate setting 0): events and ACL data.
        let bluetooth = interfaces.iter().find(|i| i.class == 0xE0 && i.subclass == 1 && i.protocol == 1).cloned();
        if keyboard.is_none() && mouse.is_none() && storage.is_none() && bluetooth.is_none() {
            crate::serial_println!("[XHCI]   nothing VEILOS drives on it");
            return Ok(());
        }
        self.control_out(slot, Setup::set_configuration(config_value))?;

        let mut eps: Vec<Endpoint> = Vec::new();
        let mut hid: Vec<(Interface, HidKind, Endpoint)> = Vec::new();
        for (iface, kind) in [(keyboard, HidKind::Keyboard), (mouse, HidKind::Mouse), (bluetooth.clone(), HidKind::Bluetooth)] {
            if let Some(i) = iface {
                if let Some(e) = i.endpoints.iter().find(|e| e.kind == 3 && e.is_in()) {
                    eps.push(*e);
                    hid.push((i.clone(), kind, *e));
                }
            }
        }
        // The adapter's ACL data: bulk IN (run like the event endpoint, one
        // packet at a time) and bulk OUT (`acl_send`).
        let mut acl_out = None;
        if let Some(i) = &bluetooth {
            let bin = i.endpoints.iter().find(|e| e.kind == 2 && e.is_in());
            let bout = i.endpoints.iter().find(|e| e.kind == 2 && !e.is_in());
            if let (Some(bin), Some(bout)) = (bin, bout) {
                eps.push(*bin);
                eps.push(*bout);
                hid.push((i.clone(), HidKind::BluetoothAcl, *bin));
                acl_out = Some(bout.dci());
            }
        }
        let mut msc = None;
        if let Some(i) = &storage {
            let bin = i.endpoints.iter().find(|e| e.kind == 2 && e.is_in());
            let bout = i.endpoints.iter().find(|e| e.kind == 2 && !e.is_in());
            if let (Some(bin), Some(bout)) = (bin, bout) {
                eps.push(*bin);
                eps.push(*bout);
                msc = Some(MscFound { slot, generation: self.gens[slot as usize], interface: i.number, bulk_in: *bin, bulk_out: *bout, path: at.path() });
            }
        }
        self.configure_endpoints(slot, speed, &eps, None)?;

        for (iface, kind, e) in hid {
            let mut layout = None;
            if !matches!(kind, HidKind::Bluetooth | HidKind::BluetoothAcl) {
                if kind == HidKind::Mouse {
                    layout = self.mouse_layout(slot, &iface);
                }
                // SET_PROTOCOL: a mouse's own format, or the boot protocol
                // (a fixed one); SET_IDLE: reports only on change.
                let own = layout.is_some() as u16;
                let _ = self.control_out(slot, Setup { request_type: 0x21, request: 0x0B, value: own, index: iface.number as u16, length: 0 });
                let _ = self.control_out(slot, Setup { request_type: 0x21, request: 0x0A, value: 0, index: iface.number as u16, length: 0 });
            }
            let mem = DmaRegion::new(1024).ok_or("no DMA memory")?;
            let (buf_phys, buf) = (mem.phys(), mem.as_mut_ptr());
            let len = (e.max_packet as usize).clamp(3, if kind == HidKind::BluetoothAcl { 1024 } else { 64 });
            let s = self.slots[slot as usize].as_mut().unwrap();
            s.hid.push(HidEndpoint { _mem: mem, dci: e.dci(), kind, buf_phys, buf, len, last: [0; 8], iface: iface.number, lights: 0xFF, failed: 0, layout, ignore: false });
            if let Some(ring) = s.rings[e.dci() as usize].as_mut() {
                ring.push(buf_phys, len as u32, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP);
            }
            w32(self.db + 4 * slot as u64, e.dci() as u32);
            crate::serial_println!("[XHCI]   {:?} on interface {}", kind, iface.number);
        }
        if let Some(m) = msc {
            crate::serial_println!("[XHCI]   mass storage (bulk-only SCSI)");
            found.push(m);
        }
        if let Some(i) = bluetooth {
            self.bt_found.push(BtFound { slot, generation: self.gens[slot as usize], interface: i.number, vendor: vid, product: pid, acl_out });
        }
        Ok(())
    }

    /// Where a mouse's own reports have its movement, buttons and wheel, from
    /// its report descriptor. None, and why in the log: it's read in the boot
    /// format, which needn't have the wheel.
    fn mouse_layout(&mut self, slot: u8, iface: &Interface) -> Option<super::hid_report::Mouse> {
        let setup = Setup { request_type: 0x81, request: 6, value: (super::DESC_HID_REPORT as u16) << 8, index: iface.number as u16, length: iface.report_len.min(4096) };
        let desc = if iface.report_len == 0 { Err(String::from("it names no report descriptor")) } else { self.control_in(slot, setup) };
        let why = match desc {
            Err(why) => why,
            Ok(desc) => match super::hid_report::Mouse::from_descriptor(&desc) {
                Some(m) => {
                    crate::serial_println!("[XHCI]   its own report format, {}", if m.has_wheel() { "with a wheel" } else { "without a wheel" });
                    return Some(m);
                }
                None => format!("nothing like a mouse in {:02x?}", desc),
            },
        };
        crate::serial_println!("[XHCI]   read in the boot format, perhaps without a wheel: {}", why);
        None
    }

    // -----| hubs |-----

    /// A hub: tell the controller it is one, power its ports, set up what
    /// is plugged into them, and listen on its status-change endpoint for
    /// what is plugged in or out later.
    fn setup_hub(&mut self, slot: u8, at: Attach, config_value: u8, hub: &Interface, found: &mut Vec<MscFound>) -> Result<(), String> {
        if at.tier >= 5 {
            return Err(String::from("hubs nested more than 5 deep"));
        }
        let usb3 = at.speed >= 4;
        self.control_out(slot, Setup::set_configuration(config_value))?;
        if usb3 {
            // SET_HUB_DEPTH: where its ports' route-string nibble goes.
            self.control_out(slot, Setup { request_type: 0x20, request: 12, value: at.tier as u16, index: 0, length: 0 })?;
        }
        let kind: u16 = if usb3 { 0x2A } else { 0x29 };
        let desc = self.control_in(slot, Setup { request_type: 0xA0, request: 6, value: kind << 8, index: 0, length: 16 })?;
        if desc.len() < 7 {
            return Err(String::from("short hub descriptor"));
        }
        let ports = desc[2].min(15);
        let chars = u16::from_le_bytes([desc[3], desc[4]]);
        let power_good_ms = (desc[5] as u64 * 2).max(20);
        // Think time of the transaction translator (high-speed hubs only).
        let ttt = if at.speed == 3 { ((chars >> 5) & 3) as u32 } else { 0 };
        crate::serial_println!("[XHCI]   a {} hub, {} ports", if usb3 { "USB 3" } else { "USB 2" }, ports);

        // The controller must know it is a hub (and its ports) before it
        // routes anything through it.
        let status_ep = hub.endpoints.iter().find(|e| e.kind == 3 && e.is_in()).copied();
        let eps: Vec<Endpoint> = status_ep.into_iter().collect();
        self.configure_endpoints(slot, at.speed, &eps, Some((ports, ttt)))?;
        self.slots[slot as usize].as_mut().unwrap().hub = Some((ports, usb3));

        for p in 1..=ports {
            let _ = self.hub_feature(slot, true, HUB_PORT_POWER, p);
        }
        crate::arch::time::delay_ms(power_good_ms + 100); // power good, then connect debounce

        for p in 1..=ports {
            self.attach_hub_port(slot, p, found);
        }

        // Then listen for changes: one bit per port, bit 0 the hub itself.
        if let Some(e) = status_ep {
            let mem = DmaRegion::new(64).ok_or("no DMA memory")?;
            let (buf_phys, buf) = (mem.phys(), mem.as_mut_ptr());
            let len = (ports as usize / 8 + 1).min(e.max_packet.max(1) as usize);
            let s = self.slots[slot as usize].as_mut().unwrap();
            s.hid.push(HidEndpoint { _mem: mem, dci: e.dci(), kind: HidKind::Hub, buf_phys, buf, len, last: [0; 8], iface: 0, lights: 0xFF, failed: 0, layout: None, ignore: false });
            if let Some(ring) = s.rings[e.dci() as usize].as_mut() {
                ring.push(buf_phys, len as u32, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP);
            }
            w32(self.db + 4 * slot as u64, e.dci() as u32);
        }
        Ok(())
    }

    /// Set up what is connected to port `p` of hub `hub_slot`, if anything:
    /// reset the port, then enumerate the device at the speed it reports.
    fn attach_hub_port(&mut self, hub_slot: u8, p: u8, found: &mut Vec<MscFound>) {
        let Some(s) = self.slots[hub_slot as usize].as_ref() else { return };
        let (at, usb3) = (s.at, s.hub.map_or(false, |h| h.1));
        let mut st = self.hub_port_status(hub_slot, p).unwrap_or((0, 0));
        if usb3 {
            // Link training: wait while the link state is Polling (7).
            crate::arch::time::spin_until(500_000, || {
                st = self.hub_port_status(hub_slot, p).unwrap_or((0, 0));
                (st.0 >> 5) & 0xF != 7
            });
        }
        if st.0 & 1 == 0 {
            return; // nothing connected
        }
        let _ = self.hub_feature(hub_slot, true, HUB_PORT_RESET, p);
        let reset = crate::arch::time::spin_until(500_000, || {
            st = self.hub_port_status(hub_slot, p).unwrap_or((0, 0));
            st.1 & (1 << 4) != 0 && st.0 & (1 << 4) == 0
        });
        self.clear_hub_port_changes(hub_slot, p, usb3);
        crate::arch::time::delay_ms(10); // recovery after reset
        let st = self.hub_port_status(hub_slot, p).unwrap_or((0, 0));
        let speed = if usb3 {
            4
        } else if st.0 & (1 << 9) != 0 {
            2
        } else if st.0 & (1 << 10) != 0 {
            3
        } else {
            1
        };
        let child = Attach {
            root_port: at.root_port,
            route: at.route | (p as u32) << (4 * at.tier),
            tier: at.tier + 1,
            speed,
            tt: match (speed, at.speed) {
                (1 | 2, 3) => Some((hub_slot, p)), // this hub translates
                (1 | 2, _) => at.tt,               // a translator further up, if any
                _ => None,
            },
            parent: (hub_slot, p),
        };
        if !reset || st.0 & 2 == 0 {
            crate::serial_println!("[XHCI] {} port {}: device didn't enable (hub port status {:#06x})", self.name, child.path(), st.0);
            return;
        }
        if let Err(e) = self.enumerate(child, found) {
            crate::serial_println!("[XHCI] {} port {}: {}", self.name, child.path(), e);
        }
    }

    /// Clear every change bit of a hub port (they stay set, and keep being
    /// reported, until cleared one by one).
    fn clear_hub_port_changes(&mut self, hub_slot: u8, p: u8, usb3: bool) {
        // C_PORT_CONNECTION, _ENABLE, _SUSPEND, _OVER_CURRENT, _RESET.
        for f in [HUB_C_PORT_CONNECTION, 17, 18, 19, HUB_C_PORT_RESET] {
            if usb3 && (f == 17 || f == 18) {
                continue; // not USB 3 features
            }
            let _ = self.hub_feature(hub_slot, false, f, p);
        }
        if usb3 {
            for f in [HUB_C_BH_PORT_RESET, HUB_C_PORT_LINK_STATE, 26] {
                let _ = self.hub_feature(hub_slot, false, f, p);
            }
        }
    }

    // -----| hot-plug |-----

    /// The device plugged into (hub slot, port) — slot 0 for a root port.
    fn device_at(&self, parent: (u8, u8)) -> Option<u8> {
        (1..self.slots.len()).find(|&i| self.slots[i].as_ref().is_some_and(|s| s.at.parent == parent)).map(|i| i as u8)
    }

    /// Forget the device in `slot` and everything behind it (a hub's
    /// devices): Disable Slot, and the slot id's generation moves on so a
    /// disk that used it stops. Its DMA memory is given back, unless the
    /// controller didn't answer and may still be using it.
    fn remove(&mut self, slot: u8) {
        let Some(s) = self.slots[slot as usize].as_ref() else { return };
        let path = s.at.path();
        if s.hub.is_some() {
            let ports = s.hub.map_or(0, |h| h.0);
            for p in 1..=ports {
                if let Some(child) = self.device_at((slot, p)) {
                    self.remove(child);
                }
            }
        }
        let off = self.command(0, TRB_DISABLE_SLOT << 10 | (slot as u32) << 24);
        unsafe { self.dcbaa.add(slot as usize).write_volatile(0) };
        let mut gone = self.slots[slot as usize].take();
        if let Some(s) = gone.as_mut() {
            s.release_keys();
        }
        if let Err(why) = off {
            crate::serial_println!("[XHCI] {}: slot {} not given up ({}): its memory is kept", self.name, slot, why);
            core::mem::forget(gone);
        }
        self.gens[slot as usize] = self.gens[slot as usize].wrapping_add(1);
        crate::serial_println!("[XHCI] {} port {}: device gone (slot {})", self.name, path, slot);
    }

    /// Whether `slot` still holds the device a disk found at `generation`.
    pub fn slot_alive(&self, slot: u8, generation: u32) -> bool {
        self.slots.get(slot as usize).is_some_and(|s| s.is_some()) && self.gens[slot as usize] == generation
    }

    /// What `process_events` noted: root ports that changed, hub ports that
    /// changed, keyboard/mouse/hub endpoints that failed.
    fn service(&mut self) -> Vec<MscFound> {
        self.hotplug = false;
        let mut found = Vec::new();

        // Halted interrupt endpoints: Reset Endpoint, move past what was
        // queued, clear the device's halt, queue a transfer again.
        for slot in 1..self.slots.len() as u8 {
            let failed: Vec<(u8, u8, HidKind)> = match self.slots[slot as usize].as_ref() {
                Some(s) => s.hid.iter().filter(|h| h.failed != 0).map(|h| (h.dci, h.failed, h.kind)).collect(),
                None => continue,
            };
            for (dci, cc, kind) in failed {
                let path = self.slots[slot as usize].as_ref().unwrap().at.path();
                crate::serial_println!("[XHCI] {} port {}: {:?} endpoint failed (code {}), resetting it", self.name, path, kind, cc);
                let _ = self.command(0, TRB_RESET_EP << 10 | (dci as u32) << 16 | (slot as u32) << 24);
                let Some(s) = self.slots[slot as usize].as_mut() else { break };
                let Some(ring) = s.rings[dci as usize].as_mut() else { continue };
                let deq = ring.dequeue_pointer();
                let _ = self.command(deq, TRB_SET_TR_DEQUEUE << 10 | (dci as u32) << 16 | (slot as u32) << 24);
                let address = (dci / 2) | 0x80;
                let _ = self.control_out(slot, Setup { request_type: 0x02, request: 1, value: 0, index: address as u16, length: 0 });
                let db = self.db;
                let Some(s) = self.slots[slot as usize].as_mut() else { break };
                if let Some(h) = s.hid.iter_mut().find(|h| h.dci == dci) {
                    h.failed = 0;
                    if let Some(ring) = s.rings[dci as usize].as_mut() {
                        ring.push(h.buf_phys, h.len as u32, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP);
                        w32(db + 4 * slot as u64, dci as u32);
                    }
                }
            }
        }

        // Root ports.
        let ports = core::mem::take(&mut self.root_changes);
        for port in ports {
            let portsc = self.portsc(port);
            let sc = r32(portsc);
            crate::serial_println!("[XHCI] {} port {}: status change (PORTSC {:#x})", self.name, port, sc);
            let reconnected = sc & (1 << 17) != 0; // connect status change
            let disabled = sc & PORT_PED == 0;
            let here = self.device_at((0, port));
            if let Some(d) = here {
                if reconnected || sc & PORT_CCS == 0 || disabled {
                    self.remove(d);
                }
            }
            if sc & PORT_CCS != 0 && self.device_at((0, port)).is_none() {
                crate::arch::time::delay_ms(100); // connect debounce
                self.attach_root_port(port, &mut found);
            } else {
                w32(portsc, (r32(portsc) & PORT_WRITE_MASK) | 0x7F << 17);
            }
        }

        // Hub ports.
        for hub in 1..self.slots.len() as u8 {
            let (bits, usb3) = match self.slots[hub as usize].as_mut() {
                Some(s) if s.hub.is_some() && s.hub_changes != 0 => (core::mem::take(&mut s.hub_changes), s.hub.unwrap().1),
                _ => continue,
            };
            for p in 1..=15u8 {
                if bits & (1 << p) == 0 {
                    continue;
                }
                let Ok(st) = self.hub_port_status(hub, p) else { continue };
                if st.1 == 0 {
                    continue; // already handled (our own reset reports too)
                }
                let path = self.slots[hub as usize].as_ref().map(|s| s.at.path()).unwrap_or_default();
                crate::serial_println!("[XHCI] {} port {}.{}: status {:#06x}, change {:#06x}", self.name, path, p, st.0, st.1);
                if st.1 & (1 << 3) != 0 {
                    crate::serial_println!("[XHCI]   over-current on that port");
                }
                // Connection changed, or the hub disabled the port (an error):
                // whatever was there is gone; set up what is there now.
                let reconnected = st.1 & 1 != 0 || (!usb3 && st.1 & 2 != 0 && st.0 & 2 == 0);
                if let Some(d) = self.device_at((hub, p)) {
                    if reconnected || st.0 & 1 == 0 {
                        self.remove(d);
                    }
                }
                self.clear_hub_port_changes(hub, p, usb3);
                if st.0 & 1 != 0 && self.device_at((hub, p)).is_none() {
                    crate::arch::time::delay_ms(100); // connect debounce
                    self.attach_hub_port(hub, p, &mut found);
                }
            }
        }
        found
    }

    /// SET_FEATURE / CLEAR_FEATURE on a hub port.
    fn hub_feature(&mut self, slot: u8, set: bool, feature: u16, port: u8) -> Result<(), String> {
        let request = if set { 3 } else { 1 };
        self.control_out(slot, Setup { request_type: 0x23, request, value: feature, index: port as u16, length: 0 })
    }

    /// GET_STATUS on a hub port: (wPortStatus, wPortChange).
    fn hub_port_status(&mut self, slot: u8, port: u8) -> Result<(u16, u16), String> {
        let s = self.control_in(slot, Setup { request_type: 0xA3, request: 0, value: 0, index: port as u16, length: 4 })?;
        if s.len() < 4 {
            return Err(String::from("short port status"));
        }
        Ok((u16::from_le_bytes([s[0], s[1]]), u16::from_le_bytes([s[2], s[3]])))
    }

    /// Add endpoints `eps` to the slot. `hub`: the device is a hub with
    /// this many ports and this TT think time.
    fn configure_endpoints(&mut self, slot: u8, speed: u8, eps: &[Endpoint], hub: Option<(u8, u32)>) -> Result<(), String> {
        self.clear_input(slot);
        let max_dci = eps.iter().map(|e| e.dci()).max().unwrap_or(1);
        let mut add = 1u32; // the slot context
        for e in eps {
            let ring = Ring::new().ok_or("no DMA memory")?;
            let ring_phys = ring.phys;
            self.slots[slot as usize].as_mut().unwrap().rings[e.dci() as usize] = Some(ring);
            let ep_type = match (e.kind, e.is_in()) {
                (2, false) => 2,
                (2, true) => 6,
                (3, false) => 3,
                _ => 7,
            };
            // Interrupt interval as 2^n x 125 us.
            let interval = if e.kind == 3 {
                if speed >= 3 {
                    (e.interval.max(1) - 1).min(15) as u32
                } else {
                    let frames = (e.interval.max(1) as u32) * 8;
                    (31 - frames.leading_zeros()).clamp(3, 10)
                }
            } else {
                0
            };
            self.set_ep(slot, e.dci(), ep_type, e.max_packet as u32, interval, ring_phys);
            add |= 1 << e.dci();
        }
        unsafe {
            self.in_ctx(slot, 0).add(1).write_volatile(add);
            // The slot context as it is now, with room for the new endpoints.
            let s = self.slots[slot as usize].as_ref().unwrap();
            core::ptr::copy_nonoverlapping(s.dev_ctx, self.in_ctx(slot, 1) as *mut u8, self.ctx_size);
            let sc = self.in_ctx(slot, 1);
            sc.write_volatile((sc.read_volatile() & !(0x1F << 27)) | (max_dci as u32) << 27);
            if let Some((ports, ttt)) = hub {
                sc.write_volatile(sc.read_volatile() | 1 << 26); // Hub
                let d1 = sc.add(1);
                d1.write_volatile((d1.read_volatile() & 0x00FF_FFFF) | (ports as u32) << 24);
                let d2 = sc.add(2);
                d2.write_volatile((d2.read_volatile() & !(3 << 16)) | ttt << 16);
            }
            // The output context's dword 3 (state, address) means nothing here.
            sc.add(3).write_volatile(0);
        }
        let in_phys = self.slots[slot as usize].as_ref().unwrap().in_phys;
        self.command(in_phys, TRB_CONFIGURE_EP << 10 | (slot as u32) << 24)?;
        Ok(())
    }

    // -----| transfers |-----

    fn control(&mut self, slot: u8, setup: Setup, data_in: bool) -> Result<usize, String> {
        let len = setup.length as usize;
        let ctl_phys = self.ctl_phys;
        let s = self.slots[slot as usize].as_mut().ok_or("no such slot")?;
        let ring = s.rings[1].as_mut().ok_or("no EP0 ring")?;
        let trt = if len == 0 { 0 } else if data_in { 3 } else { 2 };
        ring.push(setup.to_u64(), 8, TRB_SETUP << 10 | TRB_IDT | trt << 16);
        if len > 0 {
            ring.push(ctl_phys, len as u32, TRB_DATA << 10 | (data_in as u32) << 16 | TRB_ISP);
        }
        // Status stage: the opposite direction of the data, IN if none.
        let status_in = len == 0 || !data_in;
        ring.push(0, 0, TRB_STATUS << 10 | TRB_IOC | (status_in as u32) << 16);
        s.done[1] = None;
        w32(self.db + 4 * slot as u64, 1);
        let mut moved = len;
        loop {
            let d = self.wait_transfer(slot, 1, 1_000_000).ok_or("control transfer timed out")?;
            match d.cc {
                CC_SHORT_PACKET => moved = len.saturating_sub(d.remaining as usize), // then the status stage completes
                CC_SUCCESS => return Ok(moved),
                cc => return Err(format!("control transfer failed: code {}", cc)),
            }
        }
    }

    pub fn control_in(&mut self, slot: u8, setup: Setup) -> Result<Vec<u8>, String> {
        let n = self.control(slot, setup, true)?;
        let mut out = vec![0u8; n];
        unsafe { core::ptr::copy_nonoverlapping(self.ctl, out.as_mut_ptr(), n) };
        Ok(out)
    }

    pub fn control_out(&mut self, slot: u8, setup: Setup) -> Result<(), String> {
        self.control(slot, setup, false).map(|_| ())
    }

    /// A Bluetooth HCI command: a class request to the adapter's interface
    /// carrying the command packet.
    pub fn hci_command(&mut self, slot: u8, interface: u8, packet: &[u8]) -> Result<(), String> {
        self.control_out_data(slot, Setup { request_type: 0x20, request: 0, value: 0, index: interface as u16, length: 0 }, packet)
    }

    /// ACL data for a Bluetooth adapter: one packet (header and data, at
    /// most a page) on its bulk-OUT endpoint `dci`.
    pub fn acl_send(&mut self, slot: u8, dci: u8, packet: &[u8]) -> Result<(), String> {
        if self.bt_dma.is_none() {
            self.bt_dma = Some(dma(4096).ok_or("no DMA memory")?);
        }
        let (phys, virt) = self.bt_dma.unwrap();
        let n = packet.len().min(4096);
        unsafe { core::ptr::copy_nonoverlapping(packet.as_ptr(), virt, n) };
        match self.bulk(slot, dci, phys, n, 200_000) {
            Ok(_) => Ok(()),
            Err(cc) => Err(format!("ACL out failed: code {}", cc)),
        }
    }

    /// A control request with `data` for the device (at most a page).
    fn control_out_data(&mut self, slot: u8, mut setup: Setup, data: &[u8]) -> Result<(), String> {
        let n = data.len().min(4096);
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), self.ctl, n) };
        setup.length = n as u16;
        self.control(slot, setup, false).map(|_| ())
    }

    /// Every keyboard whose lock lights differ from LOCK_LIGHTS gets them:
    /// HID SET_REPORT, an output report of one byte. A keyboard that refuses
    /// isn't asked again until the lights change.
    fn send_lock_lights(&mut self) {
        let want = super::hid::LOCK_LIGHTS.load(core::sync::atomic::Ordering::Relaxed);
        let mut todo: Vec<(u8, u8)> = Vec::new();
        for (slot, s) in self.slots.iter_mut().enumerate() {
            let Some(s) = s.as_mut() else { continue };
            for h in s.hid.iter_mut().filter(|h| h.kind == HidKind::Keyboard && h.lights != want) {
                h.lights = want;
                todo.push((slot as u8, h.iface));
            }
        }
        for (slot, iface) in todo {
            let setup = Setup { request_type: 0x21, request: 0x09, value: 0x0200, index: iface as u16, length: 1 };
            match self.control_out_data(slot, setup, &[want]) {
                Ok(()) => crate::serial_println!("[XHCI] slot {}: keyboard lights {:#x}", slot, want),
                Err(why) => crate::serial_println!("[XHCI] slot {}: keyboard lights not set: {}", slot, why),
            }
        }
    }

    /// A bulk transfer of `len` bytes at physical `phys` (contiguous) on
    /// endpoint `dci`. Returns the bytes moved, or the completion code.
    pub fn bulk(&mut self, slot: u8, dci: u8, phys: u64, len: usize, timeout_us: u64) -> Result<usize, u8> {
        let db = self.db;
        let s = self.slots[slot as usize].as_mut().ok_or(0u8)?;
        let ring = s.rings[dci as usize].as_mut().ok_or(0u8)?;
        // One TRB per page (a TRB mustn't cross a 64 KiB boundary), chained.
        let mut trbs: Vec<(u64, usize, usize)> = Vec::new(); // (trb, offset, length)
        let mut off = 0usize;
        loop {
            let at = phys + off as u64;
            let n = ((4096 - (at & 0xFFF)) as usize).min(len - off);
            let last = off + n >= len;
            let ctrl = TRB_NORMAL << 10 | TRB_ISP | if last { TRB_IOC } else { TRB_CH };
            trbs.push((ring.push(at, n as u32, ctrl), off, n));
            off += n;
            if last {
                break;
            }
        }
        s.done[dci as usize] = None;
        w32(db + 4 * slot as u64, dci as u32);
        let d = self.wait_transfer(slot, dci, timeout_us).ok_or(0u8)?;
        match d.cc {
            CC_SUCCESS => Ok(len - d.remaining as usize),
            CC_SHORT_PACKET => {
                // The TD ended at the TRB the event names.
                let (_, o, n) = trbs.iter().find(|t| t.0 == d.trb).copied().unwrap_or((0, 0, len));
                Ok(o + n.saturating_sub(d.remaining as usize))
            }
            cc => Err(cc),
        }
    }

    /// After a stall: Reset Endpoint, point the ring past what was queued,
    /// and clear the device's halt (CLEAR_FEATURE ENDPOINT_HALT).
    pub fn recover_endpoint(&mut self, slot: u8, ep: &Endpoint) {
        let dci = ep.dci();
        let _ = self.command(0, TRB_RESET_EP << 10 | (dci as u32) << 16 | (slot as u32) << 24);
        let deq = self.slots[slot as usize].as_ref().and_then(|s| s.rings[dci as usize].as_ref()).map(|r| r.dequeue_pointer());
        if let Some(deq) = deq {
            let _ = self.command(deq, TRB_SET_TR_DEQUEUE << 10 | (dci as u32) << 16 | (slot as u32) << 24);
        }
        let _ = self.control_out(slot, Setup { request_type: 0x02, request: 1, value: 0, index: ep.address as u16, length: 0 });
    }
}

/// USB legacy support (extended capability 1): ask the firmware to give
/// the controller up, and turn off the SMIs it uses to emulate PS/2.
fn take_from_firmware(base: u64, hcc1: u32) {
    let mut off = ((hcc1 >> 16) as u64) << 2;
    while off != 0 {
        let at = base + off;
        let cap = r32(at);
        if cap & 0xFF == 1 {
            if cap & (1 << 16) != 0 {
                w32(at, cap | 1 << 24); // OS owned
                let released = crate::arch::time::spin_until(1_000_000, || r32(at) & (1 << 16) == 0);
                crate::serial_println!("[XHCI] BIOS handoff: {}", if released { "the firmware let go" } else { "WARN: the firmware kept it" });
            }
            // USBLEGCTLSTS: SMI enables off, change bits cleared.
            w32(at + 4, (r32(at + 4) & !0xE01F) | 0xE000_0000);
            return;
        }
        let next = ((cap >> 8) & 0xFF) as u64;
        if next == 0 {
            return;
        }
        off += next << 2;
    }
}
