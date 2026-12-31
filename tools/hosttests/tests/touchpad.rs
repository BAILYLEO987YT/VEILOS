//! The I2C touchpad: found in made-up firmware (tools/touchpad_test/pad.asl),
//! then driven through a made-up controller, register by register, with a
//! made-up touchpad behind it that keeps to the HID over I2C specification;
//! and what moved fingers come to.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use hosttests::drivers::touchpad::device::{Device, Said};
use hosttests::drivers::touchpad::firmware::{self, Found};
use hosttests::drivers::touchpad::gestures::{self, Contact, Frame, Gestures};
use hosttests::drivers::touchpad::i2c::{clock_mhz, Master, Port, Timing};
use hosttests::sys::aml::{Error, Host, Interp, R};

// -----| firmware |-----

struct NoPorts;
impl Host for NoPorts {
    fn read(&mut self, space: u8, addr: u64, _: u32) -> R<u64> {
        Err(Error(format!("read {space} {addr:#x}")))
    }
    fn write(&mut self, space: u8, addr: u64, _: u32, _: u64) -> R<()> {
        Err(Error(format!("write {space} {addr:#x}")))
    }
    fn sleep_ms(&mut self, _: u64) {}
    fn stall_us(&mut self, _: u64) {}
    fn now_us(&mut self) -> u64 {
        0
    }
    fn global_lock(&mut self, _: bool) -> R<()> {
        Ok(())
    }
    fn log(&mut self, line: &str) {
        panic!("{line}");
    }
}

#[test]
fn found_in_the_firmware() {
    let mut i = Interp::new(NoPorts);
    i.load(include_bytes!("../../touchpad_test/pad.aml")).unwrap();
    i.start();
    let mut log = Vec::new();
    let found = firmware::find(&mut i, |l| log.push(l.to_string()));
    let pad = Found {
        name: "\\_SB_.PCI0.I2C0.TPD0".into(), controller: (0x15, 0), address: 0x2C, speed: 400_000, register: 0x20,
        timing: Some(Timing { high: 0x80, low: 0x100, hold: 0x20 }),
    };
    assert_eq!(found, [pad]);
    assert_eq!(log, ["\\_SB_.PCI0.I2C1.TPD1: no I2C address in its _CRS"]);
}

// -----| the touchpad |-----

const HID: u16 = 0x20;
const REPORT: u16 = 0x21;
const COMMAND: u16 = 0x25;
const DATA: u16 = 0x26;

/// A mouse (report 1) and a Precision Touchpad (report 4): `hand` fingers in
/// a report, 3000 x 2000, 100 x 70 mm; its mode in feature 3, its switches
/// in 5.
fn report_descriptor(hand: usize) -> Vec<u8> {
    let mut d = vec![
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x02, 0x15, 0x00, 0x25, 0x01,
        0x75, 0x01, 0x95, 0x02, 0x81, 0x02, 0x95, 0x06, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08,
        0x95, 0x02, 0x81, 0x06, 0xC0, 0xC0, 0x05, 0x0D, 0x09, 0x05, 0xA1, 0x01, 0x85, 0x04,
    ];
    for _ in 0..hand {
        d.extend([
            0x05, 0x0D, 0x09, 0x22, 0xA1, 0x02, 0x15, 0x00, 0x25, 0x01, 0x09, 0x47, 0x09, 0x42, 0x95, 0x02, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01,
            0x75, 0x02, 0x25, 0x03, 0x09, 0x51, 0x81, 0x02, 0x75, 0x04, 0x81, 0x03, 0x05, 0x01, 0x15, 0x00, 0x26, 0xB8, 0x0B, 0x75, 0x10, 0x55,
            0x0E, 0x65, 0x11, 0x09, 0x30, 0x35, 0x00, 0x46, 0xE8, 0x03, 0x95, 0x01, 0x81, 0x02, 0x46, 0xBC, 0x02, 0x26, 0xD0, 0x07, 0x09, 0x31,
            0x81, 0x02, 0xC0,
        ]);
    }
    d.extend([
        0x05, 0x0D, 0x55, 0x0C, 0x66, 0x01, 0x10, 0x47, 0xFF, 0xFF, 0x00, 0x00, 0x27, 0xFF, 0xFF, 0x00, 0x00, 0x75, 0x10, 0x95, 0x01, 0x09, 0x56,
        0x81, 0x02, 0x09, 0x54, 0x25, 0x7F, 0x75, 0x08, 0x81, 0x02, 0x05, 0x09, 0x09, 0x01, 0x25, 0x01, 0x75, 0x01, 0x81, 0x02, 0x95, 0x07, 0x81,
        0x03, 0xC0, 0x05, 0x0D, 0x09, 0x0E, 0xA1, 0x01, 0x85, 0x03, 0x09, 0x22, 0xA1, 0x02, 0x09, 0x52, 0x15, 0x00, 0x25, 0x0A, 0x75, 0x08, 0x95,
        0x01, 0xB1, 0x02, 0xC0, 0x09, 0x22, 0xA1, 0x00, 0x85, 0x05, 0x09, 0x57, 0x09, 0x58, 0x75, 0x01, 0x95, 0x02, 0x25, 0x01, 0xB1, 0x02, 0x95,
        0x06, 0xB1, 0x03, 0xC0, 0xC0,
    ]);
    d
}

