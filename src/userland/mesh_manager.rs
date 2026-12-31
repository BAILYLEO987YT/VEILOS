//! The Mesh Manager as a map: the PCs of the mesh, the Hubs and the
//! Controller they hang from, and lines for how they reach each other.
//!
//! Its window is storage/system/apps/mesh/ui.vsh (native/builtin.rs), which
//! the user restyles with /home/<user>/apps/org.veilos.mesh.vsh. The map is
//! a view painted here, in the window's colours and with the options below.
//! When the scripts can't make a window, or with the option `plain`, the
//! window is the list in apps.rs.
//!
//! What it shows is net/mesh_links.rs's; where the cards are,
//! net/mesh_map.rs's. Changes go through the same calls as the terminal's
//! MESH commands, which check who may make them.
//!
//! APP_OPTIONS:
//!   plain            the plain window instead
//!   every_link       show every way between two PCs, not only the shape
//!   card_radius      the cards' corners, in pixels (0: square)
//!   controller_radius, hub_radius    theirs (32: a pill)
//!   line_width       1 to 12
//!   controller_color, hub_color, member_color
//!   line_color, asleep_color, unpaired_color
//!   places           where cards were dragged to (written by the window)

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use pc_keyboard::KeyCode;

use crate::gfx::font::{self, TextStyle};
use crate::gfx::graphics::Color;
use crate::gfx::render2d::{isqrt_u64, sin_cos_q15, Angle, Borders, Color32, IRect, Paint, Shape};
use crate::gfx::render2d_kernel::{with_backbuffer, with_text};
use crate::gui::desktop::{notify, NotifCategory, DESKTOP_WM};
use crate::gui::gui_toolkit::{ColorPalette, Rect};
use crate::native::ui::builtin::{self, Def, Event, Program, Win};
use crate::net::distributed::{NodeId, NodeType, NODE_MESH};
use crate::net::mesh_map::{self, Id, Kind, Node, Role, State};
use crate::userland::apps::{MeshButton, MeshManagerState};
use crate::vsh::vsh_lang::VValue;

static DEF: Def = Def {
    id: "org.veilos.mesh",
    name: "Mesh Manager",
    folder: "/system/apps/mesh",
    scripts: &["ui.vsh"],
    views: &["map"],
    place: "mesh",
    at: (150, 80),
    size: (960, 620),
    min: (0, 0),
    takes_tab: false,
};

/// Open the map, or bring it to the front. None: open the plain window.
pub fn open() -> Option<u32> {
    if matches!(builtin::user_options(DEF.id).get("plain"), Some(VValue::Boolean(true))) {
        return None;
    }
    if let Some(id) = builtin::windows_of(DEF.id).first() {
        let mut wm = DESKTOP_WM.lock();
        if let Some(w) = wm.window_mut(*id) {
            w.unminimize();
        }
        wm.focus(*id);
        return Some(*id);
    }
    builtin::open(&DEF, Box::new(MeshMap::new())).ok()
}

/// A card, at 100 %.
const CARD_W: i32 = 148;
const CARD_H: i32 = 60;
const ZOOM_MIN: i32 = 30;
const ZOOM_MAX: i32 = 200;
/// Moved less than this, a press is a click.
const DRAG_MIN: i32 = 5;
/// A window this wide has room for the map and the side panel.
const SIDE_FROM: u32 = 720;
/// How often the mesh is looked at.
const LOOK_MS: u64 = 500;
/// A question on a button waits this long for the second press.
const ASK_MS: u64 = 5_000;

struct Grab {
    /// The card held; None: the map itself.
    card: Option<Id>,
    /// Where the press was, and where the card (or the map) was then.
    from: (i32, i32),
    was: (i32, i32),
    moved: bool,
}

struct MeshMap {
    nodes: Vec<Node>,
    /// Each one's centre on the map.
    at: Vec<(i32, i32)>,
    /// Cards the user put somewhere.
    places: BTreeMap<Id, (i32, i32)>,
    selected: Option<Id>,
    every_link: bool,
    zoom: i32,
    /// The map's (0, 0), from the middle of the view.
    pan: (i32, i32),
    /// Keep the whole map in view (until the user moves it).
    fitted: bool,
    grab: Option<Grab>,
    hover: Option<Id>,
    looked: u64,
    /// "Remove from the mesh" was pressed for this PC, then.
    asked: Option<(Id, u64)>,
    /// What the script last heard, so its lists are only rebuilt on a change.
    hubs_shown: Vec<(Id, String, bool)>,
    /// What the window shows (ui.vsh's `shows`).
    shows: &'static str,
    details: bool,
}

