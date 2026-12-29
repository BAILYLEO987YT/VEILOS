// -----| ACPI thermal zones: the firmware's temperatures and fans |-----
//
// A thermal zone (ACPI 6.5, chapter 11) has a temperature (`_TMP`), the ones
// at which the PC must be warned about (`_HOT`) or turned off (`_CRT`), and
// up to ten at which fans must run (`_AC0`, the hottest, to `_AC9`, each with
// its fans in `_AL0` to `_AL9`). Firmware that has the last leaves those fans
// to the OS: nothing else turns them on.
//
// Only that is done here. A fan is turned on when the firmware's own limit
// for it is reached, and turned off again, 3 degrees lower, only if it was
// off before: a fan the firmware runs itself is never stopped. No speed is
// set. `_PSV` (slowing the processor down before a fan is needed) isn't
// used: processors do that by themselves at their limit.
//
// This file uses only aml.rs: tools/hosttests runs it on made-up firmware.
// The kernel's side is acpi.rs (when) and cooling.rs (warnings).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::aml::{Host, Interp, NodeId, Object, Place};

/// Tenths of a degree a temperature falls under a fan's limit before the
/// fan is let go.
const UNDER: i32 = 30;

struct Level {
    /// Tenths of a degree C.
    at: i32,
    fans: Vec<NodeId>,
    on: bool,
}

struct Zone {
    node: NodeId,
    temp: Option<i32>,
    hot: Option<i32>,
    off: Option<i32>,
    levels: Vec<Level>,
    /// Why it couldn't be read: said once.
    failing: bool,
}

struct Fan {
    node: NodeId,
    /// Should it run, by the zones?
    wanted: bool,
    /// Done since it was last wanted (or since the PC slept).
    done: bool,
    /// It was off before VEILOS turned it on.
    ours: bool,
}

#[derive(Default)]
pub struct Zones {
    zones: Vec<Zone>,
    fans: Vec<Fan>,
    /// Power resources turned on here.
    powered: Vec<NodeId>,
}

/// A zone, for others: whole degrees C.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub name: String,
    pub temp: Option<i32>,
    pub hot: Option<i32>,
    pub off: Option<i32>,
    /// Where fans must run: from which temperature, which, and do they.
    pub fans: Vec<(i32, String, bool)>,
}

/// Does the firmware describe any?
pub fn present<H: Host>(i: &Interp<H>) -> bool {
    (0..i.node_count()).any(|n| is_zone(i, n))
}

fn is_zone<H: Host>(i: &Interp<H>, n: NodeId) -> bool {
    matches!(i.object(n), Object::Thermal) && i.child(n, "_TMP").is_some()
}

/// Tenths of a degree C, from ACPI's tenths of a kelvin.
fn celsius(v: u64) -> Option<i32> {
    i32::try_from(v).ok().map(|v| v - 2732)
}

/// The devices or power resources a package names.
fn named(o: Option<Result<Object, super::aml::Error>>) -> Vec<NodeId> {
    let Some(Ok(Object::Pkg(p))) = o else { return Vec::new() };
    let v = p.borrow();
    v.iter().filter_map(|o| if let Object::Ref(Place::Node(n)) = o { Some(*n) } else { None }).collect()
}