#[derive(Default)]
struct Pad {
    hand: usize,
    /// Says no to the first message after this: it was asleep.
    asleep: bool,
    on: bool,
    /// Every read is of ones.
    mute: bool,
    /// Bytes that came in this message, before a read.
    written: Vec<u8>,
    answer: VecDeque<u8>,
    reports: VecDeque<Vec<u8>>,
    mode: u8,
    switches: u8,
    resets: u32,
    odd: Vec<String>,
}

impl Pad {
    /// Its address, on the bus: does it answer?
    fn addressed(&mut self) -> bool {
        !std::mem::take(&mut self.asleep)
    }

    /// A read begins: what it will say.
    fn reading(&mut self) {
        let w = std::mem::take(&mut self.written);
        if self.mute {
            self.answer.clear();
            return;
        }
        self.answer = match w[..] {
            [] => self.reports.pop_front().unwrap_or(vec![0, 0]).into(),
            [a, b] => match u16::from_le_bytes([a, b]) {
                HID => {
                    let n = report_descriptor(self.hand).len() as u16;
                    let words = [30, 0x100, n, REPORT, 0x24, 64, 0, 0, COMMAND, DATA, 0x04F3, 0x1234, 1, 0, 0];
                    words.iter().flat_map(|w: &u16| w.to_le_bytes()).collect()
                }
                REPORT => report_descriptor(self.hand).into(),
                r => {
                    self.odd.push(format!("read of register {r:#x}"));
                    VecDeque::new()
                }
            },
            _ => {
                self.odd.push(format!("{w:02x?} before a read"));
                VecDeque::new()
            }
        };
    }

    /// The end of a message without a read.
    fn told(&mut self) {
        let w = std::mem::take(&mut self.written);
        match w[..] {
            // SET_POWER on.
            [0x25, 0, 0x00, 0x08] => self.on = true,
            _ if !self.on => self.odd.push(format!("{w:02x?} while off")),
            [0x25, 0, 0x00, 0x01] => {
                (self.mode, self.switches) = (0, 3);
                self.resets += 1;
                self.reports.clear();
                self.reports.push_back(vec![0, 0]);
            }
            // SET_REPORT, feature 3 and 5, through the data register: a
            // length of 4 (itself, the number, one byte).
            [0x25, 0, 0x33, 0x03, 0x26, 0, 4, 0, 3, mode] => self.mode = mode,
            [0x25, 0, 0x35, 0x03, 0x26, 0, 4, 0, 5, s] => self.switches = s,
            _ => self.odd.push(format!("{w:02x?}")),
        }
    }

    fn touch(&mut self, fingers: &[(bool, u8, u16, u16)], count: u8, button: bool) {
        let mut r = vec![4];
        for n in 0..self.hand {
            let (tip, id, x, y) = fingers.get(n).copied().unwrap_or_default();
            r.push(1 | (tip as u8) << 1 | id << 2);
            r.extend(x.to_le_bytes());
            r.extend(y.to_le_bytes());
        }
        r.extend([0, 0, count, button as u8]);
        let mut b = ((r.len() + 2) as u16).to_le_bytes().to_vec();
        b.extend(r);
        self.reports.push_back(b);
    }
}

// -----| the controller |-----

