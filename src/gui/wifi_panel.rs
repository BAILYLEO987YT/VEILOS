//! The network flyout (gui/flyout.rs) on a PC with a Wi-Fi card: how the PC
//! is connected, the Wi-Fi networks around, and, once one is picked, its
//! password, whether to join it by itself from now on, and its band if it has
//! two. The list's last row is for a network that doesn't say its name: that
//! is typed too. The work is drivers/net/wifi.rs's.
//!
//! In the list: a press, or Up, Down and Enter, picks a network, and the
//! wheel scrolls. With a network picked the panel has the keyboard: what is
//! typed is the password, Enter connects and Esc goes back to the list. While
//! a password is typed, secure input is on (security/secure_input.rs).
//!
//! GUI task only.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::drivers::net::wifi::{self, Band, Busy, Network, Security, View};
use crate::gfx::graphics::Color;
use crate::gui::gui_toolkit::{ColorPalette, Rect, Renderer};

pub const W: u32 = 360;
pub const H: u32 = 432;

const PAD: i32 = 14;
/// Where the Wi-Fi part starts, and its list.
const WIFI_Y: i32 = 88;
const LIST_Y: i32 = WIFI_Y + 52;
const ROW_H: i32 = 36;
const ROWS: usize = 7;
const BTN_H: u32 = 28;
/// A WPA3 password can be of any length; a WPA2 one has 8 to 63 characters,
/// or is a key of 64 digits.
const PASS_MAX: usize = 128;
const PASS_MIN: usize = 8;
const NAME_MAX: usize = 32;

/// The network picked.
struct Picked {
    /// The name typed, if `typed`.
    net: Network,
    /// A hidden network: its name is typed as well.
    typed: bool,
    /// The keyboard is at the name.
    at_name: bool,
    pass: String,
    show: bool,
    keep: bool,
    /// Connect was pressed: the panel goes back to the list if it works.
    sent: bool,
}

struct Panel {
    picked: Option<Picked>,
    /// The list's row for the keyboard, once an arrow key was pressed.
    row: Option<usize>,
    top: usize,
}

static PANEL: Mutex<Panel> = Mutex::new(Panel { picked: None, row: None, top: 0 });

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Name,
    Password,
    Show,
    Keep,
    Band(Band),
    Connect,
    Disconnect,
    Forget,
    Back,
}

/// The flyout opened.
pub fn opened() {
    reset();
    // A scan takes the card off its network for seconds: only when there is
    // none to disturb.
    if wifi::view().on.is_some() {
        wifi::refresh();
    } else {
        wifi::look();
    }
}

/// The flyout closed: nothing typed stays.
pub fn reset() {
    let mut p = PANEL.lock();
    p.picked = None;
    (p.row, p.top) = (None, 0);
}

fn open() -> bool {
    crate::gui::flyout::open_now() == Some(crate::gui::flyout::Flyout::Network)
}

/// A network is picked: keys go to the panel, not to the window behind it.
pub fn has_keys() -> bool {
    open() && PANEL.lock().picked.is_some()
}

/// A password is being typed (security/secure_input.rs).
pub fn taking_password() -> bool {
    open() && {
        let v = wifi::view();
        PANEL.lock().picked.as_ref().is_some_and(|k| asks(k, &v))
    }
}

/// The guest's networks aren't kept, and it doesn't forget others'.
fn guest() -> bool {
    let name = crate::security::users::SESSION.lock().username.clone();
    crate::security::users::USER_DB.lock().find(&name).is_none_or(|u| u.role == crate::security::users::UserRole::Guest)
}

fn is_on(net: &Network, v: &View) -> bool {
    v.on.as_ref() == Some(&net.ssid)
}

/// Does it take a password typed here? Not with a key kept, unless that one
/// didn't work.
fn asks(k: &Picked, v: &View) -> bool {
    k.typed || matches!(k.net.security, Security::Wpa2 | Security::Wpa3) && !is_on(&k.net, v)
        && (!wifi::kept(&k.net.ssid) || !k.pass.is_empty()
            || v.problem.as_ref().is_some_and(|p| p.password && p.ssid == k.net.ssid))
}

