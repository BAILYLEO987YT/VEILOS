//! When an unused PC turns its screen off and sleeps: the settings as they
//! are kept, and what is due. No kernel in it: tools/hosttests runs it.

use alloc::format;
use alloc::string::String;

/// What closing the lid does. (The screen's light goes off in any case.)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lid {
    Sleep,
    Lock,
    Nothing,
}

pub const LIDS: [Lid; 3] = [Lid::Sleep, Lid::Lock, Lid::Nothing];

impl Lid {
    pub fn name(self) -> &'static str {
        match self {
            Lid::Sleep => "Sleep",
            Lid::Lock => "Lock the screen",
            Lid::Nothing => "Do nothing",
        }
    }

    fn word(self) -> &'static str {
        match self {
            Lid::Sleep => "sleep",
            Lid::Lock => "lock",
            Lid::Nothing => "nothing",
        }
    }
}

/// How the PC gets its power: each has settings of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Battery = 0,
    Mains = 1,
}

/// What is done on one of them. Times in seconds, 0 for never.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Plan {
    pub screen: u32,
    pub sleep: u32,
    pub lid: Lid,
}

/// Until someone chooses. Only a laptop sleeps by itself: a PC that stays
/// where it is may be left on for a reason, and nobody has said it may sleep.
pub fn start(source: Source, laptop: bool) -> Plan {
    let (screen, sleep) = match (source, laptop) {
        (Source::Battery, _) => (5, 15),
        (Source::Mains, true) => (10, 30),
        (Source::Mains, false) => (10, 0),
    };
    Plan { screen: screen * 60, sleep: sleep * 60, lid: Lid::Sleep }
}

/// What was chosen for one source; None: as at the start.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Chosen {
    pub screen: Option<u32>,
    pub sleep: Option<u32>,
    pub lid: Option<Lid>,
}

impl Chosen {
    pub fn plan(&self, start: Plan) -> Plan {
        Plan { screen: self.screen.unwrap_or(start.screen), sleep: self.sleep.unwrap_or(start.sleep), lid: self.lid.unwrap_or(start.lid) }
    }
}

/// By `Source`.
pub type Settings = [Chosen; 2];

const HEAD: &str = "VSL1";
const NAMES: [&str; 2] = ["battery", "mains"];
/// The longest time kept: a day.
const LONGEST_S: u32 = 86_400;

/// The file's text. Only what was chosen is in it, so that a better start
/// reaches those who never did.
pub fn write(s: &Settings) -> String {
    let mut out = format!("{}\n", HEAD);
    for (name, c) in NAMES.iter().zip(s) {
        for (what, v) in [("screen", c.screen), ("sleep", c.sleep)] {
            if let Some(v) = v {
                out += &format!("{}.{}={}\n", name, what, v);
            }
        }
        if let Some(l) = c.lid {
            out += &format!("{}.lid={}\n", name, l.word());
        }
    }
    out
}

/// Read back. A line that isn't understood is left out.
pub fn read(text: &str) -> Settings {
    let mut s = Settings::default();
    let mut lines = text.lines();
    if lines.next() != Some(HEAD) {
        return s;
    }
    for l in lines {
        let Some((key, v)) = l.split_once('=') else { continue };
        let Some((name, what)) = key.split_once('.') else { continue };
        let Some(i) = NAMES.iter().position(|n| *n == name) else { continue };
        let time = v.parse::<u32>().ok().filter(|t| *t <= LONGEST_S);
        match what {
            "screen" => s[i].screen = time,
            "sleep" => s[i].sleep = time,
            "lid" => s[i].lid = LIDS.into_iter().find(|l| l.word() == v),
            _ => {}
        }
    }
    s
}

/// The times Settings offers, in minutes; 0 for never.
pub const MINUTES: [u32; 13] = [1, 2, 3, 5, 10, 15, 20, 30, 45, 60, 120, 180, 0];

/// The time offered `by` steps from `from`; it stops at the shortest, and at
/// never.
pub fn next(from: u32, by: i64) -> u32 {
    let past = |m: u32| if m == 0 { u32::MAX } else { m * 60 };
    let from = if from == 0 { u32::MAX } else { from };
    // One that isn't offered (from the file) goes to its neighbour.
    let at = MINUTES.iter().position(|m| past(*m) >= from).unwrap_or(MINUTES.len() - 1) as i64;
    let between = past(MINUTES[at as usize]) != from && by > 0;
    MINUTES[(at + by - between as i64).clamp(0, MINUTES.len() as i64 - 1) as usize] * 60
}

/// A time in words.
pub fn words(s: u32) -> String {
    match s {
        0 => String::from("Never"),
        60 => String::from("1 minute"),
        3600 => String::from("1 hour"),
        _ if s % 3600 == 0 => format!("{} hours", s / 3600),
        _ if s % 60 == 0 => format!("{} minutes", s / 60),
        _ => format!("{} seconds", s),
    }
}

/// What is due, at `now` (ms, as all of these): the screen off, and sleep.
/// `input`: the last touch of the PC, or of these settings or its charger.
/// `display`, `system`: until when a program kept those up (sys/awake.rs).
/// `work`: when it was last seen busy.
pub fn due(plan: &Plan, now: u64, input: u64, display: u64, system: u64, work: u64) -> (bool, bool) {
    let passed = |after: u32, since: u64| after != 0 && now.saturating_sub(since) >= after as u64 * 1000;
    (passed(plan.screen, input.max(display)), passed(plan.sleep, input.max(display).max(system).max(work)))
}
