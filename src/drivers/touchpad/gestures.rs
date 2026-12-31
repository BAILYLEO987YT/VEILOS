//! What fingers on a touchpad mean: one moves the pointer, two scroll, a tap
//! clicks (two fingers: the right button), a tap and then a touch drags, and
//! the pad's own button clicks (with two fingers side by side, or in its right
//! corner: the right button). While a button is down the pointer goes with
//! whichever finger moves, so that one can press and another drag. As Windows'
//! touchpads do by default, the page goes with the fingers: moved down, they
//! show what's further up. That, the speed and tapping are the user's choice
//! (`Settings`).
//!
//! Whole numbers only (micrometres and milliseconds); no hardware here, so
//! that the host tests can move fingers.

pub const FINGERS: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    /// The same as long as this finger stays down.
    pub id: i32,
    /// From the pad's left and top edges, in micrometres.
    pub x: i32,
    pub y: i32,
    pub down: bool,
    /// False: the pad takes it for a palm.
    pub sure: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Frame {
    pub now: u64,
    pub contacts: [Option<Contact>; FINGERS],
    pub button: bool,
}

/// What a mouse would have said. `scroll`: 120ths of a wheel's notch, towards
/// the user positive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Said {
    pub dx: i32,
    pub dy: i32,
    pub scroll: i32,
    pub left: bool,
    pub right: bool,
}

/// What the user chose (task/pointer.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// How fast the pointer goes, in parts of SPEED_ONE.
    pub speed: i32,
    /// The page goes with two fingers; false: against them, as with a wheel.
    pub page_follows: bool,
    /// A tap clicks, and a tap and then a touch drags.
    pub tap: bool,
}

const SPEED_ONE: i64 = crate::task::pointer::ONE as i64;

impl Default for Settings {
    fn default() -> Self {
        Settings { speed: SPEED_ONE as i32, page_follows: true, tap: true }
    }
}

/// A tap is no longer than this (ms), and moves no further (micrometres).
const TAP_MS: u64 = 180;
const TAP_UM: i32 = 1500;
/// After a tap the button stays down so long, for a touch to drag with it.
const DRAG_MS: u64 = 180;
/// Two fingers move so far before they scroll.
const SCROLL_FROM_UM: i32 = 1000;
/// So far is one step: a third of a notch, which is a line in most programs.
/// (Many scroll at least a line for each message, however little it says.)
const STEP_UM: i32 = 2700;
const STEP: i32 = 40;
/// Nothing heard for so long: nobody's touching it any more. (A finger that
/// stays is reported all the time.)
const SILENCE_MS: u64 = 250;
/// Two fingers side by side are no further apart than this, across and up;
/// a thumb in the strip along a pad's lower edge is nearer to them than that.
const BESIDE_UM: (i32, i32) = (40_000, 30_000);
const THUMB_UM: i32 = 20_000;
const STRIP_UM: i32 = 20_000;
/// A pad less high than this has no room for a thumb below the fingers.
const ROOM_UM: i32 = 50_000;
/// Pointer pixels for each millimetre: slowly moved, and at most. It grows
/// with the speed (micrometres in a millisecond, about mm in a hundredth).
const SLOW: i32 = 6;
const FAST: i32 = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Drag {
    No,
    /// Tapped: the button is down until then, or a touch.
    Until(u64),
    /// Touched again after a tap: down until that ends.
    Held,
}

#[derive(Clone, Copy)]
struct Seen {
    id: i32,
    x: i32,
    y: i32,
}

pub struct Gestures {
    pub settings: Settings,
    seen: [Option<Seen>; FINGERS],
    heard: u64,
    /// This touch: since when, the most fingers, how far in all, and whether
    /// it can still be a tap.
    since: u64,
    most: usize,
    moved: i32,
    tap: bool,
    scrolling: bool,
    /// Below a pixel, and below a step.
    rest: (i32, i32),
    rest_scroll: i32,
    /// The pad's button: which it is while it's down.
    pressed: Option<bool>,
    drag: Drag,
    /// A tap with two fingers: the right button, until then.
    right_until: Option<u64>,
    /// The pad's width and height.
    size: (i32, i32),
}

impl Gestures {
    /// For a pad so wide and high (micrometres).
    pub fn new(size: (i32, i32)) -> Self {
        Gestures {
            settings: Settings::default(), seen: [None; FINGERS], heard: 0, since: 0, most: 0, moved: 0, tap: false, scrolling: false, rest: (0, 0), rest_scroll: 0,
            pressed: None, drag: Drag::No, right_until: None, size,
        }
    }

    /// Is something going on: a finger down, or a button to let go?
    pub fn busy(&self) -> bool {
        self.fingers() > 0 || self.pressed.is_some() || matches!(self.drag, Drag::Until(_)) || self.right_until.is_some()
    }

    fn fingers(&self) -> usize {
        self.seen.iter().flatten().count()
    }

    /// The finger lowest on the pad (nearest to the user), and the one next
    /// above it.
    fn lowest(&self) -> Option<(Seen, Option<Seen>)> {
        let low = *self.seen.iter().flatten().max_by_key(|s| s.y)?;
        Some((low, self.seen.iter().flatten().filter(|s| s.id != low.id).max_by_key(|s| s.y).copied()))
    }

    /// Is the lowest a thumb, that rests or presses below the others?
    fn thumb(&self) -> bool {
        self.size.1 >= ROOM_UM && matches!(self.lowest(), Some((low, Some(next))) if low.y > self.size.1 - STRIP_UM && low.y - next.y > THUMB_UM)
    }