/// Is what was typed enough of a password?
fn enough(k: &Picked) -> bool {
    match k.net.security {
        _ if k.typed => true, // it may have none
        Security::Wpa3 => !k.pass.is_empty(),
        _ => k.pass.len() >= PASS_MIN,
    }
}

fn may_connect(k: &Picked, v: &View) -> bool {
    if k.typed {
        return v.busy == Busy::No && !k.net.ssid.is_empty();
    }
    v.busy == Busy::No && !is_on(&k.net, v) && !matches!(k.net.security, Security::Other(_))
        && (!asks(k, v) || enough(k))
}

/// Where the picked network's controls are.
fn controls(b: Rect, k: &Picked, v: &View) -> Vec<(Rect, Control)> {
    let (x, w) = (b.x + PAD, b.w as i32 - 2 * PAD);
    let mut y = b.y + LIST_Y + 24;
    let mut out = Vec::new();
    let other = matches!(k.net.security, Security::Other(_));
    let (on, kept) = (!k.typed && is_on(&k.net, v), !k.typed && wifi::kept(&k.net.ssid));
    if k.typed {
        out.push((Rect::new(x, y + 20, w as u32, 32), Control::Name));
        y += 64;
    }
    if asks(k, v) {
        out.push((Rect::new(x, y + 20, w as u32 - 70, 32), Control::Password));
        out.push((Rect::new(x + w - 62, y + 20, 62, 32), Control::Show));
        y += 64;
    }
    if !on && !other && !kept && !guest() {
        out.push((Rect::new(x, y, w as u32, 24), Control::Keep));
        y += 34;
    }
    // Also when only one is heard now but the other was chosen before.
    if !k.typed && !other && !guest() && (k.net.both_bands || wifi::band_of(&k.net.ssid) != Band::Any) {
        for (i, band) in [Band::Any, Band::High, Band::Low].into_iter().enumerate() {
            out.push((Rect::new(x + i as i32 * (w + 8) / 3, y + 20, (w as u32 - 16) / 3, BTN_H), Control::Band(band)));
        }
        y += 58;
    }
    y += 6;
    let mut at = x;
    if on {
        out.push((Rect::new(at, y, 104, BTN_H), Control::Disconnect));
        at += 112;
    } else if !other {
        out.push((Rect::new(at, y, 104, BTN_H), Control::Connect));
        at += 112;
    }
    if kept && !guest() {
        out.push((Rect::new(at, y, 104, BTN_H), Control::Forget));
    }
    out.push((Rect::new(x + w - 84, y, 84, BTN_H), Control::Back));
    out
}

fn look_button(b: Rect) -> Rect {
    Rect::new(b.x + b.w as i32 - PAD - 92, b.y + WIFI_Y + 2, 92, 24)
}

fn row_rect(b: Rect, i: usize) -> Rect {
    Rect::new(b.x + 6, b.y + LIST_Y + i as i32 * ROW_H, b.w - 12, ROW_H as u32 - 2)
}

/// The list, the network the PC is on first.
fn rows(v: &View) -> Vec<Network> {
    let mut l = v.networks.clone();
    l.sort_by_key(|n| !is_on(n, v));
    l
}

fn pick(p: &mut Panel, net: Network) {
    let keep = !guest();
    p.picked = Some(Picked { net, typed: false, at_name: false, pass: String::new(), show: false, keep, sent: false });
}

/// The list's last row.
fn pick_hidden(p: &mut Panel) {
    pick(p, Network { ssid: Vec::new(), signal: -100, security: Security::Wpa2, both_bands: false, hidden: true });
    if let Some(k) = p.picked.as_mut() {
        (k.typed, k.at_name) = (true, true);
    }
}

/// Pick row `i` of the list.
fn pick_row(p: &mut Panel, list: &[Network], i: usize) {
    match list.get(i) {
        Some(n) => pick(p, n.clone()),
        None if i == list.len() => pick_hidden(p),
        None => {}
    }
}