impl Zones {
    /// Every zone the firmware has. Its start-up methods have run.
    pub fn find<H: Host>(i: &mut Interp<H>) -> Self {
        let mut z = Zones::default();
        for n in 0..i.node_count() {
            if is_zone(i, n) && i.status(n) & 1 != 0 {
                z.zones.push(Zone { node: n, temp: None, hot: None, off: None, levels: Vec::new(), failing: false });
                z.limits(i, n);
            }
        }
        z
    }

    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
    }

    /// Between two readings. Each can cost every CPU a moment (the Inspiron
    /// 3583's is the firmware's own code, by an SMI), so less often where no
    /// fan waits for it.
    pub fn every_ms(&self) -> u64 {
        if self.fans.is_empty() { 10_000 } else { 5_000 }
    }

    /// Read a zone's limits (again: firmware may change them).
    fn limits<H: Host>(&mut self, i: &mut Interp<H>, node: NodeId) {
        let Some(z) = self.zones.iter_mut().find(|z| z.node == node) else { return };
        let at = |i: &mut Interp<H>, name: &str| match i.call(node, name, &[]) {
            Some(Ok(o)) => o.as_int().and_then(celsius),
            _ => None,
        };
        // A limit no processor would reach, or always would, is no limit.
        z.off = at(i, "_CRT").filter(|t| (500..=1500).contains(t));
        z.hot = at(i, "_HOT").filter(|t| (400..=1500).contains(t));
        let was: Vec<(usize, bool)> = z.levels.iter().map(|l| l.on).enumerate().collect();
        z.levels.clear();
        for k in 0..10 {
            let Some(t) = at(i, &format!("_AC{}", k)) else { break };
            let fans = named(i.call(node, &format!("_AL{}", k), &[]));
            // 0 degrees or less: the firmware's way to say "not used".
            if t > 0 && !fans.is_empty() {
                let on = was.get(z.levels.len()).is_some_and(|w| w.1);
                z.levels.push(Level { at: t, fans, on });
            }
        }
        for f in z.levels.iter().flat_map(|l| l.fans.iter()) {
            if !self.fans.iter().any(|x| x.node == *f) {
                self.fans.push(Fan { node: *f, wanted: false, done: true, ours: false });
            }
        }
    }

    /// A Notify for a zone (0x80: its temperature, 0x81 and 0x82: its
    /// limits or fans, changed). False if it isn't one's.
    pub fn notified<H: Host>(&mut self, i: &mut Interp<H>, node: NodeId, code: u64) -> bool {
        if !self.zones.iter().any(|z| z.node == node) {
            return false;
        }
        if code == 0x81 || code == 0x82 {
            self.limits(i, node);
        }
        true
    }

    /// The PC slept: what was turned on may be off.
    pub fn slept(&mut self) {
        for f in &mut self.fans {
            f.done = !f.wanted;
        }
        self.powered.clear();
    }

    /// Read every zone, and run the fans they call for.
    pub fn tick<H: Host>(&mut self, i: &mut Interp<H>) {
        for z in &mut self.zones {
            let read = i.call(z.node, "_TMP", &[]);
            let temp = match &read {
                Some(Ok(o)) => o.as_int().and_then(celsius).filter(|t| (1..=1500).contains(t)),
                _ => None,
            };
            if temp.is_none() && !z.failing {
                let why = match read {
                    Some(Err(e)) => e.0,
                    Some(Ok(o)) => format!("_TMP gave {:?}", o.as_int()),
                    None => String::from("no _TMP"),
                };
                let p = i.path_of(z.node);
                i.host.log(&format!("{}: {}", p, why));
            }
            z.failing = temp.is_none();
            z.temp = temp;
            // Not read: the fans stay as they are.
            let Some(t) = temp else { continue };
            for l in &mut z.levels {
                l.on = t >= if l.on { l.at - UNDER } else { l.at };
            }
        }
        for k in 0..self.fans.len() {
            let node = self.fans[k].node;
            let wanted = self.zones.iter().flat_map(|z| &z.levels).any(|l| l.on && l.fans.contains(&node));
            if wanted != self.fans[k].wanted {
                self.fans[k].wanted = wanted;
                self.fans[k].done = false;
            }
        }
        // On first: a power resource two fans share stays on throughout.
        for on in [true, false] {
            for k in 0..self.fans.len() {
                if self.fans[k].wanted == on && !self.fans[k].done {
                    self.fans[k].done = true;
                    if on { self.fan_on(i, k) } else { self.fan_off(i, k) }
                }
            }
        }
    }

    /// Is it off? None if the firmware can't say.
    fn is_off<H: Host>(i: &mut Interp<H>, fan: NodeId, power: &[NodeId]) -> Option<bool> {
        if let Some(Ok(o)) = i.call(fan, "_PSC", &[]) {
            if let Some(v) = o.as_int() {
                return Some(v != 0);
            }
        }
        if power.is_empty() {
            return None;
        }
        Some(power.iter().any(|p| i.child(*p, "_STA").is_some() && i.status(*p) == 0))
    }

    fn fan_on<H: Host>(&mut self, i: &mut Interp<H>, k: usize) {
        let fan = self.fans[k].node;
        let power = named(i.call(fan, "_PR0", &[]));
        // After sleep it is still VEILOS's if it was before.
        let was_ours = self.fans[k].ours;
        self.fans[k].ours |= Self::is_off(i, fan, &power) == Some(true);
        let name = i.path_of(fan);
        let mut ways = 0;
        for p in power {
            ways += 1;
            if i.child(p, "_STA").is_some() && i.status(p) != 0 {
                if was_ours && !self.powered.contains(&p) {
                    self.powered.push(p);
                }
                continue;
            }
            match i.call(p, "_ON", &[]) {
                Some(Ok(_)) if !self.powered.contains(&p) => self.powered.push(p),
                Some(Err(e)) => i.host.log(&format!("{}: its power: {}", name, e.0)),
                _ => {}
            }
        }
        match i.call(fan, "_PS0", &[]) {
            Some(Ok(_)) => ways += 1,
            Some(Err(e)) => i.host.log(&format!("{}._PS0: {}", name, e.0)),
            None => {}
        }
        i.host.log(&if ways > 0 { format!("fan {} on", name) } else { format!("fan {} is needed, but the firmware gives no way to turn it on that VEILOS knows", name) });
    }

    fn fan_off<H: Host>(&mut self, i: &mut Interp<H>, k: usize) {
        let fan = self.fans[k].node;
        if !core::mem::take(&mut self.fans[k].ours) {
            return;
        }
        let name = i.path_of(fan);
        if let Some(Err(e)) = i.call(fan, "_PS3", &[]) {
            i.host.log(&format!("{}._PS3: {}", name, e.0));
        }
        let mut needed = Vec::new();
        for f in self.fans.iter().filter(|f| f.wanted) {
            needed.extend(named(i.call(f.node, "_PR0", &[])));
        }
        for p in named(i.call(fan, "_PR0", &[])) {
            let Some(at) = self.powered.iter().position(|x| *x == p) else { continue };
            if needed.contains(&p) {
                continue;
            }
            self.powered.remove(at);
            if let Some(Err(e)) = i.call(p, "_OFF", &[]) {
                i.host.log(&format!("{}: its power: {}", name, e.0));
            }
        }
        i.host.log(&format!("fan {} off again", name));
    }

    pub fn info<H: Host>(&self, i: &Interp<H>) -> Vec<Info> {
        self.zones
            .iter()
            .map(|z| Info {
                name: i.path_of(z.node),
                temp: z.temp.map(|t| t / 10),
                hot: z.hot.map(|t| t / 10),
                off: z.off.map(|t| t / 10),
                fans: z.levels.iter().map(|l| (l.at / 10, l.fans.iter().map(|f| i.path_of(*f)).collect::<Vec<_>>().join(" "), l.on)).collect(),
            })
            .collect()
    }
}
