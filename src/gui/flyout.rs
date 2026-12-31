//! The taskbar tray's flyouts, as Windows opens them above the tray:
//!
//! - Volume (the "Vol" label): a slider to click or drag (or the wheel over
//!   it, or the arrow keys while it's open), Mute, and the device played on.
//! - Network (the "Net" label): the wired connection, its address and
//!   gateway, and the adapters. On a PC with a Wi-Fi card, the networks
//!   around too, to join one (gui/wifi_panel.rs).
//! - Battery (its percentage, on a laptop): the charge, the time left, the
//!   charger, a slider for the screen's brightness, and the power modes.
//!
//! (The clock opens the notification centre, with the calendar.)
//!
//! One at a time; a press away from it or Esc closes it, and the press goes
//! on to what is there. Runs from the GUI task and the input poll (which
//! may be the timer interrupt: nothing here waits on a lock then, and the
//! flyout's size doesn't depend on what it shows).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

use crate::arch::powermode::{self, mode, MODES};
use crate::gfx::graphics::Color;
use crate::gui::desktop::work_area;
use crate::gui::look::{self, Kind};
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Flyout {
    Volume = 1,
    Network = 2,
    Battery = 3,
}

static OPEN: AtomicU8 = AtomicU8::new(0);
/// The slider's thumb is held.
static DRAGGING: AtomicBool = AtomicBool::new(false);
/// When the last press closed a flyout by being away from it (0: it didn't),
/// and which: that press may have been on its own tray label, whose click then
/// asks to toggle it (shell::run_action). Another label's click opens that one.
static CLOSED_BY_PRESS: AtomicU64 = AtomicU64::new(0);
static CLOSED: AtomicU8 = AtomicU8::new(0);
const REOPEN_GUARD_MS: u64 = 1000;

const VOLUME_W: u32 = 320;
const VOLUME_H: u32 = 150;
const NETWORK_W: u32 = 340;
const NETWORK_H: u32 = 210;
const BATTERY_W: u32 = 320;
const BATTERY_H: u32 = 150;
/// A step of the wheel or an arrow key.
const STEP: i32 = 2;

/// The power mode a press asked for, plus 1: set where files can be written.
static WANTED_MODE: AtomicU8 = AtomicU8::new(0);

/// From the GUI task: do what a press asked for.
pub fn work() {
    let wanted = WANTED_MODE.swap(0, Ordering::AcqRel) as usize;
    if let Some(&m) = wanted.checked_sub(1).and_then(|i| MODES.get(i)) {
        if let Err(e) = powermode::set(m) {
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Power", e);
        }
    }
}

fn now_ms() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

pub fn open_now() -> Option<Flyout> {
    match OPEN.load(Ordering::Acquire) {
        1 => Some(Flyout::Volume),
        2 => Some(Flyout::Network),
        3 => Some(Flyout::Battery),
        _ => None,
    }
}

pub fn is_open() -> bool {
    open_now().is_some()
}

pub fn close() {
    if OPEN.swap(0, Ordering::AcqRel) == Flyout::Network as u8 {
        crate::gui::wifi_panel::reset();
    }
    DRAGGING.store(false, Ordering::Relaxed);
}

/// Its tray label was clicked: open it (the other closes), or close it.
pub fn toggle(f: Flyout) {
    if open_now() == Some(f) {
        close();
        return;
    }
    if CLOSED.load(Ordering::Relaxed) == f as u8 && now_ms().saturating_sub(CLOSED_BY_PRESS.load(Ordering::Relaxed)) < REOPEN_GUARD_MS {
        return;
    }
    // One thing over the tray at a time.
    crate::gui::notif_center::close();
    crate::gui::search::close();
    close();
    OPEN.store(f as u8, Ordering::Release);
    if f == Flyout::Network {
        crate::drivers::net::r8169::look_now();
    }
    if f == Flyout::Network && crate::drivers::net::wifi::present() {
        crate::gui::wifi_panel::opened();
    }
}

/// Where it is: above the tray, at the right.
fn rect(f: Flyout) -> Rect {
    let (w, h) = match f {
        Flyout::Volume => (VOLUME_W, VOLUME_H),
        Flyout::Network if crate::drivers::net::wifi::present() => (crate::gui::wifi_panel::W, crate::gui::wifi_panel::H),
        Flyout::Network => (NETWORK_W, NETWORK_H),
        Flyout::Battery => (BATTERY_W, battery_h()),
    };
    // Over the tray: the main display's bottom right.
    let (mx, mw, _) = crate::gui::desktop::main_display();
    Rect::new(mx + mw as i32 - w as i32 - 8, work_area().1 - h as i32 - 8, w, h)
}

