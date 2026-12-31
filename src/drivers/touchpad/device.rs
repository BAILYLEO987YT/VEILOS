//! A touchpad that speaks HID over I2C (Microsoft's "HID over I2C protocol
//! specification", 1.0) and Windows' Precision Touchpad reports: every
//! finger's place, which `gestures` makes a pointer, taps and scrolling of.
//! Until it's told to report so (Input Mode 3) it is a mouse.
//!
//! What it says is checked: the host tests run it against a made-up one.

use alloc::string::String;
use alloc::vec::Vec;

use super::gestures::{Contact, Frame, FINGERS};
use super::Bus;
use crate::drivers::usb::hid_report::{Descriptor, Field, Kind, Mouse, PAGE_BUTTON, PAGE_DESKTOP};

const PAGE_DIGITIZER: u16 = 0x0D;
/// A collection's page and usage: a touchpad.
const TOUCHPAD: u32 = 0x000D_0005;
const FEATURE: u8 = 3;
/// Commands (the high byte of the command register).
const RESET: u8 = 1;
const SET_REPORT: u8 = 3;
const SET_POWER: u8 = 8;

/// Where one finger's values are in a report.
#[derive(Clone, Debug)]
struct Finger {
    tip: Field,
    sure: Option<Field>,
    id: Field,
    x: Field,
    y: Field,
}

/// Where a Precision Touchpad's reports have what VEILOS uses.
#[derive(Clone, Debug)]
struct Layout {
    report: u8,
    fingers: Vec<Finger>,
    count: Option<Field>,
    button: Option<Field>,
    /// Its settings: Input Mode, and whether it reports its surface and its
    /// button.
    mode: Field,
    switches: Vec<Field>,
}

impl Layout {
    fn find(d: &Descriptor) -> Option<Self> {
        let of = |kind: Kind| d.fields.iter().filter(move |f| f.kind == kind);
        let pad = |page: u16, usage: u16| of(Kind::Input).filter(move |f| f.application.1 == TOUCHPAD && (f.page, f.usage) == (page, usage));
        let first = pad(PAGE_DIGITIZER, 0x42).next()?;
        let same = |f: &&Field| f.report == first.report;
        // Each finger has its own of each, in the same order.
        let nth = |page: u16, usage: u16, n: usize| pad(page, usage).filter(same).nth(n).copied();
        let mut fingers = Vec::new();
        while fingers.len() < FINGERS {
            let n = fingers.len();
            let all = (nth(PAGE_DIGITIZER, 0x42, n), nth(PAGE_DIGITIZER, 0x51, n), nth(PAGE_DESKTOP, 0x30, n), nth(PAGE_DESKTOP, 0x31, n));
            let (Some(tip), Some(id), Some(x), Some(y)) = all else { break };
            if x.max <= x.min || y.max <= y.min {
                return None;
            }
            fingers.push(Finger { tip, id, x, y, sure: nth(PAGE_DIGITIZER, 0x47, n) });
        }
        let setting = |usage: u16| of(Kind::Feature).find(|f| (f.page, f.usage) == (PAGE_DIGITIZER, usage)).copied();
        (!fingers.is_empty()).then_some(())?;
        Some(Layout {
            report: first.report,
            fingers,
            count: nth(PAGE_DIGITIZER, 0x54, 0),
            button: pad(PAGE_BUTTON, 1).find(same).copied(),
            mode: setting(0x52)?,
            switches: [0x57, 0x58].into_iter().filter_map(setting).collect(),
        })
    }
}

/// A field's value in micrometres from the pad's edge. A pad that doesn't
/// say how large it is, or says something odd, is taken to be 100 mm wide.
fn micrometres(f: &Field, v: i32) -> i32 {
    let span = (f.max as i64 - f.min as i64).max(1);
    ((v.clamp(f.min, f.max) as i64 - f.min as i64) * size(f) / span) as i32
}

fn size(f: &Field) -> i64 {
    match f.size_um() {
        Some(s) if (10_000..=400_000).contains(&s) => s,
        _ => if f.usage == 0x30 { 100_000 } else { 60_000 },
    }
}

/// At most so many reports in one look, and so many waits (1 ms) for the
/// rest of a frame that has begun.
const REPORTS: usize = 16;
const WAITS: u32 = 3;

pub enum Said {
    Fingers(Frame),
    /// Still, or again, a mouse: buttons, dx, dy, wheel.
    Mouse(crate::drivers::usb::hid_report::Moved),
}

pub struct Device<B: Bus> {
    bus: B,
    /// Where its HID descriptor is.
    register: u16,
    /// The registers it named. (Its reports come without naming one.)
    command: u16,
    data: u16,
    longest: usize,
    pub vendor: u16,
    pub product: u16,
    descriptor: Descriptor,
    layout: Option<Layout>,
    mouse: Option<Mouse>,
    last: Vec<u8>,
    /// What a look at it began with last (a report's length), for the log.
    pub answer: u16,
    /// Fingers of a frame that comes in several reports, and how many it has.
    part: Vec<Contact>,
    due: usize,
    /// Its button, which only the first report has: the others say 0.
    button: bool,
    /// The last look at it.
    looked: u64,
}