/// The registers of a DesignWare I2C controller with FIFOs of 64, and the
/// bus: 40 bytes in a millisecond.
struct Chip {
    now: u64,
    reset: bool,
    /// Powered down: nothing answers until `power_up`.
    off: bool,
    regs: [u32; 64],
    enabled: bool,
    tx: VecDeque<u32>,
    rx: VecDeque<u8>,
    abort: u32,
    raw: u32,
    /// In a message; reading.
    open: Option<bool>,
    at: u8,
    pad: Pad,
    transfers: u32,
    /// How long a pause takes: longer when others keep the CPU.
    pause: u64,
}

#[derive(Clone)]
struct Regs(Rc<RefCell<Chip>>);

impl Chip {
    fn new(hand: usize) -> Regs {
        let pad = Pad { hand, asleep: true, ..Default::default() };
        Regs(Rc::new(RefCell::new(Chip {
            now: 0, reset: true, off: true, regs: [0; 64], enabled: false, tx: VecDeque::new(), rx: VecDeque::new(), abort: 0, raw: 0, open: None, at: 0x2C, pad,
            transfers: 0, pause: 1,
        })))
    }

    fn refuse(&mut self, why: u32) {
        self.tx.clear();
        (self.abort, self.open) = (why, None);
        self.raw |= 1 << 6 | 1 << 9;
        self.pad.written.clear();
    }

    fn run(&mut self) {
        for _ in 0..40 {
            if self.abort != 0 {
                return;
            }
            let Some(c) = self.tx.pop_front() else { return };
            let read = c & 1 << 8 != 0;
            if self.open != Some(read) {
                // A new message, or the other way with a restart.
                assert!(self.open.is_none() || c & 1 << 10 != 0, "changed direction without a restart");
                if self.regs[1] as u8 != self.at || self.open.is_none() && !self.pad.addressed() {
                    return self.refuse(1);
                }
                if read {
                    self.pad.reading();
                }
                self.open = Some(read);
            }
            if read {
                assert!(self.rx.len() < 64, "more read than there's room for");
                self.rx.push_back(self.pad.answer.pop_front().unwrap_or(0xFF));
            } else {
                self.pad.written.push(c as u8);
            }
            if c & 1 << 9 != 0 {
                if !read {
                    self.pad.told();
                }
                self.open = None;
                self.raw |= 1 << 9;
                self.transfers += 1;
            }
        }
    }
}

impl Port for Regs {
    fn power_up(&mut self) -> Result<(), &'static str> {
        self.0.borrow_mut().off = false;
        Ok(())
    }
    fn read(&mut self, offset: u32) -> u32 {
        let mut c = self.0.borrow_mut();
        if c.off || c.reset {
            return u32::MAX;
        }
        match offset {
            0x10 => c.rx.pop_front().expect("read from an empty FIFO") as u32,
            0x34 => c.raw,
            0x40 => {
                (c.raw, c.abort) = (0, 0);
                0
            }
            0x70 => (c.open.is_some() || !c.tx.is_empty()) as u32 * 0x21,
            0x74 => c.tx.len() as u32,
            0x78 => c.rx.len() as u32,
            0x80 => c.abort,
            0x9C => c.enabled as u32,
            0xF4 => 63 << 16 | 63 << 8 | 2 << 2,
            0xFC => 0x4457_0140,
            _ => panic!("read of {offset:#x}"),
        }
    }
    fn write(&mut self, offset: u32, v: u32) {
        let mut c = self.0.borrow_mut();
        if c.off {
            return;
        }
        match offset {
            0x204 => {
                c.reset = v & 3 != 3;
                if c.reset {
                    (c.enabled, c.regs, c.open) = (false, [0; 64], None);
                    c.tx.clear();
                    c.rx.clear();
                }
            }
            _ if c.reset => panic!("write of {offset:#x} in reset"),
            0x10 => {
                assert!(c.enabled && c.tx.len() < 64);
                c.tx.push_back(v);
            }
            0x6C => {
                c.enabled = v & 1 != 0;
                if !c.enabled {
                    c.tx.clear();
                    c.rx.clear();
                    c.open = None;
                }
            }
            0x00 | 0x04 | 0x1C | 0x20 | 0x7C => {
                assert!(!c.enabled, "{offset:#x} can only be written while off");
                c.regs[offset as usize / 4] = v;
            }
            0x30 => assert_eq!(v, 0),
            _ => panic!("write of {offset:#x}"),
        }
    }
    fn pause(&mut self) {
        let mut c = self.0.borrow_mut();
        c.now += c.pause;
        for _ in 0..c.pause {
            c.run();
        }
    }
    fn now_ms(&mut self) -> u64 {
        self.0.borrow().now
    }
}

