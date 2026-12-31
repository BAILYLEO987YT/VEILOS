//! The first-time setup's steps before the account: the keyboard (first, as
//! a password and the Wi-Fi's are typed with it), Wi-Fi where the PC has a
//! card and no cable, and the time zone. Each can be passed with Enter, and
//! changed later in Settings. Only a new install has them.
//!
//! Drawn with the sign-in screen's own parts (login.rs), in its card.

use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};

use super::{at, look, rect, text, Btn, Face, Field, Ui, Wizard};
use crate::gfx::graphics::Color;
use crate::drivers::net::wifi::{self, Busy, Network, Security, View};
use crate::sys::{clock_sync, keyboard_layout, timezone};
use nt_abi::kbd::LAYOUTS;

/// The setup's pages, in order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Welcome,
    Keyboard,
    Wifi,
    Zone,
    Account,
    Password,
    Keys,
    Guest,
    Done,
}

const ORDER: [Page; 9] = [Page::Welcome, Page::Keyboard, Page::Wifi, Page::Zone, Page::Account, Page::Password, Page::Keys, Page::Guest, Page::Done];

impl Page {
    fn at(self) -> usize {
        ORDER.iter().position(|p| *p == self).unwrap_or(0)
    }

    pub fn next(self) -> Page {
        ORDER[self.at() + 1..].iter().copied().find(|p| p.offered()).unwrap_or(Page::Done)
    }

    pub fn before(self) -> Page {
        ORDER[..self.at()].iter().rev().copied().find(|p| p.offered()).unwrap_or(Page::Welcome)
    }

    /// Wi-Fi only with a card, and when no cable has the PC online already.
    fn offered(self) -> bool {
        use crate::net::network::{local_nets, AddrSource};
        self != Page::Wifi || wifi::present() && !local_nets().iter().any(|n| n.wired && n.source != AddrSource::Fallback)
    }
}

const ROW_H: i32 = 26;
const ZONE_ROWS: usize = 5;
const NET_ROWS: usize = 6;
/// Layouts side by side, and in a column.
const LAYOUT_ROWS: usize = 4;
/// A WPA2 password's shortest; a network's longest name, and password.
const PASS_MIN: usize = 8;
const NAME_MAX: usize = 32;
const PASS_MAX: usize = 128;

/// The network picked.
struct Picked {
    net: Network,
    /// A hidden one: its name is typed as well.
    typed: bool,
    /// Connect was pressed, and it isn't over.
    sent: bool,
}

pub struct Steps {
    try_it: Field,
    find: Field,
    /// Of `timezone::ZONES`. None: nothing found has been picked.
    zone: Option<usize>,
    zone_top: usize,
    /// The list's row for the keyboard, once an arrow key was pressed.
    net_row: Option<usize>,
    net_top: usize,
    picked: Option<Picked>,
    net_name: Field,
    net_pass: Field,
}

impl Steps {
    pub fn new() -> Steps {
        let mut net_name = Field::new("Its name, exactly", false);
        net_name.max = NAME_MAX;
        let mut net_pass = Field::new("Password", true);
        net_pass.max = PASS_MAX;
        Steps {
            try_it: Field::new("Try it here", false),
            find: Field::new("Search for a big city near you", false),
            zone: Some(timezone::zone_index()),
            zone_top: 0,
            net_row: None,
            net_top: 0,
            picked: None,
            net_name,
            net_pass,
        }
    }