fn word(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn hid_descriptor(bus: &mut impl Bus, register: u16) -> Result<[u8; 30], String> {
    let mut h = [0u8; 30];
    // It may be asleep: the first try wakes it.
    if bus.transfer(&register.to_le_bytes(), &mut h).is_err() {
        bus.sleep_ms(5);
        bus.transfer(&register.to_le_bytes(), &mut h)?;
    }
    if word(&h, 0) != 30 || word(&h, 2) != 0x0100 {
        return Err(alloc::format!("its HID descriptor isn't one: {:02x?}", h));
    }
    Ok(h)
}

impl<B: Bus> Device<B> {
    /// Find out what's there, by the HID descriptor at `register`, and make
    /// it report fingers.
    pub fn new(mut bus: B, register: u16) -> Result<Self, String> {
        let h = hid_descriptor(&mut bus, register)?;
        let mut d = Device {
            bus, register, command: word(&h, 16), data: word(&h, 18), longest: (word(&h, 10) as usize).clamp(4, 256),
            vendor: word(&h, 20), product: word(&h, 22),
            descriptor: Descriptor::default(), layout: None, mouse: None, last: Vec::new(), answer: 0, part: Vec::new(), due: 0, button: false, looked: 0,
        };
        d.reset()?;
        let mut desc = alloc::vec![0u8; (word(&h, 4) as usize).min(4096)];
        d.bus.transfer(&word(&h, 6).to_le_bytes(), &mut desc)?;
        d.descriptor = Descriptor::parse(&desc);
        d.layout = Layout::find(&d.descriptor);
        d.mouse = Mouse::from_descriptor(&desc);
        if d.layout.is_none() && d.mouse.is_none() {
            return Err(alloc::format!("neither a touchpad nor a mouse: {:02x?}", desc));
        }
        d.report_fingers()?;
        Ok(d)
    }

    pub fn bus(&mut self) -> &mut B {
        &mut self.bus
    }

    /// How many fingers it tells apart; 0: it's read as a mouse.
    pub fn fingers(&self) -> usize {
        self.layout.as_ref().map_or(0, |l| l.fingers.len())
    }

    /// The pad's width and height, in micrometres.
    pub fn size(&self) -> (i32, i32) {
        self.layout.as_ref().map_or((0, 0), |l| (size(&l.fingers[0].x) as i32, size(&l.fingers[0].y) as i32))
    }

    /// After a sleep: everything again but reading what its reports are like.
    /// (Its HID descriptor is read, to know that it's there and itself.)
    pub fn wake(&mut self) -> Result<(), String> {
        let h = hid_descriptor(&mut self.bus, self.register)?;
        let is = (word(&h, 20), word(&h, 22));
        if is != (self.vendor, self.product) {
            return Err(alloc::format!("it says it's {:04x}:{:04x} now", is.0, is.1));
        }
        self.reset()?;
        self.report_fingers()
    }

    fn command(&mut self, low: u8, op: u8, rest: &[u8]) -> Result<(), &'static str> {
        let c = self.command.to_le_bytes();
        let mut b = alloc::vec![c[0], c[1], low, op];
        b.extend_from_slice(rest);
        self.bus.transfer(&b, &mut [])
    }

    fn reset(&mut self) -> Result<(), &'static str> {
        if self.command(0, SET_POWER, &[]).is_err() {
            self.bus.sleep_ms(5);
            self.command(0, SET_POWER, &[])?;
        }
        self.bus.sleep_ms(60);
        self.command(0, RESET, &[])?;
        // Done, it has a report of no length waiting.
        self.bus.sleep_ms(100);
        self.last.clear();
        self.part.clear();
        self.due = 0;
        let mut b = alloc::vec![0u8; self.longest];
        self.bus.transfer(&[], &mut b)?;
        // (Some sleep again after a reset.)
        self.command(0, SET_POWER, &[])?;
        self.bus.sleep_ms(10);
        Ok(())
    }

    /// Set these fields of one feature report; its others are 0.
    fn set_feature(&mut self, report: u8, values: &[(Field, u32)]) -> Result<(), &'static str> {
        let bits = self.descriptor.bits(Kind::Feature, report);
        let mut v = alloc::vec![0u8; bits.div_ceil(8) as usize];
        for (f, value) in values {
            for i in 0..f.bits.min(32) {
                let bit = (f.at + i) as usize;
                v[bit / 8] |= ((value >> i & 1) as u8) << (bit % 8);
            }
        }
        // Reports from 15 on have their number in a byte of its own.
        let mut rest = Vec::new();
        if report >= 15 {
            rest.push(report);
        }
        rest.extend_from_slice(&self.data.to_le_bytes());
        let n = 2 + (report != 0) as usize + v.len();
        rest.extend_from_slice(&(n as u16).to_le_bytes());
        if report != 0 {
            rest.push(report);
        }
        rest.extend_from_slice(&v);
        self.command(FEATURE << 4 | report.min(15), SET_REPORT, &rest)
    }

    fn report_fingers(&mut self) -> Result<(), String> {
        let Some(l) = self.layout.clone() else { return Ok(()) };
        self.set_feature(l.mode.report, &[(l.mode, 3)])?;
        // One report may have both; not every touchpad takes it, and they
        // start switched on.
        let mut left = l.switches;
        while let Some(f) = left.first().copied() {
            let (these, others): (Vec<Field>, Vec<Field>) = left.into_iter().partition(|s| s.report == f.report);
            left = others;
            if f.report != l.mode.report {
                let _ = self.set_feature(f.report, &these.iter().map(|s| (*s, 1)).collect::<Vec<_>>());
            }
        }
        Ok(())
    }

    /// All it has to say since the last look, and how that ended. Touched, it
    /// has a report every 7 ms or so, and some have one for each finger: read
    /// one at a time, it would fall behind the fingers.
    pub fn look(&mut self, now: u64) -> (Vec<Said>, Result<(), &'static str>) {
        let (mut said, mut waits, mut end) = (Vec::new(), 0, Ok(()));
        for _ in 0..REPORTS {
            let before = self.part.len();
            match self.poll(now) {
                Ok(Some(s)) => said.push(s),
                Ok(None) if self.part.len() != before => {}
                Ok(None) if self.part.is_empty() => break,
                // It won't come.
                Ok(None) if waits == WAITS => {
                    self.part.clear();
                    self.due = 0;
                    break;
                }
                Ok(None) => {
                    waits += 1;
                    self.bus.sleep_ms(1);
                }
                Err(why) => {
                    end = Err(why);
                    break;
                }
            }
        }
        // When each came isn't known: evenly since the last look.
        let (from, n) = (self.looked.min(now), said.len() as u64);
        for (k, s) in (1..).zip(&mut said) {
            if let Said::Fingers(f) = s {
                f.now = from + (now - from) * k / n;
            }
        }
        self.looked = now;
        (said, end)
    }

    /// The next report, if there's one it hasn't said already.
    pub fn poll(&mut self, now: u64) -> Result<Option<Said>, &'static str> {
        let mut b = alloc::vec![0u8; self.longest];
        self.bus.transfer(&[], &mut b)?;
        // Nothing to say: a length of 0 (or nobody there: FFFF).
        self.answer = word(&b, 0);
        let n = self.answer as usize;
        if n <= 2 || n > b.len() {
            return Ok(None);
        }
        b.truncate(n);
        b.drain(..2);
        // Asked too soon, some say the same again. (Of a mouse that's another
        // movement, as far as the last.)
        if self.layout.as_ref().is_some_and(|l| l.report == 0 || l.report == b[0]) && b == self.last {
            return Ok(None);
        }
        let said = self.read(&b, now);
        self.last = b;
        Ok(said)
    }

    fn read(&mut self, report: &[u8], now: u64) -> Option<Said> {
        let Some(l) = &self.layout else { return self.mouse.as_ref()?.read(report).map(Said::Mouse) };
        let data = match (l.report, report.split_first()?) {
            (0, _) => report,
            (n, (&first, rest)) if n == first => rest,
            _ => return self.mouse.as_ref()?.read(report).map(Said::Mouse),
        };
        // A frame of more fingers than a report has room for comes in
        // several: the first has the number of all, the others 0.
        let said = match &l.count {
            Some(c) => c.get(data)?.max(0) as usize,
            None => l.fingers.len(),
        };
        // The rest of one whose first was missed: not a frame of no fingers.
        if said == 0 && self.due == 0 && l.fingers.iter().any(|f| f.tip.get(data).is_some_and(|v| v != 0)) {
            return None;
        }
        if said > 0 || self.part.len() >= self.due {
            self.part.clear();
            self.due = said.min(FINGERS);
            self.button = l.button.and_then(|b| b.get(data)).is_some_and(|v| v != 0);
        }
        for f in &l.fingers {
            if self.part.len() >= self.due {
                break;
            }
            self.part.push(Contact {
                id: f.id.get(data)?,
                x: micrometres(&f.x, f.x.get(data)?),
                y: micrometres(&f.y, f.y.get(data)?),
                down: f.tip.get(data)? != 0,
                sure: f.sure.is_none_or(|s| s.get(data) != Some(0)),
            });
        }
        if self.part.len() < self.due {
            return None;
        }
        let mut frame = Frame { now, button: self.button, ..Default::default() };
        for (to, c) in frame.contacts.iter_mut().zip(&self.part) {
            *to = Some(*c);
        }
        self.due = 0;
        self.part.clear();
        Some(Said::Fingers(frame))
    }
}