    /// Which button a press is: true, the right one.
    fn right(&self) -> bool {
        let Some((low, next)) = self.lowest() else { return false };
        let beside = next.is_some_and(|s| (s.x - low.x).abs() <= BESIDE_UM.0 && low.y - s.y <= BESIDE_UM.1);
        beside && !self.thumb() || low.x > self.size.0 / 2 && low.y > self.size.1 * 4 / 5
    }

    fn said(&self) -> Said {
        Said {
            left: self.pressed == Some(false) || self.drag != Drag::No,
            right: self.pressed == Some(true) || self.right_until.is_some(),
            ..Default::default()
        }
    }

    /// Time has passed with nothing from the pad.
    pub fn quiet(&mut self, now: u64) -> Said {
        if (self.fingers() > 0 || self.pressed.is_some()) && now.saturating_sub(self.heard) > SILENCE_MS {
            self.tap = false;
            return self.frame(&Frame { now, ..Default::default() });
        }
        self.pass(now);
        self.said()
    }

    fn pass(&mut self, now: u64) {
        if matches!(self.drag, Drag::Until(t) if now >= t) {
            self.drag = Drag::No;
        }
        if self.right_until.is_some_and(|t| now >= t) {
            self.right_until = None;
        }
    }

    pub fn frame(&mut self, f: &Frame) -> Said {
        let took = f.now.saturating_sub(self.heard).clamp(5, 50) as i32;
        self.heard = f.now;
        self.pass(f.now);
        let was = self.seen;
        let before = self.fingers();
        let mut n = 0;
        self.seen = [None; FINGERS];
        for c in f.contacts.iter().flatten().filter(|c| c.down && c.sure) {
            self.seen[n] = Some(Seen { id: c.id, x: c.x, y: c.y });
            n += 1;
        }

        if before == 0 && n > 0 {
            (self.since, self.most, self.moved, self.tap, self.scrolling) = (f.now, 0, 0, true, false);
            (self.rest, self.rest_scroll) = ((0, 0), 0);
            if self.drag != Drag::No {
                self.drag = Drag::Held;
            }
        }
        self.most = self.most.max(n);

        // The button: which one is decided as it goes down.
        match (f.button, self.pressed) {
            (true, None) => {
                self.pressed = Some(self.right());
                (self.tap, self.drag) = (false, Drag::No);
            }
            (false, Some(_)) => self.pressed = None,
            _ => {}
        }

        // How far the fingers that were there before went: on average, or
        // while something is held (or a thumb rests) the one that went
        // furthest. One that has just come or gone moves nothing.
        let holds = self.pressed.is_some() || self.drag == Drag::Held;
        let points = n == 1 || holds || n == 2 && !self.scrolling && self.thumb();
        let (mut dx, mut dy, mut same) = (0i32, 0i32, 0);
        if n == before || holds {
            for s in self.seen.iter().flatten() {
                if let Some(o) = was.iter().flatten().find(|o| o.id == s.id) {
                    let (x, y) = (s.x - o.x, s.y - o.y);
                    if !points {
                        (dx, dy, same) = (dx + x, dy + y, same + 1);
                    } else if same == 0 || x.abs().max(y.abs()) > dx.abs().max(dy.abs()) {
                        (dx, dy, same) = (x, y, 1);
                    }
                }
            }
        }
        let mut out = Said::default();
        if same > 0 {
            (dx, dy) = (dx / same, dy / same);
            let far = dx.abs().max(dy.abs());
            self.moved = self.moved.saturating_add(far);
            if self.moved > TAP_UM {
                self.tap = false;
            }
            if points {
                let gain = (SLOW + far / took / 4).min(FAST) as i64 * self.settings.speed as i64;
                let one = |rest: &mut i32, d: i32| {
                    let t = *rest as i64 + d as i64 * gain;
                    *rest = (t % (1000 * SPEED_ONE)) as i32;
                    (t / (1000 * SPEED_ONE)) as i32
                };
                (out.dx, out.dy) = (one(&mut self.rest.0, dx), one(&mut self.rest.1, dy));
            } else if n == 2 {
                if !self.scrolling && self.moved > SCROLL_FROM_UM {
                    self.scrolling = true;
                    self.tap = false;
                } else if self.scrolling {
                    let t = self.rest_scroll + if self.settings.page_follows { -dy } else { dy };
                    self.rest_scroll = t % STEP_UM;
                    out.scroll = t / STEP_UM * STEP;
                }
            }
        }

        if n == 0 && before > 0 {
            let tapped = self.settings.tap && self.tap && f.now.saturating_sub(self.since) <= TAP_MS;
            self.drag = match (tapped, self.most) {
                // After a tap and a drag that was none, this is the second of
                // two: up for a moment, or it'd be one long press.
                (true, 1) if self.drag == Drag::Held => {
                    out.right = self.pressed == Some(true) || self.right_until.is_some();
                    self.drag = Drag::Until(f.now + DRAG_MS);
                    return out;
                }
                (true, 1) => Drag::Until(f.now + DRAG_MS),
                _ => Drag::No,
            };
            if tapped && self.most == 2 {
                self.right_until = Some(f.now + 30);
            }
        }
        let buttons = self.said();
        (out.left, out.right) = (buttons.left, buttons.right);
        out
    }
}