impl MeshMap {
    fn new() -> Self {
        Self {
            nodes: Vec::new(),
            at: Vec::new(),
            places: BTreeMap::new(),
            selected: None,
            every_link: false,
            zoom: 100,
            pan: (0, 0),
            fitted: true,
            grab: None,
            hover: None,
            looked: 0,
            asked: None,
            hubs_shown: Vec::new(),
            shows: "beside",
            details: false,
        }
    }

    // -----| the mesh |-----

    /// Look at the mesh again. True if anything on the map changed.
    fn look(&mut self) -> bool {
        let nodes = crate::net::mesh_links::nodes();
        if nodes == self.nodes {
            return false;
        }
        self.nodes = nodes;
        if !self.nodes.iter().any(|n| Some(n.id) == self.selected) {
            self.selected = self.nodes.first().map(|n| n.id);
        }
        self.place();
        true
    }

    fn place(&mut self) {
        self.at = mesh_map::layout(&self.nodes);
        for (n, at) in self.nodes.iter().zip(self.at.iter_mut()) {
            if let Some(p) = self.places.get(&n.id) {
                *at = *p;
            }
        }
    }

    fn index(&self, id: Id) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }

    fn chosen(&self) -> Option<usize> {
        self.selected.and_then(|id| self.index(id))
    }

    /// This PC may change others.
    fn directs(&self) -> bool {
        self.nodes.first().is_some_and(|n| n.role == Role::Controller)
    }

    /// The node as the mesh's calls take it (None: this PC).
    fn target(&self, i: usize) -> Option<NodeId> {
        self.nodes.get(i).filter(|n| n.state != State::Here).map(|n| NodeId(n.id))
    }

    // -----| the panel (script variables) |-----

    /// Show the map and the panel side by side, or in a small window the one
    /// that's asked for. True if the window is a small one.
    fn arrange(&mut self, win: &Win) -> bool {
        let wide = DESKTOP_WM.lock().windows.iter().find(|w| w.id == win.id()).map(|w| w.content_rect().w);
        let Some(wide) = wide else { return false };
        let compact = wide < SIDE_FROM;
        win.set("compact", VValue::Boolean(compact));
        win.set("details", VValue::Boolean(self.details));
        let shows = match (compact, self.details) {
            (false, _) => "beside",
            (true, false) => "map",
            (true, true) => "panel",
        };
        if shows != self.shows {
            self.shows = shows;
            self.hubs_shown.clear();
            win.trigger("arrange", &[("what", VValue::String(String::from(shows)))]);
        }
        compact
    }

    fn tell(&mut self, win: &Win) {
        let compact = self.arrange(win);
        let members = self.nodes.iter().filter(|n| n.state != State::Unpaired).count();
        let strays = self.nodes.len() - members;
        let mut status = format!("{} PC{}", members, if members == 1 { "" } else { "s" });
        if !compact {
            status.push_str(" in the mesh");
        }
        if strays > 0 && !compact {
            status.push_str(&format!(", {} not paired", strays));
        }
        win.set_text("status", &status);
        win.set("every_link", VValue::Boolean(self.every_link));
        win.set("moved", VValue::Boolean(!self.places.is_empty()));

        use crate::sched::scheduler::OffloadPolicy;
        win.set_text("share", match crate::net::mesh_kernel::policy() {
            OffloadPolicy::Ask => "Share: ask first",
            OffloadPolicy::Always => "Share: always",
            OffloadPolicy::Disabled => "Share: off",
        });
        win.set_text("gain", &match crate::net::mesh_config::gain() {
            0 => String::from("If any faster"),
            g => format!("If {}% faster", g),
        });
        win.set_text("sleep", &match crate::net::mesh_config::sleep_after() {
            0 => String::from("Sleep: never"),
            m => format!("Sleep after {} min", m),
        });

        let Some(i) = self.chosen() else { return };
        let n = &self.nodes[i];
        let mine = n.state == State::Here;
        let may = mine || (self.directs() && n.state == State::Up);
        let up = mesh_map::parent(&self.nodes, i);
        let (about, more) = self.about(i, up);
        win.set_text("name", &if mine { format!("{} (this PC)", n.name) } else { n.name.clone() });
        win.set_text("about", &about);
        win.set_text("more", &more);
        win.set_text("role", &n.label);
        win.set("can_role", VValue::Boolean(may));
        win.set("can_link", VValue::Boolean(may && n.role == Role::Member));
        win.set("can_pair", VValue::Boolean(n.state == State::Unpaired));
        win.set("can_wake", VValue::Boolean(n.state == State::Asleep));
        win.set("can_remove", VValue::Boolean(n.state == State::Up));
        win.set("asking", VValue::Boolean(self.asked.is_some_and(|a| a.0 == n.id)));

        let mut hubs: Vec<(Id, String, bool)> = alloc::vec![([0; 8], String::from("Controller"), up == mesh_map::controller(&self.nodes))];
        for (h, x) in self.nodes.iter().enumerate() {
            if x.role == Role::Hub && matches!(x.state, State::Up | State::Here) {
                hubs.push((x.id, x.name.clone(), up == Some(h)));
            }
        }
        if hubs != self.hubs_shown {
            let list = hubs.iter().map(|(id, name, on)| {
                VValue::Object(BTreeMap::from([
                    (String::from("hub"), VValue::String(NodeId(*id).to_hex())),
                    (String::from("to"), VValue::String(name.clone())),
                    (String::from("on"), VValue::Boolean(*on)),
                ]))
            }).collect();
            self.hubs_shown = hubs;
            win.trigger("hubs", &[("list", VValue::Array(list))]);
        }
    }

    /// Two short lines on a PC.
    fn about(&self, i: usize, up: Option<usize>) -> (String, String) {
        let n = &self.nodes[i];
        let under = self.nodes.iter().enumerate().filter(|(k, _)| mesh_map::parent(&self.nodes, *k) == Some(i)).count();
        let first = match n.state {
            State::Unpaired => return (String::from("Found on your network."), String::from("Pair it to add it.")),
            State::Asleep => return (format!("{}.", n.label), String::from("Work for it can wake it.")),
            _ => match n.role {
                Role::Controller => String::from("Directs the whole mesh."),
                Role::Hub => format!("{} PC{} under it.", under, if under == 1 { "" } else { "s" }),
                Role::Member => match up {
                    Some(p) => format!("Under {}.", self.nodes[p].name),
                    None => String::from("No Controller is up."),
                },
            },
        };
        let second = match up {
            None => String::new(),
            Some(p) => String::from(match mesh_map::link(n, &self.nodes[p]) {
                Some(Kind::Cable) => "Linked by cable.",
                Some(Kind::Wireless) => "Linked by Wi-Fi.",
                Some(Kind::Through) => "Linked through another PC.",
                None => "How it's linked isn't known.",
            }),
        };
        (first, second)
    }

    // -----| changes |-----

    /// Do one of the plain window's buttons, for the chosen PC.
    fn press(&mut self, win: &Win, b: MeshButton) {
        let Some(i) = self.chosen() else { return };
        let mut plain = MeshManagerState::new();
        plain.selected_node = self.target(i);
        plain.press(b);
        self.refresh(win);
    }

    fn link(&mut self, win: &Win, i: usize, hub: Option<Id>) {
        let done = crate::net::mesh_pair::may_manage()
            .map_err(|e| format!("Can't change that: {}.", e))
            .and_then(|()| crate::net::mesh_links::link(self.target(i), hub.map(NodeId)));
        match done {
            Ok(m) => notify(NotifCategory::Info, "Mesh", &m),
            Err(e) => notify(NotifCategory::Warning, "Mesh", &e),
        };
        self.refresh(win);
    }

    /// Take the chosen PC off the mesh (MESH UNPAIR), once asked twice.
    fn remove(&mut self, win: &Win) {
        let now = crate::arch::time::now_ms();
        let Some(i) = self.chosen() else { return };
        let id = self.nodes[i].id;
        if !self.asked.take().is_some_and(|a| a.0 == id && now.saturating_sub(a.1) < ASK_MS) {
            self.asked = Some((id, now));
            self.tell(win);
            return;
        }
        let done = crate::net::mesh_pair::may_manage().and_then(|()| {
            let key = NODE_MESH.lock().peers.get(&NodeId(id)).and_then(|p| p.identity).ok_or("it isn't on the mesh any more")?;
            crate::net::mesh_trust::remove_paired(&key.fingerprint())
        });
        match done {
            Ok(p) => {
                crate::security::access::seclog(&format!("mesh: unpaired {} ({})", p.name, p.id.fingerprint()));
                // Not a member from now, rather than once it's timed out: its
                // next announcement brings it back as one that isn't paired.
                NODE_MESH.lock().peers.remove(&NodeId(id));
                crate::net::mesh_relay::set_route(p.id.dh, None);
                notify(NotifCategory::Info, "Mesh", &format!("{} is off the mesh. It can no longer connect to this PC.", p.name))
            }
            Err(e) => notify(NotifCategory::Warning, "Mesh", &format!("Can't remove it: {}.", e)),
        };
        self.refresh(win);
    }

    fn refresh(&mut self, win: &Win) {
        self.look();
        self.tell(win);
        win.redraw();
    }

    // -----| the view |-----

    /// A point of the map, in the view.
    fn to_view(&self, area: (i32, i32), p: (i32, i32)) -> (i32, i32) {
        (area.0 / 2 + self.pan.0 + p.0 * self.zoom / 100, area.1 / 2 + self.pan.1 + p.1 * self.zoom / 100)
    }

    fn card(&self, area: (i32, i32), i: usize) -> IRect {
        let (x, y) = self.to_view(area, self.at[i]);
        let (w, h) = (CARD_W * self.zoom / 100, CARD_H * self.zoom / 100);
        IRect::new(x - w / 2, y - h / 2, w, h)
    }

    /// The card at a point of the view, the top one.
    fn card_at(&self, area: (i32, i32), x: i32, y: i32) -> Option<usize> {
        self.chosen().into_iter().chain((0..self.nodes.len()).rev()).find(|i| {
            let r = self.card(area, *i);
            x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
        })
    }

    /// The whole map in view, no larger than life.
    fn fit(&mut self, area: (i32, i32)) {
        let xs = || self.at.iter().map(|p| p.0);
        let ys = || self.at.iter().map(|p| p.1);
        let (Some(x0), Some(x1), Some(y0), Some(y1)) = (xs().min(), xs().max(), ys().min(), ys().max()) else { return };
        let (w, h) = (x1 - x0 + CARD_W + 24, y1 - y0 + CARD_H + 24);
        self.zoom = (area.0 * 100 / w).min(area.1 * 100 / h).clamp(ZOOM_MIN, 100);
        self.pan = (-(x0 + x1) / 2 * self.zoom / 100, -(y0 + y1) / 2 * self.zoom / 100);
    }

    /// Zoom to `to` %, the point (x, y) of the view staying where it is.
    fn zoom_to(&mut self, area: (i32, i32), to: i32, x: i32, y: i32) {
        let to = to.clamp(ZOOM_MIN, ZOOM_MAX);
        let (dx, dy) = (x - area.0 / 2, y - area.1 / 2);
        self.pan = (dx - (dx - self.pan.0) * to / self.zoom, dy - (dy - self.pan.1) * to / self.zoom);
        self.zoom = to;
        self.fitted = false;
    }

    /// The Hub or Controller a held card would be linked to if let go here.
    fn drop_on(&self, area: (i32, i32), held: Id, x: i32, y: i32) -> Option<usize> {
        let me = self.index(held)?;
        let n = &self.nodes[me];
        if n.role != Role::Member || !(n.state == State::Here || (n.state == State::Up && self.directs())) {
            return None;
        }
        let top = mesh_map::controller(&self.nodes);
        (0..self.nodes.len()).rev().filter(|i| *i != me).find(|i| {
            let r = self.card(area, *i);
            let on = x >= r.x && x < r.right() && y >= r.y && y < r.bottom();
            on && (Some(*i) == top || (self.nodes[*i].role == Role::Hub && matches!(self.nodes[*i].state, State::Up | State::Here)))
        })
    }

    fn save_places(&self, win: &Win) {
        let places = self.places.iter().map(|(id, p)| (format!("n{}", NodeId(*id).to_hex()), VValue::Array(alloc::vec![VValue::Integer(p.0 as i64), VValue::Integer(p.1 as i64)]))).collect();
        win.save_option("places", VValue::Object(places));
    }

    fn read_options(&mut self, win: &Win) {
        self.every_link = win.option_bool("every_link", false);
        self.places.clear();
        if let Some(VValue::Object(o)) = win.option("places") {
            for (k, v) in &o {
                let (Some(id), VValue::Array(p)) = (k.strip_prefix('n').and_then(NodeId::from_hex), v) else { continue };
                if let [VValue::Integer(x), VValue::Integer(y)] = p[..] {
                    let side = |v: i64| v.clamp(-20_000, 20_000) as i32;
                    self.places.insert(id.0, (side(x), side(y)));
                }
            }
        }
    }

    /// Choose the nearest card that way (the arrow keys).
    fn step(&mut self, dx: i32, dy: i32) {
        let Some(from) = self.chosen().map(|i| self.at[i]) else { return };
        let best = (0..self.nodes.len())
            .filter_map(|i| {
                let (x, y) = (self.at[i].0 - from.0, self.at[i].1 - from.1);
                let along = x * dx + y * dy;
                let aside = (x * dy).abs() + (y * dx).abs();
                (along > 0).then_some((along + aside * 2, i))
            })
            .min();
        if let Some((_, i)) = best {
            self.selected = Some(self.nodes[i].id);
        }
    }

    fn size(win: &Win) -> Option<(i32, i32)> {
        win.view_rect("map").map(|r| (r.w as i32, r.h as i32))
    }
}