fn act(p: &mut Panel, c: Control, v: &View) {
    let Some(k) = p.picked.as_mut() else { return };
    match c {
        Control::Name => k.at_name = true,
        Control::Password => k.at_name = false,
        Control::Show => k.show = !k.show,
        Control::Keep => k.keep = !k.keep,
        Control::Band(band) if v.busy == Busy::No && wifi::band_of(&k.net.ssid) != band => wifi::choose_band(&k.net.ssid, band),
        Control::Band(_) => {}
        Control::Connect if may_connect(k, v) => {
            let asked = asks(k, v);
            k.sent = true;
            // One kept already stays so, with its new key.
            let keep = !guest() && (k.keep || wifi::kept(&k.net.ssid));
            let pass = Some(k.pass.as_str()).filter(|p| asked && !p.is_empty());
            if k.typed {
                wifi::join_hidden(&k.net.ssid, pass, keep);
            } else {
                wifi::join(&k.net.ssid, pass, keep);
            }
        }
        Control::Connect => {}
        Control::Disconnect if v.busy == Busy::No => {
            wifi::leave();
            p.picked = None;
        }
        Control::Disconnect => {}
        Control::Forget => {
            wifi::forget(&k.net.ssid);
            if is_on(&k.net, v) {
                wifi::leave();
            }
            p.picked = None;
        }
        Control::Back => p.picked = None,
    }
}

/// Connect was pressed and is over: the list again if the PC is on it.
fn settle(p: &mut Panel, v: &View) {
    let Some(k) = p.picked.as_mut() else { return };
    if k.sent && is_on(&k.net, v) {
        p.picked = None;
        p.top = 0;
    } else if k.sent && v.problem.as_ref().is_some_and(|q| q.ssid == k.net.ssid || q.ssid.is_empty()) {
        k.sent = false;
    }
}

/// A press inside the flyout.
pub fn press(b: Rect, x: i32, y: i32) {
    let v = wifi::view();
    let mut p = PANEL.lock();
    settle(&mut p, &v);
    if let Some(k) = &p.picked {
        let hit = controls(b, k, &v).into_iter().find(|(r, _)| r.contains(x, y));
        if let Some((_, c)) = hit {
            act(&mut p, c, &v);
        }
        return;
    }
    if look_button(b).contains(x, y) {
        if v.busy == Busy::No {
            wifi::look();
        }
        return;
    }
    let list = rows(&v);
    if let Some(i) = (0..ROWS).find(|&i| row_rect(b, i).contains(x, y)) {
        let i = p.top + i;
        pick_row(&mut p, &list, i);
    }
}

/// The wheel over the flyout (positive: down).
pub fn wheel(delta: i32) {
    let n = wifi::view().networks.len() + 1;
    let mut p = PANEL.lock();
    if p.picked.is_none() {
        p.top = (p.top as i32 + delta.signum()).clamp(0, n.saturating_sub(ROWS) as i32) as usize;
    }
}

/// A key's make code, before it is decoded. True if it's the panel's; Esc
/// in the list isn't (the flyout closes).
pub fn key(code: u16) -> bool {
    let v = wifi::view();
    let mut p = PANEL.lock();
    settle(&mut p, &v);
    if p.picked.is_some() {
        match code {
            0x01 => p.picked = None,
            // From the name to the password first.
            0x1C | 0xE01C if p.picked.as_ref().is_some_and(|k| k.at_name) => act(&mut p, Control::Password, &v),
            0x1C | 0xE01C => act(&mut p, Control::Connect, &v),
            // Tab and the arrows: not the window's behind, nor the shell's.
            0x0F | 0xE048 | 0xE050 => if let Some(k) = p.picked.as_mut().filter(|k| k.typed) {
                k.at_name = !k.at_name;
            },
            0xE04B | 0xE04D => {}
            _ => return false,
        }
        return true;
    }
    let list = rows(&v);
    match code {
        0xE048 | 0xE050 => {
            let last = list.len();
            let i = match p.row {
                None => 0,
                Some(i) if code == 0xE050 => (i + 1).min(last),
                Some(i) => i.saturating_sub(1).min(last),
            };
            p.row = Some(i);
            p.top = p.top.clamp((i + 1).saturating_sub(ROWS), i);
        }
        // Enter is the panel's once an arrow key has picked a row.
        0x1C | 0xE01C => match p.row {
            Some(i) => pick_row(&mut p, &list, i),
            None => return false,
        },
        _ => return false,
    }
    true
}

