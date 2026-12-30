//! How well the PC hears its Wi-Fi network: the strength of each frame from
//! the access point, evened out, and the bars it is shown as.

/// The strength of the frames from one access point, evened out: single
/// frames differ by several dB with nobody moving.
#[derive(Clone, Copy, Debug)]
pub struct Level(/* 1/16 dBm */ i32);

impl Level {
    pub fn new(dbm: i8) -> Level {
        Level(dbm as i32 * 16)
    }

    /// A frame came in this strong. Cards give -100 dBm or less, or 0 and
    /// more, when they didn't measure it.
    pub fn hear(&mut self, dbm: i32) {
        if (-99..0).contains(&dbm) {
            self.0 += (dbm * 16 - self.0) / 8;
        }
    }

    pub fn dbm(&self) -> i8 {
        (self.0 / 16) as i8
    }
}

/// The weakest signal of 2, 3 and 4 bars.
const STEPS: [i8; 3] = [-78, -67, -55];

/// 1 to 4 bars.
pub fn bars(dbm: i8) -> u8 {
    1 + STEPS.iter().filter(|&&s| dbm >= s).count() as u8
}

/// The same for a signal that is watched: `shown` stays until the signal is 2 dB
/// past a step, so that one near it doesn't flicker.
pub fn bars_after(shown: u8, dbm: i8) -> u8 {
    let (low, high) = (bars(dbm.saturating_sub(2)), bars(dbm.saturating_add(2)));
    if (low..=high).contains(&shown) { shown } else { bars(dbm) }
}