impl Program for MeshMap {
    fn opening(&mut self, win: &Win) {
        self.look();
        self.tell(win);
        // The script isn't loaded: the list is given at Reloaded, or the
        // first look.
        self.hubs_shown.clear();
    }

    fn event(&mut self, win: &Win, ev: Event) {
        let area = Self::size(win).unwrap_or((1, 1));
        match ev {
            Event::Emit(name, value, _) => {
                let text = if let VValue::String(s) = &value { s.as_str() } else { "" };
                match name.as_str() {
                    "find" => self.press(win, MeshButton::Scan),
                    "pair" => self.press(win, MeshButton::Pair),
                    "remove" => self.remove(win),
                    "share" => self.press(win, MeshButton::Share),
                    "gain" => self.press(win, MeshButton::Gain),
                    "sleep" => self.press(win, MeshButton::Sleep),
                    "wake" => {
                        if let Some(i) = self.chosen() {
                            crate::net::mesh_sleep::wake(NodeId(self.nodes[i].id));
                            self.refresh(win);
                        }
                    }
                    "role" => {
                        let role = match text {
                            "Controller" => NodeType::Controller,
                            "Hub" => NodeType::Hub,
                            "Compute" => NodeType::Compute,
                            "Storage" => NodeType::Storage,
                            "Delegate" => NodeType::Delegate,
                            "Tenant" => NodeType::Tenant,
                            _ => return,
                        };
                        self.press(win, MeshButton::Role(role));
                    }
                    "link" => {
                        if let (Some(i), Some(id)) = (self.chosen(), NodeId::from_hex(text)) {
                            self.link(win, i, (id.0 != [0; 8]).then_some(id.0));
                        }
                    }
                    "every_link" => {
                        self.every_link = !self.every_link;
                        win.save_option("every_link", VValue::Boolean(self.every_link));
                    }
                    "tidy" => {
                        self.places.clear();
                        win.save_option("places", VValue::None);
                        self.place();
                        self.fitted = true;
                    }
                    "fit" => self.fitted = true,
                    "details" => self.details = !self.details,
                    "zoom_in" => self.zoom_to(area, self.zoom * 5 / 4, area.0 / 2, area.1 / 2),
                    "zoom_out" => self.zoom_to(area, self.zoom * 4 / 5, area.0 / 2, area.1 / 2),
                    _ => return,
                }
            }
            Event::Press { x, y, .. } => {
                // The arrow keys are the map's now, not the last button's.
                win.focus("");
                let card = self.card_at(area, x, y);
                self.grab = Some(Grab {
                    card: card.map(|i| self.nodes[i].id),
                    from: (x, y),
                    was: card.map_or(self.pan, |i| self.at[i]),
                    moved: false,
                });
                if let Some(i) = card {
                    self.selected = Some(self.nodes[i].id);
                    self.asked = None;
                }
            }
            Event::Drag { x, y, .. } => {
                let Some(g) = &mut self.grab else { return };
                let (dx, dy) = (x - g.from.0, y - g.from.1);
                g.moved |= dx.abs() + dy.abs() >= DRAG_MIN;
                if !g.moved {
                    return;
                }
                let (card, was) = (g.card, g.was);
                self.fitted = false;
                match card {
                    None => self.pan = (was.0 + dx, was.1 + dy),
                    Some(id) => {
                        if let Some(i) = self.index(id) {
                            let side = |v: i32| v.clamp(-20_000, 20_000);
                            self.at[i] = (side(was.0 + dx * 100 / self.zoom), side(was.1 + dy * 100 / self.zoom));
                        }
                        self.hover = self.drop_on(area, id, x, y).map(|i| self.nodes[i].id);
                    }
                }
            }
            Event::Release { x, y, .. } => {
                let Some(Grab { card: Some(id), moved: true, was, .. }) = self.grab.take() else { return };
                self.hover = None;
                let Some(i) = self.index(id) else { return };
                if let Some(on) = self.drop_on(area, id, x, y) {
                    // Let go on a Hub or the Controller: linked to it, and
                    // back where it was until the map says otherwise.
                    self.at[i] = was;
                    let hub = (self.nodes[on].role == Role::Hub).then_some(self.nodes[on].id);
                    if self.places.remove(&id).is_some() {
                        self.save_places(win);
                    }
                    self.link(win, i, hub);
                    self.place();
                } else {
                    self.places.insert(id, self.at[i]);
                    self.save_places(win);
                }
            }
            Event::Hover { view, x, y } => {
                let over = if view.is_empty() { None } else { self.card_at(area, x, y).map(|i| self.nodes[i].id) };
                if over == self.hover {
                    return;
                }
                self.hover = over;
            }
            Event::Wheel { x, y, by, .. } => {
                let to = (0..by.abs().min(8)).fold(self.zoom, |z, _| if by > 0 { z * 9 / 10 } else { z * 10 / 9 + 1 });
                self.zoom_to(area, to, x, y);
            }
            Event::Key(k) => match k {
                KeyCode::ArrowLeft => self.step(-1, 0),
                KeyCode::ArrowRight => self.step(1, 0),
                KeyCode::ArrowUp => self.step(0, -1),
                KeyCode::ArrowDown => self.step(0, 1),
                KeyCode::F5 => self.press(win, MeshButton::Scan),
                _ => return,
            },
            Event::Char(c) => match c {
                '+' | '=' => self.zoom_to(area, self.zoom * 5 / 4, area.0 / 2, area.1 / 2),
                '-' => self.zoom_to(area, self.zoom * 4 / 5, area.0 / 2, area.1 / 2),
                '0' => self.fitted = true,
                _ => return,
            },
            Event::Resized { .. } => {}
            Event::Reloaded => {
                self.read_options(win);
                self.place();
                self.hubs_shown.clear();
                self.shows = "beside";
            }
            Event::RightPress { .. } | Event::Field { .. } => return,
        }
        self.tell(win);
        win.redraw();
    }