pub fn contains(x: i32, y: i32) -> bool {
    open_now().is_some_and(|f| rect(f).contains(x, y))
}

/// The volume flyout's parts: Mute, the slider's track.
fn volume_parts(r: Rect) -> (Rect, Rect) {
    let mute = Rect::new(r.x + 14, r.y + 60, 64, 26);
    let track = Rect::new(mute.x + mute.w as i32 + 18, r.y + 68, r.w - 14 - 64 - 18 - 60, 10);
    (mute, track)
}

/// The volume flyout's second row: the output (a click: the next one),
/// and Test.
fn output_parts(r: Rect) -> (Rect, Rect) {
    let test = Rect::new(r.x + r.w as i32 - 14 - 64, r.y + 104, 64, 26);
    let output = Rect::new(r.x + 14 + 56, r.y + 104, (test.x - 8 - (r.x + 14 + 56)) as u32, 26);
    (output, test)
}

/// How tall the battery flyout is: with a row for the power modes where the
/// processor goes by them.
fn battery_h() -> u32 {
    BATTERY_H + if crate::arch::cpupower::takes_hints() { 44 } else { 0 }
}

/// The battery flyout's power modes: a button each.
fn power_buttons(r: Rect) -> [Rect; 3] {
    let w = (r.w as i32 - 28 - 12) / 3;
    [0, 1, 2].map(|i| Rect::new(r.x + 14 + i * (w + 6), r.y + 148, w as u32, 28))
}

/// The battery flyout's brightness slider.
fn brightness_track(r: Rect) -> Rect {
    Rect::new(r.x + 14 + 82, r.y + 112, r.w - 14 - 82 - 60, 10)
}

fn set_brightness(v: i32) {
    crate::gui::desktop::BRIGHTNESS.store(v.clamp(5, 100), Ordering::Relaxed);
}

/// The volume for the pointer at `x` over the track.
fn volume_at(track: Rect, x: i32) -> u8 {
    let f = (x - track.x).clamp(0, track.w as i32) as i64 * 100 / track.w.max(1) as i64;
    f as u8
}

fn set_volume(v: i32) {
    let v = v.clamp(0, 100) as u8;
    crate::drivers::audio::set_volume(v);
    // Turning it up is wanting to hear it.
    if v > 0 {
        crate::drivers::audio::set_muted(false);
    }
}

/// A press: inside, its controls (true: the press is the flyout's);
/// away from it, it closes (false: the press goes on).
pub fn pointer_press(x: i32, y: i32) -> bool {
    let Some(f) = open_now() else {
        // A new press: whatever closed before it, it may open again.
        CLOSED_BY_PRESS.store(0, Ordering::Relaxed);
        return false;
    };
    let r = rect(f);
    if !r.contains(x, y) {
        close();
        CLOSED.store(f as u8, Ordering::Relaxed);
        CLOSED_BY_PRESS.store(now_ms(), Ordering::Relaxed);
        return false;
    }
    if f == Flyout::Volume {
        let (mute, track) = volume_parts(r);
        let (output, test) = output_parts(r);
        if output.contains(x, y) {
            // Automatic, then each output in turn.
            let n = crate::drivers::audio::outputs().len();
            crate::drivers::audio::set_output((crate::drivers::audio::output_choice() + 1) % (n + 1));
        } else if test.contains(x, y) {
            crate::drivers::audio::test_tone();
        } else if mute.contains(x, y) {
            crate::drivers::audio::set_muted(!crate::drivers::audio::muted());
        } else if Rect::new(track.x - 8, track.y - 10, track.w + 16, track.h + 20).contains(x, y) {
            set_volume(volume_at(track, x) as i32);
            DRAGGING.store(true, Ordering::Relaxed);
        }
    } else if f == Flyout::Battery {
        let track = brightness_track(r);
        if Rect::new(track.x - 8, track.y - 10, track.w + 16, track.h + 20).contains(x, y) {
            set_brightness(volume_at(track, x) as i32);
            DRAGGING.store(true, Ordering::Relaxed);
        } else if crate::arch::cpupower::takes_hints() {
            if let Some(i) = power_buttons(r).iter().position(|b| b.contains(x, y)) {
                WANTED_MODE.store(i as u8 + 1, Ordering::Release);
            }
        }
    } else if crate::drivers::net::wifi::present() {
        crate::gui::wifi_panel::press(r, x, y);
    }
    true
}