    /// A page's fields, in the order Tab goes.
    pub fn fields(&mut self, page: Page) -> Vec<&mut Field> {
        match page {
            Page::Keyboard => vec![&mut self.try_it],
            Page::Zone => vec![&mut self.find],
            Page::Wifi => match &self.picked {
                Some(p) if p.typed => vec![&mut self.net_name, &mut self.net_pass],
                Some(p) if asks(p) => vec![&mut self.net_pass],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The zones the search leaves: every word is in its name.
    fn zones(&self) -> Vec<usize> {
        let want = self.find.text().to_lowercase();
        timezone::ZONES.iter().enumerate()
            .filter(|(_, z)| {
                let name = format!("{} {}", z.display, z.key).to_lowercase();
                want.split_whitespace().all(|w| name.contains(w))
            })
            .map(|(i, _)| i).collect()
    }

    fn unpick(&mut self) {
        self.picked = None;
        self.net_name.wipe();
        self.net_pass.wipe();
        self.net_pass.reveal = false;
    }

    fn pick_net(&mut self, v: &View, i: usize) {
        self.unpick();
        self.net_row = None;
        let list = &v.networks;
        self.picked = match list.get(i) {
            // Already on it: nothing to do.
            Some(n) if v.on.as_ref() == Some(&n.ssid) => None,
            Some(n) => Some(Picked { net: n.clone(), typed: false, sent: false }),
            None if i == list.len() => Some(Picked {
                net: Network { ssid: Vec::new(), signal: -100, security: Security::Wpa2, both_bands: false, hidden: true },
                typed: true,
                sent: false,
            }),
            None => None,
        };
    }

    /// Connecting is over: back to the list if it worked.
    fn settle(&mut self, v: &View) {
        let Some(p) = self.picked.as_mut().filter(|p| p.sent) else { return };
        if v.on.as_ref() == Some(&p.net.ssid) {
            self.unpick();
            self.net_top = 0;
        } else if v.busy == Busy::No {
            p.sent = false;
        }
    }
}

/// Does it take a password? Not with a key kept, unless that didn't work.
fn asks(p: &Picked) -> bool {
    p.typed || matches!(p.net.security, Security::Wpa2 | Security::Wpa3)
        && (!wifi::kept(&p.net.ssid) || wifi::view().problem.is_some_and(|q| q.password && q.ssid == p.net.ssid))
}

/// A page is shown: from Next or from Back.
pub fn entered(w: &mut Wizard) {
    let s = &mut w.steps;
    match w.page {
        Page::Wifi => {
            s.unpick();
            // A scan would take the card off a network it is on.
            if wifi::view().on.is_none() { wifi::look() } else { wifi::refresh() }
        }
        Page::Zone => show_zone(s),
        _ => {}
    }
}

/// Scroll to the zone picked.
fn show_zone(s: &mut Steps) {
    let list = s.zones();
    match s.zone.and_then(|z| list.iter().position(|i| *i == z)) {
        Some(at) => s.zone_top = s.zone_top.clamp((at + 1).saturating_sub(ZONE_ROWS), at),
        None => s.zone_top = 0,
    }
}

/// The main button, or Enter. Ok(true): on to the next page.
pub fn next(w: &mut Wizard) -> Result<bool, String> {
    let s = &mut w.steps;
    match w.page {
        Page::Keyboard => {
            s.try_it.wipe();
            keyboard_layout::choose_in_setup(keyboard_layout::active()).map_err(String::from)?;
            Ok(true)
        }
        Page::Zone => {
            let Some(z) = s.zone else { return Err(String::from("Pick the time zone you are in")) };
            timezone::set_zone(z).map_err(String::from)?;
            clock_sync::zone_chosen();
            Ok(true)
        }
        Page::Wifi => {
            let v = wifi::view();
            s.settle(&v);
            if s.picked.is_none() {
                return Ok(match s.net_row {
                    Some(i) => {
                        s.pick_net(&v, i);
                        false
                    }
                    None => true,
                });
            }
            connect(s, &v)?;
            Ok(false)
        }
        _ => Ok(true),
    }
}

fn connect(s: &mut Steps, v: &View) -> Result<(), String> {
    let Some(p) = s.picked.as_mut() else { return Ok(()) };
    if p.sent || v.busy != Busy::No {
        return Ok(());
    }
    if matches!(p.net.security, Security::Other(_)) {
        return Err(String::from("VEILOS can't join this kind of network yet"));
    }
    let pass = s.net_pass.text();
    if p.typed {
        p.net.ssid = s.net_name.text().into_bytes();
        if p.net.ssid.is_empty() {
            return Err(String::from("Type the network's name"));
        }
        if p.net.ssid.len() > NAME_MAX {
            return Err(String::from("A network's name isn't that long"));
        }
    } else if asks(p) && pass.is_empty() {
        return Err(String::from("Type the network's password"));
    } else if asks(p) && p.net.security == Security::Wpa2 && pass.len() < PASS_MIN {
        return Err(format!("Its password has at least {} characters", PASS_MIN));
    }
    let given = Some(pass.as_str()).filter(|t| !t.is_empty());
    p.sent = true;
    if p.typed { wifi::join_hidden(&p.net.ssid, given, true) } else { wifi::join(&p.net.ssid, given, true) }
    Ok(())
}

/// Back within a page. False: to the page before.
pub fn back(w: &mut Wizard) -> bool {
    if w.page != Page::Wifi || w.steps.picked.is_none() {
        return false;
    }
    w.steps.unpick();
    true
}

/// Something was typed.
pub fn typed(w: &mut Wizard) {
    if w.page != Page::Zone {
        return;
    }
    let s = &mut w.steps;
    let list = s.zones();
    if !s.zone.is_some_and(|z| list.contains(&z)) {
        s.zone = list.first().copied();
    }
    show_zone(s);
}

/// An arrow key; false if the page has no use for it (a field's then).
pub fn arrow(w: &mut Wizard, key: pc_keyboard::KeyCode) -> bool {
    use pc_keyboard::KeyCode as K;
    let by = match key {
        K::ArrowDown => 1i32,
        K::ArrowUp => -1,
        _ => 0,
    };
    let s = &mut w.steps;
    match w.page {
        Page::Keyboard => {
            // (Left and right belong to the field once something is in it.)
            let by = match key {
                K::ArrowRight if s.try_it.chars.is_empty() => LAYOUT_ROWS as i32,
                K::ArrowLeft if s.try_it.chars.is_empty() => -(LAYOUT_ROWS as i32),
                _ => by,
            };
            let to = keyboard_layout::active() as i32 + by;
            if by == 0 {
                return false;
            }
            if (0..LAYOUTS.len() as i32).contains(&to) {
                pick(w, to as usize);
            }
            true
        }
        Page::Zone if by != 0 => {
            let list = s.zones();
            let at = s.zone.and_then(|z| list.iter().position(|i| *i == z));
            let to = at.map_or(0, |a| (a as i32 + by).clamp(0, (list.len() as i32 - 1).max(0)) as usize);
            s.zone = list.get(to).copied();
            show_zone(s);
            true
        }
        Page::Wifi if by != 0 && s.picked.is_none() => {
            let last = wifi::view().networks.len();
            let to = s.net_row.map_or(0, |r| (r as i32 + by).clamp(0, last as i32) as usize);
            s.net_row = Some(to);
            s.net_top = s.net_top.clamp((to + 1).saturating_sub(NET_ROWS), to);
            true
        }
        _ => false,
    }
}

/// The wheel (positive: down).
pub fn wheel(w: &mut Wizard, by: i32) {
    let s = &mut w.steps;
    let (n, rows) = match w.page {
        Page::Zone => (s.zones().len(), ZONE_ROWS),
        Page::Wifi if s.picked.is_none() => (wifi::view().networks.len() + 1, NET_ROWS),
        _ => return,
    };
    let top = if w.page == Page::Zone { &mut s.zone_top } else { &mut s.net_top };
    *top = (*top as i32 + by.signum()).clamp(0, n.saturating_sub(rows) as i32) as usize;
}

/// A row was clicked: a layout, a zone (of ZONES) or a network.
pub fn pick(w: &mut Wizard, i: usize) {
    match w.page {
        Page::Keyboard => {
            // (In use at once; if it can't be kept, Next says so.)
            let _ = keyboard_layout::choose_in_setup(i);
            // Where that keyboard is used, until a zone is picked.
            let there = match LAYOUTS[i].id {
                "uk" => "GMT Standard Time",
                "de" => "W. Europe Standard Time",
                "fr" => "Romance Standard Time",
                "jp" => "Tokyo Standard Time",
                _ => timezone::zone().key,
            };
            w.steps.zone = timezone::ZONES.iter().position(|z| z.key == there);
        }
        Page::Zone => w.steps.zone = Some(i),
        Page::Wifi => {
            let v = wifi::view();
            w.steps.pick_net(&v, i);
        }
        _ => {}
    }
}

/// "Look again".
pub fn look_again() {
    if wifi::view().busy == Busy::No {
        wifi::look();
    }
}

// -----| drawing |-----

/// A row of a list, its name `indent` in. Gives the colour of its words.
fn row(ui: &mut Ui, x: i32, y: i32, w: i32, indent: i32, name: &str, right: &str, on: bool, b: Btn) -> Color {
    let (p, r) = (ui.look.palette(), at(x, y, w, ROW_H - 2));
    let words = if on {
        look::chosen(r, &p)
    } else {
        if ui.hover == Some(b) {
            look::row_hover(r, &p);
        }
        ui.look.text
    };
    let rw = if right.is_empty() { 0 } else { text::measure(Face::Ui, right) + 10 };
    text::draw(Face::Ui, &text::fit(Face::Ui, name, w - 20 - indent - rw), x + 10 + indent, y + 8, words);
    if rw > 0 {
        text::draw(Face::Ui, right, x + w - rw, y + 8, if on { words } else { ui.look.dim });
    }
    ui.buttons.push((x, y, w, ROW_H - 2, b));
    words
}

/// How far down a list is, beside it.
fn bar(ui: &Ui, x: i32, y: i32, top: usize, rows: usize, n: usize) {
    if n > rows {
        let h = rows as i32 * ROW_H - 2;
        let (len, at) = (h * rows as i32 / n as i32, h * top as i32 / n as i32);
        rect(x, y, 4, h, ui.look.field);
        rect(x, y + at, 4, len.max(8), ui.look.dim);
    }
}

fn wizard(ui: &mut Ui) -> Option<&mut Wizard> {
    match &mut ui.screen {
        super::Screen::Wizard(w) => Some(w),
        _ => None,
    }
}

/// One of these pages, under its title at `y`. Gives where it ended, and
/// the main button's label.
pub fn paint(ui: &mut Ui, page: Page, x: i32, y: i32, w: i32, ms: u64) -> (i32, &'static str) {
    match page {
        Page::Keyboard => paint_keyboard(ui, x, y, w, ms),
        Page::Wifi => paint_wifi(ui, x, y, w, ms),
        _ => paint_zone(ui, x, y, w, ms),
    }
}

pub fn title(page: Page) -> &'static str {
    match page {
        Page::Keyboard => "Your keyboard",
        Page::Wifi => "Get online",
        _ => "Where are you?",
    }
}

fn paint_keyboard(ui: &mut Ui, x: i32, mut y: i32, w: i32, ms: u64) -> (i32, &'static str) {
    let half = (w - 8) / 2;
    for (i, l) in LAYOUTS.iter().enumerate() {
        let (col, r) = ((i / LAYOUT_ROWS) as i32, (i % LAYOUT_ROWS) as i32);
        row(ui, x + col * (half + 8), y + r * ROW_H, half, 0, l.name, "", keyboard_layout::active() == i, Btn::Pick(i));
    }
    y += LAYOUT_ROWS as i32 * ROW_H + 12;
    y += ui.field(x, y, w, 0, ms);
    text::draw(Face::Ui, "Type a few signs, like @ \" # and /, to see they match.", x, y, ui.look.dim);
    (y + 22, "Next")
}

fn paint_zone(ui: &mut Ui, x: i32, mut y: i32, w: i32, ms: u64) -> (i32, &'static str) {
    y += ui.field(x, y, w, 0, ms);
    let Some(s) = wizard(ui).map(|w| &w.steps) else { return (y, "Next") };
    let (list, top, zone) = (s.zones(), s.zone_top, s.zone);
    for (r, &i) in list.iter().skip(top).take(ZONE_ROWS).enumerate() {
        row(ui, x, y + r as i32 * ROW_H, w - 10, 0, timezone::ZONES[i].display, "", zone == Some(i), Btn::Pick(i));
    }
    bar(ui, x + w - 4, y, top, ZONE_ROWS, list.len());
    if list.is_empty() {
        text::draw(Face::Ui, "Nothing by that name: try a bigger city or a country's capital.", x, y + 8, ui.look.dim);
    }
    y += ZONE_ROWS as i32 * ROW_H + 8;
    if let Some(z) = zone {
        let utc = timezone::utc_from_rtc(&crate::vsh::shell::rtc_now());
        let t = timezone::date_of(nt_abi::tz::utc_to_local(&timezone::ZONES[z].rule, utc));
        let s = format!("It's {:02}:{:02} there, {}", t.hour, t.minute, crate::vsh::shell::long_date(&t));
        text::draw(Face::Ui, &text::fit(Face::Ui, &s, w), x, y, ui.look.text);
    }
    y += 18;
    if !clock_sync::is_right() {
        text::draw(Face::Ui, "The clock sets itself once VEILOS is online.", x, y, ui.look.dim);
    }
    (y + 18, "Next")
}

fn paint_wifi(ui: &mut Ui, x: i32, mut y: i32, w: i32, ms: u64) -> (i32, &'static str) {
    let v = wifi::view();
    let look = ui.look.clone();
    let Some(s) = wizard(ui).map(|w| &mut w.steps) else { return (y, "Next") };
    s.settle(&v);
    let (top, sel) = (s.net_top, s.net_row);
    let picked = s.picked.as_ref().map(|p| {
        (if p.typed { String::from("A hidden network") } else { wifi::name(&p.net.ssid) }, p.net.security, p.typed, p.sent)
    });
    let bad = look.trouble();
    // What it is doing, or what went wrong.
    let (line, colour) = match (&v.busy, &v.problem) {
        (Busy::Starting, _) => (String::from("Starting Wi-Fi..."), look.dim),
        (Busy::Looking, _) => (String::from("Looking for networks..."), look.dim),
        (Busy::Joining(n), _) => (format!("Joining {}...", wifi::name(n)), look.dim),
        (Busy::Leaving, _) => (String::from("Disconnecting..."), look.dim),
        (Busy::No, Some(q)) => (q.text.clone(), bad),
        (Busy::No, None) => match &v.on {
            Some(n) => (format!("Connected to {}", wifi::name(n)), look.text),
            None if v.looked && v.networks.is_empty() => (String::from("No networks found"), look.dim),
            None => (String::from("Pick your Wi-Fi network"), look.dim),
        },
    };
    let Some((name, security, typed, sent)) = picked else {
        ui.button(x + w - 90, y - 8, 90, 24, "Look again", false, Btn::LookAgain);
        text::draw(Face::Ui, &text::fit(Face::Ui, &line, w - 100), x, y, colour);
        y += 24;
        let n = v.networks.len();
        for (r, i) in (top..=n).take(NET_ROWS).enumerate() {
            let (name, right) = match v.networks.get(i) {
                Some(net) => (wifi::name(&net.ssid), match net.security {
                    _ if v.on.as_ref() == Some(&net.ssid) => "Connected",
                    _ if wifi::kept(&net.ssid) => "Saved",
                    Security::Open => "Open",
                    Security::Wpa2 | Security::Wpa3 => "Password",
                    Security::Other(_) => "Can't join",
                }),
                None => (String::from("A hidden network"), "Type its name"),
            };
            let ry = y + r as i32 * ROW_H;
            let words = row(ui, x, ry, w - 10, 28, &name, right, sel == Some(i), Btn::Pick(i));
            if let Some(net) = v.networks.get(i) {
                let lit = crate::drivers::net::signal::bars(net.signal) as i32;
                for b in 0..4 {
                    let h = 4 + 3 * b;
                    rect(x + 10 + b * 5, ry + 18 - h, 3, h, if b < lit { words } else { look::mix(look.card, look.text, 35) });
                }
            }
        }
        bar(ui, x + w - 4, y, top, NET_ROWS, n + 1);
        y += NET_ROWS as i32 * ROW_H + 6;
        return (y, if sel.is_some() { "Choose" } else if v.on.is_some() { "Next" } else { "Skip for now" });
    };
    text::draw(Face::Ui, &text::fit(Face::Ui, &name, w), x, y, look.text);
    y += 26;
    let n = super::fields_mut(&mut ui.screen).len();
    for i in 0..n {
        y += ui.field(x, y, w, i, ms);
    }
    let note = match security {
        _ if typed => "Leave the password empty if it has none.",
        Security::Open => "It has no password: others nearby may see what you do on it.",
        Security::Other(_) => "VEILOS can't join this kind of network yet.",
        _ => "VEILOS joins it by itself from now on.",
    };
    text::draw(Face::Ui, &text::fit(Face::Ui, note, w), x, y, look.dim);
    y += 24;
    if v.busy != Busy::No || v.problem.is_some() {
        text::draw(Face::Ui, &text::fit(Face::Ui, &line, w), x, y, colour);
        y += 20;
    }
    (y, if sent { "Connecting..." } else { "Connect" })
}
