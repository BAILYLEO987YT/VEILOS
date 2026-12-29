// -----| Heat: when to warn, when to turn the PC off |-----
//
// What a temperature means, whichever sensor it came from (cooling.rs reads
// them), and what the sensors' registers say. This file uses nothing of the
// kernel's: tools/hosttests runs it.
//
// The PC is turned off for heat only when a sensor has been over its limit
// `TIMES` readings in a row, and only by a sensor known to work: one that has
// moved, or has been under its limit. Some firmware has a zone that always
// reads the same, over its own limit; that one must not stop the PC starting.

/// Readings in a row over the limit before the PC is turned off.
pub const TIMES: u32 = 3;
/// How far under the warning a temperature falls before it counts as cooled.
const COOLED: i32 = 5;

/// Degrees C.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub warn: Option<i32>,
    pub off: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub temp: i32,
    /// The part says it slows itself down for heat.
    pub slowed: bool,
    /// The part says it is too hot to go on.
    pub critical: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Nothing,
    /// Said once, until it cools.
    Hot,
    Cooled,
    /// Said at every reading while it lasts.
    TurnOff,
}

/// One sensor's history.
#[derive(Clone, Copy, Debug, Default)]
pub struct Judge {
    warned: bool,
    over: u32,
    first: Option<i32>,
    works: bool,
}

impl Judge {
    pub fn feed(&mut self, r: Reading, l: Limits) -> Verdict {
        let first = *self.first.get_or_insert(r.temp);
        let over = l.off.is_some_and(|off| r.temp >= off);
        self.works |= r.temp != first || (l.off.is_some() && !over);
        if r.critical || (over && self.works) {
            self.over += 1;
        } else {
            self.over = 0;
        }
        if self.over >= TIMES {
            self.warned = true;
            return Verdict::TurnOff;
        }
        let hot = r.critical || r.slowed || l.warn.is_some_and(|w| r.temp >= w);
        if hot && !self.warned {
            self.warned = true;
            return Verdict::Hot;
        }
        if !hot && self.warned && l.warn.is_none_or(|w| r.temp < w - COOLED) {
            self.warned = false;
            return Verdict::Cooled;
        }
        Verdict::Nothing
    }

    /// Was `TurnOff` the last verdict?
    pub fn too_hot(&self) -> bool {
        self.over >= TIMES
    }
}

/// Could this be a part's temperature? (0 is what an unset sensor gives.)
fn likely(t: i32) -> Option<i32> {
    (1..=150).contains(&t).then_some(t)
}

// -----| AMD processors |-----

/// Degrees C from AMD's Reported Temperature Control register, in steps of
/// an eighth. `zen`: families 17h on, where bit 19 also says the scale
/// starts at -49. `offset`: what this model adds to its real temperature.
pub fn amd(reg: u32, zen: bool, offset: i32) -> Option<i32> {
    if reg == 0 || reg == u32::MAX {
        return None;
    }
    let low = (zen && reg & 1 << 19 != 0) || reg >> 16 & 3 == 3;
    likely((reg >> 21) as i32 / 8 - if low { 49 } else { 0 } - offset)
}

/// What some of the first Ryzens add to their temperature, to make their
/// fans turn faster.
pub fn amd_offset(family: u32, name: &str) -> i32 {
    const ADDS: [(&str, i32); 6] = [
        ("Ryzen 5 1600X", 20),
        ("Ryzen 7 1700X", 20),
        ("Ryzen 7 1800X", 20),
        ("Ryzen 7 2700X", 10),
        ("Ryzen Threadripper 19", 27),
        ("Ryzen Threadripper 29", 27),
    ];
    if family != 0x17 {
        return 0;
    }
    ADDS.iter().find(|a| name.contains(a.0)).map_or(0, |a| a.1)
}

/// Where a processor before Zen starts to slow itself down, from its
/// Hardware Thermal Control register; None if that is off.
pub fn amd_slows_at(reg: u32) -> Option<i32> {
    if reg == u32::MAX || reg & 1 == 0 {
        return None;
    }
    likely(52 + (reg >> 16 & 0x7F) as i32 / 2)
}

// -----| NVIDIA graphics cards |-----

/// The card's generation, from its first register.
pub fn nvidia_chip(boot0: u32) -> u32 {
    if boot0 == u32::MAX { 0 } else { boot0 >> 20 & 0x1FF }
}

/// The register with this generation's temperature: G84 (GeForce 8) to
/// Maxwell, then Pascal to Turing. Later ones keep it from the PC.
pub fn nvidia_register(chip: u32) -> Option<u32> {
    match chip {
        0x84..=0x12F => Some(0x2_0400),
        0x130..=0x168 => Some(0x2_0460),
        _ => None,
    }
}

/// Degrees C from that register. A card that isn't set up, or refuses,
/// gives 0, all ones or 0xBADxxxxx.
pub fn nvidia(chip: u32, reg: u32) -> Option<i32> {
    if reg == u32::MAX || reg >> 20 == 0xBAD {
        return None;
    }
    if chip >= 0x130 {
        // Bit 29: the reading is valid. In 256ths of a degree.
        return if reg & 1 << 29 != 0 { likely((reg & 0x1_FFF8) as i32 >> 8) } else { None };
    }
    likely(i32::try_from(reg).ok()?)
}