fn open(hand: usize) -> (Regs, Device<Master<Regs>>) {
    let chip = Chip::new(hand);
    let bus = Master::new(chip.clone(), 0x2C, Timing::at(216)).unwrap();
    let d = Device::new(bus, HID).unwrap();
    (chip, d)
}

fn fingers(d: &mut Device<Master<Regs>>) -> Option<Frame> {
    match d.poll(7).unwrap() {
        Some(Said::Fingers(f)) => Some(f),
        Some(Said::Mouse(_)) => panic!("a mouse's report"),
        None => None,
    }
}

#[test]
fn set_up() {
    let (chip, d) = open(5);
    let c = chip.0.borrow();
    assert_eq!(c.pad.odd, [""; 0]);
    assert_eq!((c.pad.mode, c.pad.switches, c.pad.resets), (3, 3, 1));
    assert_eq!((d.vendor, d.product, d.fingers(), d.size()), (0x04F3, 0x1234, 5, (100_000, 70_000)));
    // Master, fast, restarts, no slave.
    assert_eq!((c.regs[0], c.regs[1]), (0x65, 0x2C));
    // 400 kHz takes 0.6 us high and 1.3 us low at least.
    let t = Timing::at(clock_mhz(0x8086, 0x9DE8).unwrap());
    assert!(t.high as u32 + 3 >= 216 * 6 / 10 && t.low as u32 + 1 >= 216 * 13 / 10);
}

#[test]
fn reports() {
    let (chip, mut d) = open(5);
    let touch = |f: &[(bool, u8, u16, u16)], n: u8, b: bool| chip.0.borrow_mut().pad.touch(f, n, b);
    assert!(fingers(&mut d).is_none());
    touch(&[(true, 2, 1500, 1000), (true, 3, 3000, 0)], 2, true);
    let f = fingers(&mut d).unwrap();
    assert_eq!(f.contacts[0], Some(Contact { id: 2, x: 50_000, y: 35_000, down: true, sure: true }));
    assert_eq!(f.contacts[1], Some(Contact { id: 3, x: 100_000, y: 0, down: true, sure: true }));
    assert_eq!((f.contacts[2], f.button, f.now), (None, true, 7));
    // The same again says nothing new.
    touch(&[(true, 2, 1500, 1000), (true, 3, 3000, 0)], 2, true);
    assert!(fingers(&mut d).is_none());
    // Lengths that can't be.
    for r in [vec![0xFF; 64], vec![2, 0], vec![3, 0, 4], vec![4, 0, 4, 1]] {
        chip.0.borrow_mut().pad.reports.push_back(r);
        assert!(fingers(&mut d).is_none());
    }
    assert_eq!(chip.0.borrow().pad.odd, [""; 0]);
}

#[test]
fn one_finger_in_a_report() {
    // Three fingers come in three reports; the first says how many.
    let (chip, mut d) = open(1);
    for (n, count) in [(0u8, 3), (1, 0), (2, 0)] {
        chip.0.borrow_mut().pad.touch(&[(true, n, 100 * n as u16, 0)], count, false);
    }
    assert!(fingers(&mut d).is_none() && fingers(&mut d).is_none());
    let f = fingers(&mut d).unwrap();
    assert_eq!(f.contacts.iter().flatten().map(|c| c.id).collect::<Vec<_>>(), [0, 1, 2]);
}

#[test]
fn a_press_with_a_second_finger() {
    // A finger in a report: only the first of a frame has the button, the
    // others say 0. One finger points; the thumb comes, presses, and lets go.
    let (chip, mut d) = open(1);
    let mut h = Hand::new();
    let frames = [(1u8, false), (2, false), (2, true), (2, true), (2, false), (1, false)];
    for (n, (count, button)) in frames.into_iter().enumerate() {
        for (id, x, y) in [(0, 1500 + n as u16, 800), (1, 900, 1900)].into_iter().take(count as usize) {
            let first = id == 0;
            chip.0.borrow_mut().pad.touch(&[(true, id, x, y)], if first { count } else { 0 }, first && button);
        }
        h.now += 10;
        for s in d.look(h.now).0 {
            let Said::Fingers(f) = s else { panic!("a mouse's report") };
            let s = h.g.frame(&f);
            h.note(s);
        }
    }
    assert_eq!(h.clicks, "Ll");
}