/// The pointer moved (button `held` or not): the slider follows while its
/// thumb is held. True while it is.
pub fn pointer_drag(x: i32, held: bool) -> bool {
    if !DRAGGING.load(Ordering::Relaxed) {
        return false;
    }
    match open_now() {
        Some(Flyout::Volume) if held => {
            let (_, track) = volume_parts(rect(Flyout::Volume));
            set_volume(volume_at(track, x) as i32);
        }
        Some(Flyout::Battery) if held => set_brightness(volume_at(brightness_track(rect(Flyout::Battery)), x) as i32),
        _ => {
            DRAGGING.store(false, Ordering::Relaxed);
            return false;
        }
    }
    true
}

/// The wheel over the volume flyout: up louder, down quieter (positive is
/// down, as apps::scroll_pointer takes it). True if it was over a flyout.
pub fn wheel(x: i32, y: i32, delta: i32) -> bool {
    let Some(f) = open_now() else { return false };
    if !rect(f).contains(x, y) {
        return false;
    }
    if delta == 0 {
        return true;
    }
    if f == Flyout::Volume {
        set_volume(crate::drivers::audio::get_volume() as i32 - delta * STEP);
    } else if f == Flyout::Battery {
        set_brightness(crate::gui::desktop::BRIGHTNESS.load(Ordering::Relaxed) - delta * STEP);
    } else {
        crate::gui::wifi_panel::wheel(delta);
        crate::gui::ui::request_full_repaint();
    }
    true
}

/// A key while one is open (main.rs): Esc closes it; the arrows move the
/// volume. True if it was the flyout's.
pub fn key(code: u16) -> bool {
    let Some(f) = open_now() else { return false };
    if f == Flyout::Network && crate::gui::wifi_panel::key(code) {
        return true;
    }
    match code {
        0x01 => close(),
        // Up and Right louder, Down and Left quieter.
        0xE048 | 0xE04D if f == Flyout::Volume => set_volume(crate::drivers::audio::get_volume() as i32 + STEP),
        0xE050 | 0xE04B if f == Flyout::Volume => set_volume(crate::drivers::audio::get_volume() as i32 - STEP),
        0xE048 | 0xE04D if f == Flyout::Battery => set_brightness(crate::gui::desktop::BRIGHTNESS.load(Ordering::Relaxed) + STEP),
        0xE050 | 0xE04B if f == Flyout::Battery => set_brightness(crate::gui::desktop::BRIGHTNESS.load(Ordering::Relaxed) - STEP),
        _ => return false,
    }
    true
}

pub fn paint() {
    let Some(f) = open_now() else { return };
    let r = Renderer::new(0);
    let p = ACTIVE_THEME.lock().palette;
    let b = rect(f);
    look::panel(b, &p);
    match f {
        Flyout::Volume => paint_volume(&r, b, p),
        Flyout::Network if crate::drivers::net::wifi::present() => crate::gui::wifi_panel::paint(&r, b, p),
        Flyout::Network => paint_network(&r, b, p),
        Flyout::Battery => paint_battery(&r, b, p),
    }
}

/// A slider at `v` of 100: its track is as `volume_parts` and
/// `brightness_track` say, drawn thinner.
fn slider(track: Rect, v: i32, on: Color, p: &crate::gui::gui_toolkit::ColorPalette) {
    look::bar(Rect::new(track.x, track.y + track.h as i32 / 2 - 3, track.w, 6), v * 10, true, on, p);
}

fn paint_battery(r: &Renderer, b: Rect, p: crate::gui::gui_toolkit::ColorPalette) {
    let s = crate::sys::acpi::status();
    let (title, lines) = match &s.battery {
        Some(bat) => {
            let time = bat.minutes.map(|m| format!("{} h {:02} min", m / 60, m % 60));
            let first = match (bat.charging, time) {
                (true, Some(t)) => format!("Charging: full in {}", t),
                (true, None) => String::from("Charging"),
                (false, Some(t)) => format!("{} left", t),
                (false, None) if s.ac == Some(true) => String::from("Plugged in, not charging"),
                (false, None) => String::from("On battery"),
            };
            let health = if bat.design > 0 && bat.full > 0 { format!("Holds {}% of what it did new", (bat.full as u64 * 100 / bat.design as u64).min(100)) } else { String::new() };
            (format!("Battery: {}%", bat.percent), [first, health])
        }
        None => (String::from("Battery"), [String::from("No battery fitted"), String::new()]),
    };
    look::title(&title, b.x + 14, b.y + 14, b.w as i32 - 28, &p);
    if let Some(bat) = &s.battery {
        let bar = Rect::new(b.x + 14, b.y + 36, b.w - 28, 8);
        let colour = if bat.percent <= 10 && !bat.charging { p.warning } else { p.success };
        look::bar(bar, bat.percent as i32 * 10, false, colour, &p);
    }
    for (i, l) in lines.iter().enumerate() {
        r.draw_text(&r.fit_text(l, b.w as i32 - 28), b.x + 14, b.y + 54 + i as i32 * 20, p.text_secondary);
    }
    let track = brightness_track(b);
    let v = crate::gui::desktop::BRIGHTNESS.load(Ordering::Relaxed).clamp(0, 100);
    r.draw_text("Brightness", b.x + 14, track.y + 2, p.text_primary);
    slider(track, v, p.accent, &p);
    r.draw_text(&format!("{}", v), track.x + track.w as i32 + 14, track.y + 2, p.text_primary);
    if crate::arch::cpupower::takes_hints() {
        for (b, m) in power_buttons(b).into_iter().zip(MODES) {
            look::button(b, m.name(), Kind::main(m == mode()), &p);
        }
    }
}