/// A character typed. True if the panel has the keyboard.
pub fn on_key(ch: char) -> bool {
    if !has_keys() {
        return false;
    }
    let v = wifi::view();
    let mut p = PANEL.lock();
    if let Some(k) = p.picked.as_mut().filter(|k| !k.sent && k.at_name) {
        let mut name = String::from_utf8(core::mem::take(&mut k.net.ssid)).unwrap_or_default();
        match ch {
            '\x08' => {
                name.pop();
            }
            c if !c.is_control() && name.len() + c.len_utf8() <= NAME_MAX => name.push(c),
            _ => {}
        }
        k.net.ssid = name.into_bytes();
    } else if let Some(k) = p.picked.as_mut().filter(|k| !k.sent && asks(k, &v)) {
        match ch {
            '\x08' => {
                // Emptied, it still asks: `asks` goes by the last answer.
                k.pass.pop();
            }
            c if !c.is_control() && k.pass.len() + c.len_utf8() <= PASS_MAX => k.pass.push(c),
            _ => {}
        }
    }
    true
}

/// Ctrl+V. True if the panel has the keyboard.
pub fn paste() -> bool {
    if !has_keys() {
        return false;
    }
    let text = crate::gui::clipboard::CLIPBOARD.lock().paste_text(0);
    for c in text.as_deref().and_then(|t| t.lines().next()).unwrap_or("").chars() {
        on_key(c);
    }
    true
}

// -----| drawing |-----

fn button(r: &Renderer, b: Rect, label: &str, fill: Color, text: Color, border: Color) {
    r.fill_rect(b, fill);
    r.stroke_rect(b, border);
    r.draw_text(label, b.x + (b.w as i32 - r.text_width(label)) / 2, b.y + b.h as i32 / 2 - 4, text);
}

fn bars(r: &Renderer, x: i32, bottom: i32, signal: i8, p: &ColorPalette) {
    let n = crate::drivers::net::signal::bars(signal) as i32;
    for i in 0..4 {
        let h = 4 + 4 * i;
        // In high contrast the border is as bright as the text: only the lit ones.
        if i < n || p.border != p.text_primary {
            r.fill_rect(Rect::new(x + i * 5, bottom - h, 3, h as u32), if i < n { p.text_primary } else { p.border });
        }
    }
}

/// How the PC is connected.
fn paint_state(r: &Renderer, b: Rect, v: &View, p: &ColorPalette) {
    let nets = crate::net::network::local_nets();
    let (cable, air) = (nets.iter().any(|n| n.wired), nets.iter().any(|n| !n.wired));
    let (text, colour) = match (cable, air) {
        (true, true) => ("Connected by cable and Wi-Fi", p.success),
        (true, false) => ("Connected by cable", p.success),
        (false, true) => ("Connected by Wi-Fi", p.success),
        (false, false) if v.on.is_some() => ("On Wi-Fi, getting an address...", p.text_secondary),
        _ => ("Not connected", p.warning),
    };
    r.draw_text("Network", b.x + PAD, b.y + 14, p.text_primary);
    r.draw_text(text, b.x + PAD, b.y + 38, colour);
    if let Some(n) = nets.first() {
        let mut line = format!("Address {}", n.ip.address());
        if let Some(g) = n.gateway {
            line.push_str(&format!(", router {}", g));
        }
        r.draw_text(&r.fit_text(&line, b.w as i32 - 2 * PAD), b.x + PAD, b.y + 60, p.text_secondary);
    }
}