#[test]
fn reports_that_come_faster_than_looks() {
    let look = |d: &mut Device<Master<Regs>>, now: u64| {
        let (said, end) = d.look(now);
        end.unwrap();
        said.into_iter().map(|s| match s { Said::Fingers(f) => f, Said::Mouse(_) => panic!("a mouse's report") }).collect::<Vec<_>>()
    };
    // As the Inspiron 3583's: a finger in a report. Three frames of two
    // fingers since the last look: all are read, in their order and time.
    let (chip, mut d) = open(1);
    look(&mut d, 1000);
    for n in 0..3u16 {
        chip.0.borrow_mut().pad.touch(&[(true, 0, 100 * n, 0)], 2, n > 0);
        chip.0.borrow_mut().pad.touch(&[(true, 1, 1500, 1900)], 0, n > 0);
    }
    let f = look(&mut d, 1030);
    assert_eq!(f.iter().map(|f| (f.now, f.contacts.iter().flatten().count(), f.button)).collect::<Vec<_>>(), [(1010, 2, false), (1020, 2, true), (1030, 2, true)]);
    assert!(look(&mut d, 1040).is_empty());
    // The second half alone, its first missed: not a frame without fingers.
    chip.0.borrow_mut().pad.touch(&[(true, 1, 1500, 1800)], 0, true);
    assert!(look(&mut d, 1050).is_empty());
    // No finger at all is one.
    chip.0.borrow_mut().pad.touch(&[], 0, false);
    let f = look(&mut d, 1060);
    assert_eq!((f.len(), f[0].contacts, f[0].button), (1, [None; 5], false));
    assert_eq!(chip.0.borrow().pad.odd, [""; 0]);
}

#[test]
fn after_a_sleep_and_errors() {
    let (chip, mut d) = open(5);
    {
        // Power was gone: the controller off, the touchpad a mouse.
        let mut c = chip.0.borrow_mut();
        (c.off, c.reset, c.regs, c.enabled) = (true, true, [0; 64], false);
        c.pad = Pad { hand: 5, asleep: true, ..Default::default() };
    }
    d.bus().set_up().unwrap();
    d.wake().unwrap();
    assert_eq!((chip.0.borrow().pad.mode, chip.0.borrow().pad.odd.len()), (3, 0));
    // The bus answers, but not the touchpad: not taken for one that's back.
    chip.0.borrow_mut().pad.mute = true;
    assert!(d.wake().unwrap_err().contains("isn't one"));
    chip.0.borrow_mut().pad.mute = false;
    d.wake().unwrap();
    // It says no once: an error, and the next works.
    chip.0.borrow_mut().pad.asleep = true;
    assert!(d.poll(0).is_err());
    chip.0.borrow_mut().pad.touch(&[(true, 0, 1, 1)], 1, false);
    assert!(fingers(&mut d).is_some());
    // Nobody there at all: an error, in bounded time.
    chip.0.borrow_mut().at = 0x15;
    assert!(d.poll(0).is_err() && d.wake().is_err());
    let e = Device::new(Master::new(chip.clone(), 0x2C, Timing::at(216)).unwrap(), HID).err().unwrap();
    assert_eq!(e, "the touchpad doesn't answer");
    assert!(chip.0.borrow().now < 2000);
}

#[test]
fn a_cpu_that_others_keep_busy() {
    // An update copies files on the same CPU, and each pause takes as long as
    // writing a piece of them: the touchpad is slow, not broken. (Its report
    // descriptor takes several pauses to read.)
    for pause in [20, 150, 700] {
        let chip = Chip::new(5);
        chip.0.borrow_mut().pause = pause;
        let bus = Master::new(chip.clone(), 0x2C, Timing::at(216)).unwrap();
        let mut d = Device::new(bus, HID).unwrap_or_else(|e| panic!("a pause of {pause} ms: {e}"));
        chip.0.borrow_mut().pad.touch(&[(true, 0, 100, 1)], 1, false);
        assert!(fingers(&mut d).is_some());
        assert_eq!(chip.0.borrow().pad.odd, [""; 0]);
    }
}