    fn tick(&mut self, win: &Win, ms: u64) -> bool {
        // (Not while a card is held: it would go back to its place.)
        if ms.saturating_sub(self.looked) < LOOK_MS || self.grab.is_some() {
            return false;
        }
        if self.looked == 0 {
            self.read_options(win);
            self.place();
        }
        self.looked = ms;
        if self.asked.is_some_and(|a| crate::arch::time::now_ms().saturating_sub(a.1) >= ASK_MS) {
            self.asked = None;
        }
        let changed = self.look();
        // The settings may change elsewhere (the terminal); `set` does
        // nothing for a value that's the same.
        self.tell(win);
        changed
    }

    fn paint(&mut self, win: &Win, _view: &str, area: Rect, p: &ColorPalette) {
        let size = (area.w as i32, area.h as i32);
        if self.fitted && size.0 > 1 {
            self.fit(size);
        }
        let look = Look::read(win, p);
        let held = self.grab.as_ref().filter(|g| g.moved).and_then(|g| g.card);
        let on = |(x, y): (i32, i32)| (area.x + x, area.y + y);

        with_backbuffer(|c, cache| {
            for e in mesh_map::edges(&self.nodes, self.every_link) {
                let (a, b) = (on(self.to_view(size, self.at[e.from])), on(self.to_view(size, self.at[e.to])));
                let width = if e.main { (look.line_width * self.zoom / 100).max(2) } else { 1 };
                let (color, opacity) = if e.asleep { (look.asleep, 200) } else if e.main { (look.line, 255) } else { (look.line, 110) };
                let dash = match e.kind {
                    Some(Kind::Cable) => None,
                    Some(Kind::Wireless) => Some((10, 7)),
                    Some(Kind::Through) => Some((3, 6)),
                    None => Some((3, 12)),
                };
                line(a, b, width, dash, |s| c.fill_shape(&s, &Paint::Solid(color), opacity, cache));
            }
        });
        // Each card with its words, so one over another hides it; the one
        // chosen (and so the one held) on top.
        let top = self.chosen();
        for i in (0..self.nodes.len()).filter(|i| Some(*i) != top).chain(top) {
            self.paint_card(win, &look, size, area, i, held.is_some());
        }
    }
}

