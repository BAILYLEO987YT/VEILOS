// =============================================================================
// VEILOS: USB
// =============================================================================
//
// xHCI host controllers (`xhci.rs`), which on a PC since about 2015 carry
// every USB port, with three kinds of device on them:
//
//   * keyboards in HID boot protocol, and mice in the report format they
//     describe themselves (`hid.rs`, `hid_report.rs`): their reports
//     become the set-1 scancodes and mouse movement the PS/2 drivers produce,
//     so everything above sees one keyboard and one mouse;
//   * mass storage, bulk-only transport with SCSI commands (`msc.rs`): a
//     `block::Transport`, so a USB stick's VEILOS volume can be `/`.
//
// Hubs (USB 2 and USB 3, up to the 5 tiers USB allows) are set up at
// start-up like the root ports: their ports powered and reset, and what is
// plugged into them enumerated, with route strings and, for low/full-speed
// devices behind a high-speed hub, its transaction translator.
//
// Hot-plug: root port changes (port status events) and hub port changes
// (each hub's status-change endpoint) are noted as events arrive, and
// `hotplug_task` sets up what was plugged in and forgets what was pulled
// out. A keyboard, mouse or hub endpoint that fails (a transaction error,
// say, when a power surge on a bus-powered hub upsets it) is reset there
// too. A USB disk plugged in later mounts read-only under /mnt; one pulled
// out stops answering (its mount stays, with errors).
//
// Commands and bulk transfers spin until their own completion. Keyboard and
// mouse reports and hot-plug changes come with the controller's interrupt
// (MSI or MSI-X to the BSP), or from the BSP's timer tick on a controller
// without one. Not yet: isochronous transfers, USB 2 EHCI controllers.

pub mod bt;
pub mod hid;
pub mod hid_report;
pub mod msc;
pub mod sbc;
pub mod xhci;

/// xHCI controllers (class 0C, subclass 03, interface 30). Bound by
/// `hal::bind` with the other serial-bus devices, before the root volume is
/// chosen, so a USB stick can hold it.
pub const XHCI_DRIVER: crate::hal::Driver = crate::hal::Driver {
    name: "xhci",
    class: crate::hal::DeviceClass::SerialBus,
    matches: |d| d.class == 0x0C && d.subclass == 0x03 && d.prog_if == 0x30,
    probe: xhci::probe,
    remove: None,
    suspend: Some(xhci::suspend),
    resume: Some(xhci::resume),
};

/// Collect keyboard and mouse reports now (the power code's key wait, with
/// interrupts off). Skips a controller that a transfer is using (it
/// collects them itself).
pub fn poll() {
    xhci::poll_all();
}

/// From the BSP's timer interrupt (tick `n`): poll controllers that have no
/// interrupt of their own, and the rest every 10 ms in case one was missed.
pub fn tick(n: u64) {
    xhci::tick(n);
}

/// `tick` is needed every millisecond.
pub fn needs_tick() -> bool {
    xhci::polled()
}

/// Set up devices plugged in after start-up and forget those pulled out,
/// every 100 ms. On the executor: setting a device up takes a few hundred
/// milliseconds, which only happens when something was plugged in.
pub async fn hotplug_task() {
    loop {
        crate::arch::interrupts::SleepFuture::new(100).await;
        xhci::service_hotplug();
    }
}

// -----| standard requests and descriptors |-----

/// A control request's setup packet.
#[derive(Clone, Copy, Debug)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    pub fn to_u64(self) -> u64 {
        self.request_type as u64
            | (self.request as u64) << 8
            | (self.value as u64) << 16
            | (self.index as u64) << 32
            | (self.length as u64) << 48
    }

    pub fn get_descriptor(kind: u8, index: u8, length: u16) -> Self {
        Self { request_type: 0x80, request: 6, value: (kind as u16) << 8 | index as u16, index: 0, length }
    }

    pub fn set_configuration(value: u8) -> Self {
        Self { request_type: 0x00, request: 9, value: value as u16, index: 0, length: 0 }
    }
}

pub const DESC_DEVICE: u8 = 1;
pub const DESC_CONFIG: u8 = 2;
pub const DESC_HID: u8 = 0x21;
pub const DESC_HID_REPORT: u8 = 0x22;
pub const DESC_INTERFACE: u8 = 4;
pub const DESC_ENDPOINT: u8 = 5;

/// An endpoint from a configuration descriptor.
#[derive(Clone, Copy, Debug)]
pub struct Endpoint {
    /// bEndpointAddress: number in bits 3:0, IN when bit 7 is set.
    pub address: u8,
    /// bmAttributes bits 1:0: 0 control, 1 isochronous, 2 bulk, 3 interrupt.
    pub kind: u8,
    pub max_packet: u16,
    pub interval: u8,
}

impl Endpoint {
    pub fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }
    /// xHCI's Device Context Index: endpoint number * 2, plus 1 for IN.
    pub fn dci(&self) -> u8 {
        (self.address & 0x0F) * 2 + self.is_in() as u8
    }
}

/// An interface and its endpoints.
#[derive(Clone, Debug)]
pub struct Interface {
    pub number: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    /// A HID interface: how long its report descriptor is (0: it has none).
    pub report_len: u16,
    pub endpoints: alloc::vec::Vec<Endpoint>,
}

/// The interfaces of a configuration descriptor (all of wTotalLength).
pub fn parse_config(desc: &[u8]) -> alloc::vec::Vec<Interface> {
    let mut out: alloc::vec::Vec<Interface> = alloc::vec::Vec::new();
    let mut at = 0;
    while at + 2 <= desc.len() {
        let len = desc[at] as usize;
        if len < 2 || at + len > desc.len() {
            break;
        }
        let d = &desc[at..at + len];
        match d[1] {
            DESC_INTERFACE if len >= 9 => out.push(Interface {
                number: d[2],
                class: d[5],
                subclass: d[6],
                protocol: d[7],
                report_len: 0,
                endpoints: alloc::vec::Vec::new(),
            }),
            // bNumDescriptors, then the type and length of each: the report
            // descriptor comes first.
            DESC_HID if len >= 9 && d[6] == DESC_HID_REPORT => {
                if let Some(i) = out.last_mut() {
                    i.report_len = u16::from_le_bytes([d[7], d[8]]);
                }
            }
            DESC_ENDPOINT if len >= 7 => {
                if let Some(i) = out.last_mut() {
                    i.endpoints.push(Endpoint {
                        address: d[2],
                        kind: d[3] & 3,
                        max_packet: u16::from_le_bytes([d[4], d[5]]) & 0x7FF,
                        interval: d[6],
                    });
                }
            }
            _ => {}
        }
        at += len;
    }
    out
}