pub fn paint(r: &Renderer, b: Rect, p: ColorPalette) {
    let v = wifi::view();
    let mut panel = PANEL.lock();
    settle(&mut panel, &v);
    paint_state(r, b, &v, &p);
    r.fill_rect(Rect::new(b.x + PAD, b.y + WIFI_Y - 8, b.w - 2 * PAD as u32, 1), p.border);
    r.draw_text("Wi-Fi", b.x + PAD, b.y + WIFI_Y + 10, p.text_primary);
    // What it is doing, or what went wrong.
    let room = b.w as i32 - 2 * PAD;
    let (line, colour) = match (&v.busy, &v.problem) {
        (Busy::Starting, _) => (String::from("Starting Wi-Fi..."), p.text_secondary),
        (Busy::Looking, _) => (String::from("Looking for networks..."), p.text_secondary),
        (Busy::Joining(s), _) => (format!("Joining {}...", wifi::name(s)), p.text_secondary),
        (Busy::Leaving, _) => (String::from("Disconnecting..."), p.text_secondary),
        (Busy::No, Some(q)) => (q.text.clone(), p.danger),
        (Busy::No, None) => match &v.on {
            Some(s) => (match v.on_band {
                Some(band) => format!("Connected to {} on {}", wifi::name(s), band.name()),
                None => format!("Connected to {}", wifi::name(s)),
            }, p.success),
            None if v.looked && v.networks.is_empty() => (String::from("No networks found"), p.text_secondary),
            None if panel.picked.is_some() => (String::new(), p.text_secondary),
            None => (String::from("Pick a network to join it"), p.text_secondary),
        },
    };
    r.draw_text(&r.fit_text(&line, room), b.x + PAD, b.y + WIFI_Y + 34, colour);
    match &panel.picked {
        Some(k) => paint_picked(r, b, k, &v, &p),
        None => paint_list(r, b, &panel, &v, &p),
    }
}

fn paint_list(r: &Renderer, b: Rect, panel: &Panel, v: &View, p: &ColorPalette) {
    let idle = v.busy == Busy::No;
    button(r, look_button(b), "Look again", p.surface, if idle { p.text_primary } else { p.text_disabled }, p.border);
    let list = rows(v);
    let mouse = crate::task::mouse::MOUSE_STATE.try_lock().map(|m| (m.x as i32, m.y as i32));
    for (i, n) in list.iter().enumerate().skip(panel.top).take(ROWS) {
        let row = row_rect(b, i - panel.top);
        if panel.row == Some(i) {
            r.fill_rect(row, p.selection);
        } else if mouse.is_some_and(|(x, y)| row.contains(x, y)) {
            r.fill_rect(row, p.surface);
        }
        bars(r, row.x + 10, row.y + 25, n.signal, p);
        let (state, colour) = if is_on(n, v) {
            ("Connected", p.success)
        } else if wifi::kept(&n.ssid) {
            ("Saved", p.text_secondary)
        } else {
            match n.security {
                Security::Open => ("Open", p.text_secondary),
                Security::Wpa2 | Security::Wpa3 => ("Password", p.text_secondary),
                Security::Other(_) => ("Can't join", p.text_disabled),
            }
        };
        let right = row.x + row.w as i32 - 10 - r.text_width(state);
        r.draw_text(state, right, row.y + 13, colour);
        r.draw_text(&r.fit_text(&wifi::name(&n.ssid), right - 12 - (row.x + 40)), row.x + 40, row.y + 13, p.text_primary);
    }
    let n = list.len() + 1;
    if (panel.top..panel.top + ROWS).contains(&list.len()) {
        let row = row_rect(b, list.len() - panel.top);
        if panel.row == Some(list.len()) {
            r.fill_rect(row, p.selection);
        } else if mouse.is_some_and(|(x, y)| row.contains(x, y)) {
            r.fill_rect(row, p.surface);
        }
        r.draw_text("Hidden network", row.x + 40, row.y + 13, p.text_primary);
        let state = "Type its name";
        r.draw_text(state, row.x + row.w as i32 - 10 - r.text_width(state), row.y + 13, p.text_secondary);
    }
    let foot = b.y + b.h as i32 - 22;
    if n > ROWS {
        let last = (panel.top + ROWS).min(n);
        r.draw_text(&format!("{} to {} of {}: scroll for more", panel.top + 1, last, n), b.x + PAD, foot, p.text_secondary);
    }
}