impl MeshMap {
    fn paint_card(&self, win: &Win, look: &Look, size: (i32, i32), area: Rect, i: usize, holding: bool) {
        let n = &self.nodes[i];
        with_backbuffer(|c, cache| {
            let r = self.card(size, i);
            let r = IRect::new(area.x + r.x, area.y + r.y, r.w, r.h);
            let radius = look.radius(n) * self.zoom / 100;
            let shape = Shape::rounded(r, radius.clamp(0, 200) as u16);
            let (fill, edge) = look.card(n);
            let chosen = self.selected == Some(n.id);
            let pointed = self.hover == Some(n.id);
            // A held card and what it's over light up: it would be linked to it.
            let target = holding && self.hover.is_some() && (pointed || chosen);
            c.fill_shape(&shape, &Paint::Solid(fill), 255, cache);
            if chosen || target {
                let with = if target { look.good } else { look.ink };
                c.stroke_shape(&shape, &Borders::uniform(3), &Paint::Solid(with), 255, cache);
            } else {
                c.stroke_shape(&shape, &Borders::uniform(if pointed { 2 } else { 1 }), &Paint::Solid(if pointed { look.line } else { edge }), 255, cache);
            }
        });

        let small = self.zoom < 60;
        with_text(|c, glyphs, lib| {
            // As ui.vsh has it: a theme that names no font means the UI's.
            let family = win.theme_text("font_family").filter(|f| f != "default").unwrap_or_else(|| String::from("Poppins"));
            let Some(face) = lib.pick(&family, 400, false).or_else(|| lib.faces().first()) else { return };
            let bold = lib.pick(&family, 600, false).unwrap_or(face);
            let fallbacks = lib.fallbacks();
            let px = win.theme_int("font_size").unwrap_or(13).clamp(9, 24) as i32;
            let r = self.card(size, i);
            let ink = readable(look.card(n).0, look.ink, look.paper);
            let mut put = |f: &font::Font, text: &str, px: i32, cy: i32, opacity: u8| {
                let style = TextStyle::px(px.max(8) as u32);
                let text = short(text, |t| font::measure_with(f, &fallbacks, t, &style) <= (r.w - 12).max(1) * 64);
                let w = font::measure_with(f, &fallbacks, &text, &style) / 64;
                let baseline = f.baseline_for_centre(area.y + cy, style.size_q6);
                font::draw_text_with(c, glyphs, f, &fallbacks, &text, area.x + r.x + (r.w - w) / 2, baseline, ink, opacity, &style);
            };
            let mid = r.y + r.h / 2;
            let title = (px + 1) * self.zoom / 100;
            if small {
                put(bold, &n.name, title.max(9), mid, 255);
            } else {
                let label = if n.state == State::Unpaired { "Not paired" } else if n.state == State::Here { "This PC" } else { "" };
                let label = match label {
                    "" => n.label.clone(),
                    "This PC" => format!("This PC, {}", n.label),
                    l => String::from(l),
                };
                put(bold, &n.name, title, mid - 10 * self.zoom / 100, 255);
                put(face, &label, px * self.zoom / 100, mid + 11 * self.zoom / 100, 215);
            }
        });
    }
}