fn paint_volume(r: &Renderer, b: Rect, p: crate::gui::gui_toolkit::ColorPalette) {
    use crate::drivers::audio;
    look::title("Volume", b.x + 14, b.y + 14, b.w as i32 - 28, &p);
    // What it plays on now (or that there's nothing to play on).
    let on: Vec<String> = audio::outputs().into_iter().filter(|o| o.1).map(|o| o.0).collect();
    let device = if let Some(name) = crate::drivers::usb::bt::playing_on() {
        format!("Bluetooth: {}", name)
    } else if !audio::present() {
        String::from("No sound device found")
    } else if on.is_empty() {
        String::from("HD Audio: no output on")
    } else {
        format!("HD Audio: {}", on.join(", "))
    };
    let device = device.as_str();
    r.draw_text(&r.fit_text(device, b.w as i32 - 28), b.x + 14, b.y + 34, p.text_secondary);

    let (mute, track) = volume_parts(b);
    let muted = audio::muted();
    look::button(mute, if muted { "Muted" } else { "Mute" }, Kind::main(muted), &p);

    let v = audio::get_volume() as i32;
    slider(track, v, if muted { p.text_disabled } else { p.accent }, &p);
    let value = if muted { String::from("-") } else { format!("{}", v) };
    r.draw_text(&value, track.x + track.w as i32 + 14, track.y + 2, p.text_primary);

    // The output (Automatic: headphones when plugged in, else the rest),
    // and the test tone.
    if audio::present() {
        let (output, test) = output_parts(b);
        r.draw_text("Output", b.x + 14, output.y + 9, p.text_secondary);
        let ink = look::button_box(output, Kind::Plain, look::hovered(output), &p);
        r.draw_text(&r.fit_text(audio::output_choice_name().as_ref(), output.w as i32 - 32), output.x + 8, output.y + 9, ink);
        look::icon("M10 7l5 5l-5 5", output.x + output.w as i32 - 13, output.y + output.h as i32 / 2, 16, ink);
        look::button(test, "Test", Kind::Plain, &p);
    }
}

fn paint_network(r: &Renderer, b: Rect, p: crate::gui::gui_toolkit::ColorPalette) {
    look::title("Network", b.x + 14, b.y + 14, b.w as i32 - 28, &p);
    let mut lines: Vec<(String, Color)> = Vec::new();
    if crate::net::network::is_ready() {
        lines.push((String::from("Wired: connected"), p.success));
        if let Some(cfg) = crate::net::network::NETWORK_CONFIG.try_lock() {
            lines.push((format!("Address {}/{} ({})", cfg.ip.address(), cfg.ip.prefix_len(), cfg.source.name()), p.text_primary));
            if let Some(gw) = cfg.gateway {
                lines.push((format!("Gateway {}", gw), p.text_secondary));
            }
            if !cfg.dns.is_empty() {
                let dns: Vec<String> = cfg.dns.iter().map(|d| format!("{}", d)).collect();
                lines.push((format!("DNS {}", dns.join(", ")), p.text_secondary));
            }
        }
        for l in crate::net::network::nic_status() {
            lines.push((String::from(l.trim()), p.text_secondary));
        }
    } else {
        lines.push((String::from("Wired: not connected"), p.warning));
    }
    lines.push((String::from("Wi-Fi: no card VEILOS can use"), p.text_secondary));
    let room = b.w as i32 - 28;
    let max_lines = ((b.h as i32 - 44 - 26) / 20).max(1) as usize;
    for (i, (text, colour)) in lines.iter().take(max_lines).enumerate() {
        r.draw_text(&r.fit_text(text, room), b.x + 14, b.y + 40 + i as i32 * 20, *colour);
    }
    r.draw_text(&r.fit_text("Change it in Settings (Network)", room), b.x + 14, b.y + b.h as i32 - 22, p.text_secondary);
}