#[test]
fn no_controller() {
    struct Nothing(u64);
    impl Port for Nothing {
        fn power_up(&mut self) -> Result<(), &'static str> {
            Ok(())
        }
        fn read(&mut self, _: u32) -> u32 {
            u32::MAX
        }
        fn write(&mut self, _: u32, _: u32) {}
        fn pause(&mut self) {
            self.0 += 1;
        }
        fn now_ms(&mut self) -> u64 {
            self.0
        }
    }
    assert!(Master::new(Nothing(0), 0x2C, Timing::at(216)).is_err());
}

// -----| gestures |-----

struct Hand {
    g: Gestures,
    now: u64,
    /// Everything so far: movement, scrolling, and each change of a button.
    moved: (i32, i32),
    scroll: i32,
    clicks: String,
    was: (bool, bool),
}

impl Hand {
    fn new() -> Self {
        Hand { g: Gestures::new((100_000, 70_000)), now: 1000, moved: (0, 0), scroll: 0, clicks: String::new(), was: (false, false) }
    }
    fn note(&mut self, s: gestures::Said) {
        self.moved = (self.moved.0 + s.dx, self.moved.1 + s.dy);
        self.scroll += s.scroll;
        for (was, is, c) in [(self.was.0, s.left, 'l'), (self.was.1, s.right, 'r')] {
            if was != is {
                self.clicks.push(if is { c.to_ascii_uppercase() } else { c });
            }
        }
        self.was = (s.left, s.right);
    }
    /// Fingers at these places (tenths of a millimetre), 10 ms after the last.
    fn at(&mut self, places: &[(i32, i32)], button: bool) {
        self.now += 10;
        let mut f = Frame { now: self.now, button, ..Default::default() };
        for (n, (x, y)) in places.iter().enumerate() {
            f.contacts[n] = Some(Contact { id: n as i32, x: x * 100, y: y * 100, down: true, sure: true });
        }
        let s = self.g.frame(&f);
        self.note(s);
    }
    fn wait(&mut self, ms: u64) {
        for _ in 0..ms / 10 {
            self.now += 10;
            let s = self.g.quiet(self.now);
            self.note(s);
        }
    }
    fn tap(&mut self, places: &[(i32, i32)]) {
        for _ in 0..5 {
            self.at(places, false);
        }
        self.at(&[], false);
    }
}

#[test]
fn one_finger_moves() {
    let mut h = Hand::new();
    // 20 mm to the right and back up 10, slowly, then the same way fast.
    for n in 0..=100 {
        h.at(&[(300 + 2 * n, 500 - n)], false);
    }
    let slow = h.moved;
    assert!((100..=240).contains(&slow.0) && (-120..=-50).contains(&slow.1), "{slow:?}");
    h.at(&[], false);
    for n in 0..=4 {
        h.at(&[(300 + 50 * n, 500 - 25 * n)], false);
    }
    assert!(h.moved.0 - slow.0 > 2 * slow.0, "{:?}", h.moved);
    h.at(&[], false);
    h.wait(500);
    assert_eq!((h.scroll, h.clicks.as_str(), h.g.busy()), (0, "", false));
}

#[test]
fn two_fingers_scroll() {
    let mut h = Hand::new();
    // Up by 25 mm: the page goes with them, so further down.
    for n in 0..=50 {
        h.at(&[(300, 500 - 5 * n), (500, 510 - 5 * n)], false);
    }
    assert!((320..=400).contains(&h.scroll), "{}", h.scroll);
    assert_eq!((h.moved, h.clicks.as_str()), ((0, 0), ""));
    // One goes first: the other doesn't jump, or click.
    h.at(&[(300, 250)], false);
    h.at(&[], false);
    h.wait(500);
    assert_eq!((h.moved, h.clicks.as_str()), ((0, 0), ""));
    // And down again.
    let up = h.scroll;
    for n in 0..=50 {
        h.at(&[(300, 250 + 5 * n), (500, 260 + 5 * n)], false);
    }
    assert!((h.scroll - up + up).abs() <= 40, "{} then {}", up, h.scroll);
}