/// The map's colours and measures: the options, over the window's palette.
struct Look {
    controller: Color32,
    hub: Color32,
    member: Color32,
    line: Color32,
    asleep: Color32,
    unpaired: Color32,
    border: Color32,
    good: Color32,
    ink: Color32,
    paper: Color32,
    line_width: i32,
    radii: [i32; 3],
}

fn solid(c: Color) -> Color32 {
    Color32::rgb(c.r, c.g, c.b)
}

impl Look {
    fn read(win: &Win, p: &ColorPalette) -> Self {
        let colour = |name: &str, or: Color| match win.option(name) {
            Some(VValue::Color(c)) => Color32::rgb(c.r, c.g, c.b),
            _ => solid(or),
        };
        let number = |name: &str, or: i64, max: i64| win.option_int(name, or).clamp(0, max) as i32;
        Self {
            controller: colour("controller_color", p.accent),
            hub: colour("hub_color", p.selection),
            member: colour("member_color", p.surface),
            line: colour("line_color", p.accent),
            asleep: colour("asleep_color", p.text_disabled),
            unpaired: colour("unpaired_color", p.warning),
            border: solid(p.border),
            good: solid(p.success),
            ink: solid(p.text_primary),
            paper: solid(p.background),
            line_width: number("line_width", 3, 12).max(1),
            radii: [number("controller_radius", 32, 64), number("hub_radius", 32, 64), number("card_radius", 10, 64)],
        }
    }