fn paint_picked(r: &Renderer, b: Rect, k: &Picked, v: &View, p: &ColorPalette) {
    let room = b.w as i32 - 2 * PAD;
    let title = if k.typed { String::from("Hidden network") } else { wifi::name(&k.net.ssid) };
    r.draw_text(&r.fit_text(&title, room), b.x + PAD, b.y + LIST_Y + 8, p.text_primary);
    let list = controls(b, k, v);
    for (c, what) in &list {
        match what {
            Control::Name | Control::Password => {
                let (label, text) = match what {
                    Control::Name => ("Name", String::from_utf8_lossy(&k.net.ssid).into_owned()),
                    _ if k.show => ("Password", k.pass.clone()),
                    _ => ("Password", k.pass.chars().map(|_| '*').collect()),
                };
                let here = k.at_name == (*what == Control::Name);
                r.draw_text(label, c.x, c.y - 14, p.text_secondary);
                r.fill_rect(*c, p.surface);
                r.stroke_rect(*c, if here { p.accent } else { p.border });
                let mut shown = text;
                // Its end, where the typing is.
                while r.text_width(&shown) > c.w as i32 - 20 {
                    shown.remove(0);
                }
                r.draw_text(&shown, c.x + 8, c.y + 12, p.text_primary);
                if here && !k.sent {
                    r.fill_rect(Rect::new(c.x + 9 + r.text_width(&shown), c.y + 7, 1, c.h - 14), p.cursor);
                }
            }
            Control::Show => button(r, *c, if k.show { "Hide" } else { "Show" }, p.surface, p.text_primary, p.border),
            Control::Keep => {
                let tick = Rect::new(c.x, c.y + 4, 16, 16);
                r.fill_rect(tick, if k.keep { p.accent } else { p.surface });
                r.stroke_rect(tick, p.border);
                if k.keep {
                    r.fill_rect(Rect::new(tick.x + 5, tick.y + 5, 6, 6), p.titlebar_text);
                }
                r.draw_text("Connect to it when VEILOS starts", c.x + 26, c.y + 8, p.text_primary);
            }
            Control::Band(band) => {
                if *band == Band::Any {
                    r.draw_text("Band", c.x, c.y - 14, p.text_secondary);
                }
                let chosen = wifi::band_of(&k.net.ssid) == *band;
                button(r, *c, band.name(), if chosen { p.accent } else { p.surface }, p.text_primary, p.border);
            }
            Control::Connect => {
                let ready = may_connect(k, v);
                button(r, *c, "Connect", if ready { p.accent } else { p.surface }, if ready { p.text_primary } else { p.text_disabled }, p.border);
            }
            Control::Disconnect => button(r, *c, "Disconnect", p.surface, p.text_primary, p.border),
            Control::Forget => button(r, *c, "Forget", p.surface, p.text_primary, p.border),
            Control::Back => button(r, *c, "Back", p.surface, p.text_primary, p.border),
        }
    }
    // What to know about it, under the buttons.
    let mut y = list.last().map_or(b.y + LIST_Y + 40, |(c, _)| c.y + c.h as i32 + 16);
    let notes: [&str; 2] = match k.net.security {
        _ if k.typed => ["Type its name exactly, capitals too. Leave the", "password empty if it has none."],
        _ if is_on(&k.net, v) && wifi::band_of(&k.net.ssid) != Band::Any => ["If this band is out of reach, VEILOS uses the", "other one."],
        _ if is_on(&k.net, v) => ["", ""],
        Security::Other(_) => ["VEILOS can't join this kind of network yet, only", "open ones and those with a WPA2 or WPA3 password."],
        Security::Open => ["It has no password: others nearby may", "see what you do on it."],
        Security::Wpa2 if asks(k, v) && k.pass.len() < PASS_MIN => ["The password has at least 8 characters.", ""],
        Security::Wpa2 | Security::Wpa3 => ["", ""],
    };
    for n in notes {
        r.draw_text(&r.fit_text(n, room), b.x + PAD, y, p.text_secondary);
        y += 20;
    }
}
