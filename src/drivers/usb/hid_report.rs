// =============================================================================
// VEILOS: HID report descriptors
// =============================================================================
//
// A HID device describes its own reports: which bits are a button, a movement
// or the wheel (HID 1.11, 6.2.2). `Descriptor` lists those fields and `Mouse` picks
// a mouse's out of them (drivers::touchpad a touchpad's).
//
// A mouse has to be read this way for its wheel: the boot protocol's mouse
// report is three bytes, buttons and movement (HID 1.11, appendix B.2), and
// many mice send no more than that while they're told to use it.
//
// The descriptor comes from the device, so nothing in it is believed: the
// host tests fuzz this file (tools/hosttests).

use alloc::vec::Vec;

pub const PAGE_DESKTOP: u16 = 0x01;
pub const PAGE_BUTTON: u16 = 0x09;

/// More than any real device has; a descriptor asking for more is cut off.
const MAX_FIELDS: usize = 512;
/// Bits in the longest report taken (a transfer here is at most 1024 bytes).
const MAX_BITS: u32 = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Input,
    Output,
    Feature,
}

/// One value in a report.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub kind: Kind,
    /// The report it's in; 0: the device doesn't number its reports.
    pub report: u8,
    /// Where it starts, in bits, after the report's number.
    pub at: u32,
    pub bits: u32,
    pub page: u16,
    pub usage: u16,
    pub min: i32,
    pub max: i32,
    /// The same range in the world, and its unit: 0 to 0 if it isn't said.
    phys: (i32, i32),
    unit: u32,
    exponent: i32,
    /// A change, not a position.
    pub relative: bool,
    /// The outermost collection it's in, counted from 0, and that one's usage
    /// (page << 16 | usage): what kind of device this part is.
    pub application: (u16, u32),
}

impl Field {
    /// How long the whole range is, in micrometres; None if it isn't a length.
    pub fn size_um(&self) -> Option<i64> {
        // Centimetres, or inches; the exponent of ten is a signed half byte.
        let one = match self.unit {
            0x11 => 10_000,
            0x13 => 25_400,
            _ => return None,
        };
        let v = (self.phys.1 as i64 - self.phys.0 as i64).checked_mul(one)?;
        let ten = 10i64.checked_pow(self.exponent.unsigned_abs())?;
        if self.exponent < 0 { Some(v / ten) } else { v.checked_mul(ten) }
    }

    /// The value in `data`, a report without its number; None if it's cut short.
    pub fn get(&self, data: &[u8]) -> Option<i32> {
        if self.bits == 0 || self.bits > 32 || (self.at + self.bits) as usize > data.len() * 8 {
            return None;
        }
        let mut v = 0u32;
        for i in 0..self.bits {
            let bit = (self.at + i) as usize;
            v |= ((data[bit / 8] >> (bit % 8) & 1) as u32) << i;
        }
        // Signed if the smallest value is: the sign is the field's top bit.
        if self.min < 0 && self.bits < 32 && v >> (self.bits - 1) & 1 != 0 {
            v |= u32::MAX << self.bits;
        }
        Some(v as i32)
    }
}

/// The items that last until changed ("global").
#[derive(Clone, Copy, Default)]
struct Global {
    page: u16,
    min: i32,
    max: i32,
    phys: (i32, i32),
    unit: u32,
    exponent: i32,
    size: u32,
    count: u32,
    report: u8,
}

/// A report descriptor, read. Arrays (a keyboard's list of keys) and padding
/// take up room, but aren't among the fields.
#[derive(Clone, Debug, Default)]
pub struct Descriptor {
    pub fields: Vec<Field>,
    /// Each report's length in bits.
    lengths: Vec<(Kind, u8, u32)>,
}

impl Descriptor {
    pub fn parse(desc: &[u8]) -> Self {
        let mut lengths = Vec::new();
        Descriptor { fields: fields(desc, &mut lengths), lengths }
    }

    /// How long a report is, in bits, without its number.
    pub fn bits(&self, kind: Kind, report: u8) -> u32 {
        self.lengths.iter().find(|l| (l.0, l.1) == (kind, report)).map_or(0, |l| l.2)
    }
}