    fn radius(&self, n: &Node) -> i32 {
        self.radii[match n.role {
            _ if n.state == State::Unpaired => 2,
            Role::Controller => 0,
            Role::Hub => 1,
            Role::Member => 2,
        }]
    }

    /// A card's fill and border.
    fn card(&self, n: &Node) -> (Color32, Color32) {
        match (n.state, n.role) {
            (State::Unpaired, _) => (self.paper, self.unpaired),
            (State::Asleep, _) => (self.paper, self.asleep),
            (_, Role::Controller) => (self.controller, self.controller),
            (_, Role::Hub) => (self.hub, self.hub),
            (_, Role::Member) => (self.member, self.border),
        }
    }
}

/// `text`, or as much of both its ends as fits: PCs are often told apart by
/// how their names end (VEILOS-4012).
fn short(text: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return String::from(text);
    }
    let chars: Vec<char> = text.chars().collect();
    (1..chars.len())
        .rev()
        .map(|keep| {
            let head = keep / 2;
            let ends = chars[..head].iter().chain(['\u{2026}'].iter()).chain(chars[chars.len() - (keep - head)..].iter());
            ends.collect::<String>()
        })
        .find(|t| fits(t))
        .unwrap_or_default()
}

/// Whichever of the two reads better on `on`.
fn readable(on: Color32, a: Color32, b: Color32) -> Color32 {
    let light = |c: Color32| c.r as i32 * 54 + c.g as i32 * 183 + c.b as i32 * 19;
    if (light(a) - light(on)).abs() >= (light(b) - light(on)).abs() { a } else { b }
}