#[test]
fn taps() {
    let mut h = Hand::new();
    h.tap(&[(500, 300)]);
    h.wait(400);
    assert_eq!(h.clicks, "Ll");
    h.tap(&[(400, 300), (600, 300)]);
    h.wait(400);
    assert_eq!(h.clicks, "LlRr");
    // Twice, quickly: a double click.
    h.clicks.clear();
    h.tap(&[(500, 300)]);
    h.wait(80);
    h.tap(&[(500, 300)]);
    h.wait(400);
    assert_eq!(h.clicks, "LlLl");
    // Rested on too long, or three fingers: nothing.
    h.clicks.clear();
    for _ in 0..40 {
        h.at(&[(500, 300)], false);
    }
    h.at(&[], false);
    h.wait(400);
    h.tap(&[(300, 300), (500, 300), (700, 300)]);
    h.wait(400);
    assert_eq!((h.clicks.as_str(), h.moved), ("", (0, 0)));
}

#[test]
fn a_tap_and_a_drag() {
    let mut h = Hand::new();
    h.tap(&[(500, 300)]);
    h.wait(80);
    for n in 0..50 {
        h.at(&[(300 + 5 * n, 300)], false);
    }
    assert_eq!(h.clicks, "L");
    assert!(h.moved.0 > 100);
    h.at(&[], false);
    assert_eq!((h.clicks.as_str(), h.g.busy()), ("Ll", false));
}

#[test]
fn the_pads_button() {
    // Anywhere: left; in the right corner, or with two fingers: right.
    for (places, is) in [(&[(300, 600)][..], "Ll"), (&[(900, 650)], "Rr"), (&[(900, 100)], "Ll"), (&[(300, 300), (500, 300)], "Rr")] {
        let mut h = Hand::new();
        h.at(places, false);
        h.at(places, true);
        h.at(places, true);
        h.at(places, false);
        h.at(&[], false);
        h.wait(400);
        assert_eq!(h.clicks, is, "{places:?}");
    }
}

#[test]
fn a_thumb_presses_and_a_finger_drags() {
    // One finger points, the thumb presses below it: left, and the pointer
    // goes as far as with one finger, wherever the pressing one rests.
    let go = |thumb: Option<(i32, i32)>| {
        let mut h = Hand::new();
        let places = |n: i32| [Some((400 + 5 * n, 300)), thumb].into_iter().flatten().collect::<Vec<_>>();
        h.at(&places(0)[..1], false);
        h.at(&places(0), true);
        for n in 1..=40 {
            h.at(&places(n), true);
        }
        h.at(&places(40), false);
        assert_eq!((h.clicks.as_str(), h.scroll), ("Ll", 0), "{thumb:?}");
        // Let go of, with the thumb still resting there: no scrolling.
        let moved = h.moved;
        for n in 41..=60 {
            h.at(&places(n), false);
        }
        assert!(h.scroll == 0 && h.moved.0 > moved.0, "{thumb:?}");
        moved
    };
    let alone = go(None);
    assert!(alone.0 > 100 && alone.1 == 0);
    for thumb in [(300, 640), (100, 600), (450, 690)] {
        assert_eq!(go(Some(thumb)), alone, "{thumb:?}");
    }
    // In the right corner it's the right button, as with one finger.
    let mut h = Hand::new();
    h.at(&[(500, 200), (800, 650)], true);
    h.at(&[], false);
    assert_eq!(h.clicks, "Rr");
}

#[test]
fn fingers_change_during_a_drag() {
    // The finger that drags is lifted and put back further left, while the
    // other holds the button: still held, and on from there.
    let mut h = Hand::new();
    h.at(&[(300, 650)], false);
    h.at(&[(300, 650)], true);
    for _ in 0..2 {
        for n in 0..=20 {
            h.at(&[(300, 650), (500 + 10 * n, 300)], true);
        }
        h.at(&[(300, 650)], true);
    }
    assert_eq!(h.clicks, "L");
    assert!(h.moved.0 > 300 && h.moved.1 == 0, "{:?}", h.moved);
    h.at(&[(300, 650)], false);
    h.at(&[], false);
    h.wait(400);
    assert_eq!(h.clicks, "Ll");
}

#[test]
fn never_left_pressed() {
    // The last report, that the fingers are gone, never comes.
    let mut h = Hand::new();
    h.at(&[(300, 600)], true);
    h.wait(1000);
    assert_eq!((h.clicks.as_str(), h.g.busy()), ("Ll", false));
    // Nor of the button, pressed by something that's no finger (found by the
    // fuzzer).
    h.at(&[], true);
    h.wait(1000);
    assert_eq!((h.clicks.as_str(), h.g.busy()), ("LlLl", false));
    // A palm is no finger.
    let c = Contact { id: 0, x: 1, y: 1, down: true, sure: false };
    let mut f = Frame { now: h.now, ..Default::default() };
    f.contacts[0] = Some(c);
    h.g.frame(&f);
    assert!(!h.g.busy());
}

