// -----| When a cable network card with no cable is off |-----
//
// The decisions only, for r8169.rs, which does what they say to the card
// (and tools/hosttests, which has none). As Linux: off once it has had no
// cable for a while. A cable plugged in is noticed in three ways:
//
//   * the card, listening for a link while it's off, says so in its
//     configuration (PME), which is looked at each second;
//   * each minute it's turned on to look for itself, for a card that
//     doesn't say, or did when there was none;
//   * someone opens the network panel (`wanted`).
//
// At the other end of the cable may be a PC that does the same. If neither
// card says so, or answers, while it's off, both must be on at one time for
// there to be a link, and two that look for some seconds a minute may never
// be. So a card that is on stays on for longer than the other's whole round,
// and one look in ten is that long too.

/// A round of short looks: off, then looking.
const LOOK_EVERY_MS: u64 = 60_000;
/// A link takes up to about 3 s; more if the PHY has to start first.
const LOOK_MS: u64 = 6_000;
/// Longer than a round, and time for the link.
const UNUSED_MS: u64 = LOOK_EVERY_MS + LOOK_MS + 9_000;
const LONG_LOOK_EACH: u32 = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// It works as ever.
    On,
    Off,
    /// On, but only to see if there is a link.
    Looking,
}

/// What to do to the card.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Do {
    Nothing,
    TurnOff,
    Look,
    /// There is a cable: set it up again.
    Use,
}

pub struct Watch {
    phase: Phase,
    /// On: when it was last in use. Looking: since when.
    since: u64,
    look_at: u64,
    /// The card said there was a link and there wasn't: not believed until
    /// it has looked for itself.
    doubted: bool,
    said: bool,
    /// Looks without a link since it was last on, and how long this one is.
    looks: u32,
    look_ms: u64,
}

impl Watch {
    pub const fn new(now: u64) -> Self {
        Watch { phase: Phase::On, since: now, look_at: 0, doubted: false, said: false, looks: 0, look_ms: LOOK_MS }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Did the card itself say there was a link (for the log)?
    pub fn said(&self) -> bool {
        self.said
    }

    /// It was turned on by someone else (for S3), or couldn't be turned off.
    pub fn turned_on(&mut self, now: u64) {
        *self = Watch::new(now);
    }

    /// It couldn't be set up again for a cable: it's off again, and tried
    /// again at the next look (not at each second its sign stays).
    pub fn failed(&mut self, now: u64) {
        self.doubted = true;
        self.off(now);
    }

    /// Someone wants to know now: the next step looks, for long.
    pub fn wanted(&mut self) {
        if self.phase == Phase::Off {
            self.look_at = 0;
            self.looks = LONG_LOOK_EACH - 1;
        }
    }

    /// `sign`: On, it has a cable; Off, it says there's a link; Looking,
    /// there is one.
    pub fn step(&mut self, now: u64, sign: bool) -> Do {
        match self.phase {
            Phase::On if sign => {
                self.since = now;
                Do::Nothing
            }
            Phase::On if now.saturating_sub(self.since) >= UNUSED_MS => {
                self.off(now);
                Do::TurnOff
            }
            Phase::Off if sign && !self.doubted || now >= self.look_at => {
                self.said = sign && !self.doubted;
                (self.phase, self.since) = (Phase::Looking, now);
                self.looks += 1;
                let long = self.looks >= LONG_LOOK_EACH;
                if long {
                    self.looks = 0;
                }
                self.look_ms = if long { UNUSED_MS } else { LOOK_MS };
                Do::Look
            }
            Phase::Looking if sign => {
                (self.phase, self.since) = (Phase::On, now);
                self.doubted = false;
                self.looks = 0;
                Do::Use
            }
            Phase::Looking if now.saturating_sub(self.since) >= self.look_ms => {
                self.doubted |= self.said;
                self.off(now);
                Do::TurnOff
            }
            _ => Do::Nothing,
        }
    }

    fn off(&mut self, now: u64) {
        self.phase = Phase::Off;
        self.look_at = now + LOOK_EVERY_MS;
    }
}