/// `used`: the bits so far in each report.
fn fields(desc: &[u8], used: &mut Vec<(Kind, u8, u32)>) -> Vec<Field> {
    let mut out: Vec<Field> = Vec::new();
    let mut g = Global::default();
    let mut stack: Vec<Global> = Vec::new();
    let mut usages: Vec<u32> = Vec::new();
    let mut usage_min = 0u32;
    let mut depth = 0u32;
    let mut application = (0u16, 0u32);
    let mut applications = 0u16;

    let mut i = 0;
    while i < desc.len() {
        let head = desc[i];
        i += 1;
        if head == 0xFE {
            // A long item: its length, its tag, its data. None are defined.
            let Some(&n) = desc.get(i) else { break };
            i += 2 + n as usize;
            continue;
        }
        let n = [0, 1, 2, 4][(head & 3) as usize];
        let Some(data) = desc.get(i..i + n) else { break };
        i += n;
        let u = data.iter().rev().fold(0u32, |v, &b| v << 8 | b as u32);
        let s = match n {
            1 => u as u8 as i8 as i32,
            2 => u as u16 as i16 as i32,
            _ => u as i32,
        };
        // A usage of 4 bytes names its page too.
        let whole = |page: u16| if n == 4 { u } else { (page as u32) << 16 | u & 0xFFFF };
        match head & 0xFC {
            // Global items.
            0x04 => g.page = u as u16,
            0x14 => g.min = s,
            // Not negative above a minimum that isn't: 25 FF is then 255.
            0x24 => g.max = if g.min >= 0 { u.min(i32::MAX as u32) as i32 } else { s },
            0x34 => g.phys.0 = s,
            0x44 => g.phys.1 = if g.phys.0 >= 0 { u.min(i32::MAX as u32) as i32 } else { s },
            0x54 => g.exponent = (u as i32 & 0xF ^ 8) - 8,
            0x64 => g.unit = u,
            0x74 => g.size = u,
            0x84 => g.report = u as u8,
            0x94 => g.count = u,
            0xA4 if stack.len() < 16 => stack.push(g),
            0xB4 => g = stack.pop().unwrap_or(g),
            // Local items.
            0x08 if usages.len() < MAX_FIELDS => usages.push(whole(g.page)),
            0x18 => usage_min = whole(g.page),
            0x28 => {
                let room = MAX_FIELDS - usages.len();
                usages.extend((usage_min..=whole(g.page)).take(room));
            }
            // Main items.
            0xA0 => {
                if depth == 0 {
                    application = (applications, usages.first().copied().unwrap_or(0));
                    applications = applications.saturating_add(1);
                }
                depth += 1;
                usages.clear();
            }
            0xC0 => {
                depth = depth.saturating_sub(1);
                usages.clear();
            }
            tag @ (0x80 | 0x90 | 0xB0) => {
                let kind = match tag { 0x80 => Kind::Input, 0x90 => Kind::Output, _ => Kind::Feature };
                let k = match used.iter().position(|e| (e.0, e.1) == (kind, g.report)) {
                    Some(k) => k,
                    None => {
                        used.push((kind, g.report, 0));
                        used.len() - 1
                    }
                };
                let start = used[k].2;
                let room = g.size.checked_mul(g.count).and_then(|b| b.checked_add(start)).filter(|&e| e <= MAX_BITS);
                // Where the rest of it is can't be known.
                let Some(end) = room else { break };
                used[k].2 = end;
                // Bit 0: padding. Bit 1: variable, one field for each value.
                if u & 1 == 0 && u & 2 != 0 && g.size > 0 {
                    for c in 0..g.count {
                        // Fewer usages than fields: the last is for the rest.
                        let Some(&usage) = usages.get(c as usize).or(usages.last()) else { break };
                        if out.len() >= MAX_FIELDS {
                            return out;
                        }
                        out.push(Field {
                            kind, report: g.report, at: start + c * g.size, bits: g.size,
                            page: (usage >> 16) as u16, usage: usage as u16,
                            min: g.min, max: g.max, phys: g.phys, unit: g.unit, exponent: g.exponent, relative: u & 4 != 0, application,
                        });
                    }
                }
                usages.clear();
            }
            _ => {}
        }
    }
    out
}

/// Where a mouse's report has what VEILOS uses.
#[derive(Clone, Debug)]
pub struct Mouse {
    /// Its report's number, the first byte of each; 0: reports have none.
    report: u8,
    buttons: Vec<Field>,
    x: Field,
    y: Field,
    wheel: Option<Field>,
}

/// What a mouse's report says: `dy` down, `wheel` away from the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moved {
    pub buttons: u8,
    pub dx: i32,
    pub dy: i32,
    pub wheel: i32,
}

impl Mouse {
    /// None if the descriptor has no movement in the way a mouse has it.
    pub fn from_descriptor(desc: &[u8]) -> Option<Self> {
        let fields = Descriptor::parse(desc).fields;
        let input = |f: &&Field| f.kind == Kind::Input;
        let axis = |usage: u16| move |f: &&Field| f.page == PAGE_DESKTOP && f.usage == usage && f.relative && f.bits <= 32;
        let x = *fields.iter().filter(input).find(axis(0x30))?;
        let same = |f: &&Field| f.kind == Kind::Input && f.report == x.report && f.application.0 == x.application.0;
        let y = *fields.iter().filter(same).find(axis(0x31))?;
        Some(Mouse {
            report: x.report,
            buttons: fields.iter().filter(same).filter(|f| f.page == PAGE_BUTTON && (1..=5).contains(&f.usage)).copied().collect(),
            x,
            y,
            wheel: fields.iter().filter(same).find(axis(0x38)).copied(),
        })
    }

    pub fn has_wheel(&self) -> bool {
        self.wheel.is_some()
    }

    /// None for another of the device's reports, or one that's cut short.
    pub fn read(&self, report: &[u8]) -> Option<Moved> {
        let data = match (self.report, report.split_first()?) {
            (0, _) => report,
            (n, (&first, rest)) if first == n => rest,
            _ => return None,
        };
        let mut buttons = 0;
        for b in &self.buttons {
            if b.get(data)? != 0 {
                buttons |= 1 << (b.usage - 1);
            }
        }
        Some(Moved {
            buttons,
            dx: self.x.get(data)?.clamp(-32768, 32767),
            dy: self.y.get(data)?.clamp(-32768, 32767),
            wheel: self.wheel.and_then(|w| w.get(data)).unwrap_or(0).clamp(-127, 127),
        })
    }
}
