//! Where the firmware says a HID over I2C device is: `PNP0C50` in its ACPI
//! tables, with the address on the bus in `_CRS`, the register its HID
//! descriptor is at in `_DSM`, and the controller it's under.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use super::i2c::Timing;
use crate::sys::aml::{Host, Interp, NodeId, Object};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    /// The controller on PCI bus 0: device and function.
    pub controller: (u8, u8),
    pub address: u8,
    /// How fast the bus may be, in Hz.
    pub speed: u32,
    pub register: u16,
    /// The controller's times for 400 kHz, if the firmware has them.
    pub timing: Option<Timing>,
}

/// 3CDFF6F7-4267-4555-AD05-B30A3D8938DE, as ACPI writes a GUID.
const HID_OVER_I2C: [u8; 16] = [0xF7, 0xF6, 0xDF, 0x3C, 0x67, 0x42, 0x55, 0x45, 0xAD, 0x05, 0xB3, 0x0A, 0x3D, 0x89, 0x38, 0xDE];

/// Every one that's there; `log` hears of those that can't be used.
pub fn find<H: Host>(i: &mut Interp<H>, mut log: impl FnMut(&str)) -> Vec<Found> {
    let mut out = Vec::new();
    for n in i.devices("PNP0C50") {
        match one(i, n) {
            Ok(f) => out.push(f),
            Err(why) => log(&alloc::format!("{}: {}", i.path_of(n), why)),
        }
    }
    out
}

fn one<H: Host>(i: &mut Interp<H>, n: NodeId) -> Result<Found, String> {
    let crs = match i.call(n, "_CRS", &[]) {
        Some(Ok(Object::Buf(b))) => b.borrow().clone(),
        Some(Err(e)) => return Err(alloc::format!("_CRS: {}", e.0)),
        _ => return Err(String::from("no _CRS")),
    };
    let (address, speed) = serial_bus(&crs).ok_or("no I2C address in its _CRS")?;
    let args = [
        Object::Buf(Rc::new(RefCell::new(HID_OVER_I2C.to_vec()))), Object::Int(1), Object::Int(1),
        Object::Pkg(Rc::new(RefCell::new(Vec::new()))),
    ];
    let register = match i.call(n, "_DSM", &args) {
        Some(Ok(Object::Int(v))) if v <= 0xFFFF => v as u16,
        Some(Err(e)) => return Err(alloc::format!("_DSM: {}", e.0)),
        _ => return Err(String::from("no HID descriptor register from its _DSM")),
    };
    let bus = i.parent(n);
    let adr = match i.call(bus, "_ADR", &[]) {
        Some(Ok(Object::Int(v))) if v >> 16 < 32 && v & 0xFFFF < 8 => v,
        _ => return Err(String::from("its controller isn't a PCI device")),
    };
    // High and low time and SDA's hold, for fast mode.
    let timing = match i.call(bus, "FMCN", &[]) {
        Some(Ok(Object::Pkg(p))) => match p.borrow().iter().map(|o| o.as_int()).collect::<Vec<_>>()[..] {
            [Some(high @ 6..=0xFFFF), Some(low @ 8..=0xFFFF), Some(hold @ 0..=0xFFFF)] => {
                Some(Timing { high: high as u16, low: low as u16, hold: hold as u16 })
            }
            _ => None,
        },
        _ => None,
    };
    Ok(Found { name: i.path_of(n), controller: ((adr >> 16) as u8, adr as u8), address, speed, register, timing })
}

/// The first I2C device in a resource list: its 7-bit address and speed.
fn serial_bus(b: &[u8]) -> Option<(u8, u32)> {
    let mut at = 0;
    while let Some(&tag) = b.get(at) {
        if tag & 0x80 == 0 {
            // The end tag, or a small one: its length is in the tag.
            if tag >> 3 == 0xF {
                return None;
            }
            at += 1 + (tag & 7) as usize;
            continue;
        }
        let len = 3 + u16::from_le_bytes([*b.get(at + 1)?, *b.get(at + 2)?]) as usize;
        let d = b.get(at..at + len)?;
        // A serial bus, of type I2C, with a 7-bit address.
        if tag == 0x8E && len >= 18 && d[5] == 1 && d[7] & 1 == 0 {
            let address = u16::from_le_bytes([d[16], d[17]]);
            if (0x08..0x78).contains(&address) {
                return Some((address as u8, u32::from_le_bytes([d[12], d[13], d[14], d[15]])));
            }
        }
        at += len;
    }
    None
}