// -----| an address for the controller |-----

#[test]
fn a_free_page() {
    use hosttests::hal::pci::free_page;
    // As the laptop's: a bridge's megabyte, and bus 0's.
    let laptop = [(0xC000_0000, 0xC100_0000), (0xB000_0000, 0xC000_0000), (0xC150_0000, 0xC151_0000), (0xC152_8000, 0xC152_A000), (0xC152_9000, 0xC152_A000)];
    assert_eq!(free_page(&laptop), Some(0xC151_0000));
    // Nothing free in the megabyte, or nothing there at all.
    assert_eq!(free_page(&[(0xC000_0000, 0xC010_0000)]), None);
    assert_eq!(free_page(&[]), None);
    assert_eq!(free_page(&[(0xFE00_0000, 0xFE00_1000)]), None);
    // A smaller BAR has its page to itself.
    assert_eq!(free_page(&[(0xC150_0000, 0xC150_0100), (0xC150_1000, 0xC150_2000)]), Some(0xC150_2000));
}

#[test]
fn as_the_user_has_it() {
    use hosttests::task::pointer::{self, Choices};
    // The same movement at each speed: more each time, and as far as it
    // says; slow ones lose nothing of it.
    let far = |speed: u8| {
        pointer::apply(&Choices { pad_speed: speed, ..Choices::default() });
        let mut h = Hand::new();
        h.g.settings = pointer::touchpad();
        for n in 0..=200 {
            h.at(&[(300 + 2 * n, 500 - n)], false);
        }
        assert!((h.moved.0 + 2 * h.moved.1).abs() <= 2, "{:?}", h.moved);
        h.moved.0
    };
    let all: Vec<i32> = (1..=pointer::FASTEST).map(far).collect();
    let usual = all[pointer::USUAL as usize - 1];
    assert!(all.windows(2).all(|w| w[0] < w[1]), "{all:?}");
    assert!((all[0] * 4 - usual).abs() <= 4 && (all[9] * 2 - usual * 7).abs() <= 7, "{all:?}");

    // The other way round, the same amount.
    let scroll = |page_follows: bool| {
        let mut h = Hand::new();
        h.g.settings.page_follows = page_follows;
        for n in 0..=50 {
            h.at(&[(300, 500 - 5 * n), (500, 510 - 5 * n)], false);
        }
        h.scroll
    };
    assert!(scroll(true) > 0 && scroll(true) == -scroll(false));

    // Without tapping, only the pad's button clicks; it still drags.
    let mut h = Hand::new();
    h.g.settings.tap = false;
    h.tap(&[(500, 300)]);
    h.at(&[(500, 300)], false);
    h.at(&[(600, 300)], false);
    h.at(&[], false);
    h.tap(&[(400, 300), (600, 300)]);
    h.wait(400);
    assert_eq!(h.clicks, "");
    h.at(&[(500, 300)], true);
    h.at(&[(600, 300)], true);
    h.at(&[(600, 300)], false);
    assert_eq!(h.clicks, "Ll");
}

#[test]
fn choices_kept() {
    use hosttests::task::pointer::Choices;
    let read = |text: &str| {
        let mut c = Choices::default();
        for l in text.lines() {
            let (k, v) = l.split_once('=').unwrap();
            c.read(k, v);
        }
        c
    };
    // Nothing is written for what's as it comes.
    assert_eq!(Choices::default().lines(), "");
    let mine = Choices { mouse_speed: 1, wheel_reversed: true, pad_speed: 10, pad_page_follows: false, pad_tap: false };
    assert_eq!(read(&mine.lines()), mine);
    let one = Choices { pad_tap: false, ..Choices::default() };
    assert_eq!((one.lines().as_str(), read(&one.lines())), ("touchpad_tap=no\n", one));
    // What can't be is left out.
    assert_eq!(read("mouse_speed=0\nmouse_speed=11\ntouchpad_speed=-1\ntouchpad_speed=fast\ntouchpad_tap=\nwheel_reversed=1\ntheme=yes"), Choices::default());
}