/// Draw a straight line from `a` to `b`, `width` pixels wide, as one turned
/// rectangle, or as dashes (their length and the gap between them).
fn line(a: (i32, i32), b: (i32, i32), width: i32, dash: Option<(i32, i32)>, mut fill: impl FnMut(Shape)) {
    let (dx, dy) = ((b.0 - a.0) as i64, (b.1 - a.1) as i64);
    let len = isqrt_u64((dx * dx + dy * dy) as u64) as i64;
    if len == 0 {
        return;
    }
    let angle = angle_of(dx, dy);
    let (on, step) = dash.map_or((len, len), |(on, off)| (on as i64, (on + off) as i64));
    let mut at = 0;
    while at < len {
        let long = on.min(len - at);
        let mid = 2 * at + long;
        let (cx, cy) = (a.0 as i64 + dx * mid / (2 * len), a.1 as i64 + dy * mid / (2 * len));
        fill(Shape::rect(IRect::new((cx - long / 2) as i32, cy as i32 - width / 2, long as i32, width)).with_rotation(angle));
        at += step;
    }
}

/// The angle of (dx, dy) from the x axis, clockwise on the screen: found by
/// halving, on which side of a direction the point is.
fn angle_of(dx: i64, dy: i64) -> Angle {
    // A line is the same one either way round: keep to the right half.
    let (dx, dy) = if dx < 0 { (-dx, -dy) } else { (dx, dy) };
    let (mut lo, mut hi) = (-90 * 64, 90 * 64);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        let (sin, cos) = sin_cos_q15(Angle(mid));
        if dy * cos as i64 >= dx * sin as i64 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Angle(lo)
}
