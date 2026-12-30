// =============================================================================
// VEILOS: the screen off, and sleep, when nobody uses the PC
// =============================================================================
//
// From the desktop's loop (CPU 0), `tick`:
//
//   the screen   goes off after some minutes without a key or the mouse, and
//                comes back at the next. That key or click does nothing else.
//   sleep        after some more, if nothing is going on either: no sound, no
//                copying, no processor busy, no work of the mesh's
//                (`mesh_sleep::look`)
//   the lid      sleeps at once, locks, or does nothing
//
// each on battery and on mains (rules.rs, /etc/sleep.cfg; one for the PC, as
// the power mode is). What a program asked to keep up (sys/awake.rs) holds
// off both timers, not the lid.
//
// Off, the screen is black, its light is off where VEILOS drives it
// (gfx/backlight.rs), and nothing is drawn. A monitor on a cable gets a black
// picture: it isn't told to turn itself off.
//
// Sleep from here, and from Start, locks first: whoever wakes the PC finds
// the lock screen, and nothing of the desktop is seen before it.
//
// A PC with several graphics cards never sleeps by itself: only the first is
// started again on waking (sys/wakevga.rs).

pub mod rules;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use spin::Mutex;

pub use rules::{Lid, Plan, Source, LIDS};
use crate::gui::desktop::{notify, NotifCategory};
use crate::net::mesh_sleep;
use crate::security::users;

const CFG: &str = "/etc/sleep.cfg";
const LOOK_MS: u64 = 500;
/// Keys and clicks for this long after the one that brought the screen back
/// go with it: a key's second byte may come a pass later.
const SWALLOW_MS: u64 = 150;
/// Awake with its lid still closed and nobody at it, it sleeps again.
const LID_AGAIN_MS: u64 = 30_000;
/// It couldn't sleep: tried again after this.
const FAILED_MS: u64 = 600_000;
/// It woke this soon with nobody there (a mouse that jitters): after
/// BOUNCES_MAX in a row it stays up until someone unlocks it.
const BOUNCE_S: u64 = 20;
const BOUNCES_MAX: u32 = 2;

static SETTINGS: Mutex<rules::Settings> = Mutex::new([rules::Chosen { screen: None, sleep: None, lid: None }; 2]);
/// The screen is off since then (TICKS); 0: it's on.
static OFF_SINCE: AtomicU64 = AtomicU64::new(0);
/// The black picture is being put up: the one thing drawn meanwhile.
static BLACKING: AtomicBool = AtomicBool::new(false);
static SWALLOW_UNTIL: AtomicU64 = AtomicU64::new(0);
/// The settings changed, or the charger came or went: counts as input.
static CHANGED: AtomicU64 = AtomicU64::new(0);
/// The lid closed: when to sleep for it (0: not).
static LID_AT: AtomicU64 = AtomicU64::new(0);
/// The last input when it last woke with the lid closed (0: it hasn't).
static LID_WOKE: AtomicU64 = AtomicU64::new(0);
static FAILED_AT: AtomicU64 = AtomicU64::new(0);
static BOUNCES: AtomicU32 = AtomicU32::new(0);

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

// -----| The settings |-----

/// After the disks mount: what was chosen.
pub fn load() {
    if let Some(text) = crate::fs::vfs::VFS.read_file(CFG).ok().and_then(|b| String::from_utf8(b).ok()) {
        *SETTINGS.lock() = rules::read(&text);
    }
}

/// Does it have a battery or a lid?
pub fn laptop() -> bool {
    let s = crate::sys::acpi::status();
    s.has_battery || s.lid_open.is_some()
}

pub fn has_lid() -> bool {
    crate::sys::acpi::status().lid_open.is_some()
}

fn source() -> Source {
    if crate::sys::acpi::status().ac == Some(false) { Source::Battery } else { Source::Mains }
}

pub fn plan(source: Source) -> Plan {
    let mut start = rules::start(source, laptop());
    if cfg!(feature = "autorun") {
        // A program being tested, with nobody there.
        (start.screen, start.sleep) = (0, 0);
    }
    SETTINGS.lock()[source as usize].plan(start)
}

/// Change one source's settings, and keep them.
pub fn set(source: Source, f: impl FnOnce(&mut rules::Chosen)) -> Result<(), &'static str> {
    let text = {
        let mut s = SETTINGS.lock();
        f(&mut s[source as usize]);
        rules::write(&s)
    };
    CHANGED.store(now(), Ordering::Relaxed);
    FAILED_AT.store(0, Ordering::Relaxed);
    BOUNCES.store(0, Ordering::Relaxed);
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    crate::fs::vfs::VFS.write_file(CFG, text.as_bytes()).map_err(|_| "changed, but it couldn't be kept (/etc can't be written)")
}

/// Settings' − and +: the next time offered below or above the one now.
pub fn step(source: Source, screen: bool, by: i64) -> Result<(), &'static str> {
    let now = plan(source);
    let to = rules::next(if screen { now.screen } else { now.sleep }, by);
    set(source, |c| *(if screen { &mut c.screen } else { &mut c.sleep }) = Some(to))
}

// -----| The screen |-----

/// Is it off? Then nothing is drawn, and input only brings it back. Any CPU,
/// interrupts too.
pub fn screen_off() -> bool {
    OFF_SINCE.load(Ordering::Acquire) != 0
}

/// May this be drawn on the displays, and black? (gui::ui.)
pub fn drawing() -> Option<bool> {
    match (screen_off(), BLACKING.load(Ordering::Acquire)) {
        (false, _) => Some(false),
        (true, true) => Some(true),
        (true, false) => None,
    }
}

/// Is a key or click now only the one that brings the screen back?
pub fn swallows() -> bool {
    screen_off() || now() < SWALLOW_UNTIL.load(Ordering::Acquire)
}

fn turn_screen_off() {
    if screen_off() {
        return;
    }
    OFF_SINCE.store(now().max(1), Ordering::Release);
    BLACKING.store(true, Ordering::Release);
    crate::gui::ui::commit_back_buffer();
    BLACKING.store(false, Ordering::Release);
    crate::gfx::backlight::set_off(true);
}

fn turn_screen_on() {
    if OFF_SINCE.load(Ordering::Acquire) == 0 {
        return;
    }
    SWALLOW_UNTIL.store(now() + SWALLOW_MS, Ordering::Release);
    OFF_SINCE.store(0, Ordering::Release);
    crate::gui::login::mark_dirty();
    crate::gui::ui::request_full_repaint();
    crate::gui::damage::all();
    crate::gfx::backlight::set_off(crate::sys::acpi::status().lid_open == Some(false));
}

// -----| Sleep |-----

/// Why it wouldn't sleep by itself now, however long nobody uses it.
fn blocked() -> Option<String> {
    if let Some(why) = crate::sys::sleep::unavailable() {
        return Some(why);
    }
    let cards = crate::hal::bound(crate::hal::DeviceClass::Display).len();
    let cards = cards.max(crate::hal::devices().iter().filter(|d| d.class == crate::hal::DeviceClass::Display && d.state != crate::hal::DeviceState::Removed).count());
    if cards > 1 && !laptop() {
        return Some(format!("it has {} graphics cards, and only one would come back after sleep", cards));
    }
    if FAILED_AT.load(Ordering::Relaxed) != 0 {
        return Some(String::from("it couldn't sleep when it last tried"));
    }
    if BOUNCES.load(Ordering::Relaxed) >= BOUNCES_MAX {
        return Some(String::from("it woke at once each time"));
    }
    None
}

/// Something that ends by itself, and mustn't be cut off.
fn unfinished() -> bool {
    crate::gui::session_end::in_progress() || crate::sys::sleeptest::running() || crate::sys::update::summary().1 == "stop"
}

/// Lock, and sleep until something wakes the PC. From the desktop's loop,
/// with no lock held.
fn sleep(why: &str) -> Result<(), String> {
    if let Some(e) = crate::sys::sleep::unavailable() {
        return Err(e);
    }
    crate::serial_println!("[IDLE] {}: going to sleep", why);
    if crate::gui::desktop::DESKTOP_PHASE.load(Ordering::Acquire) == crate::gui::desktop::DesktopPhase::Desktop as u8 {
        crate::gui::desktop::lock_desktop();
    }
    // Black before it sleeps, so nothing of the desktop is there on waking.
    turn_screen_off();
    let r = crate::sys::sleep::suspend().map(|_| ());
    // Waking counts as someone being there; the times start again.
    users::note_input();
    turn_screen_on();
    r
}

/// Start's Sleep.
pub fn sleep_now() {
    if let Err(e) = sleep("asked to") {
        notify(NotifCategory::Warning, "Power", &format!("Can't sleep: {}", e));
    }
}

/// May opening the lid wake the PC from the sleep being entered? Not after
/// it woke with its lid closed: in a bag, something else may be behind that,
/// and it must stay asleep. Its power button wakes it.
pub fn lid_may_wake() -> bool {
    LID_WOKE.load(Ordering::Relaxed) == 0
}

/// The lid just closed.
fn lid_closed() {
    let what = plan(source()).lid;
    crate::serial_println!("[IDLE] lid closed: {}", what.name());
    if what != Lid::Nothing {
        crate::gui::desktop::lock_desktop();
    }
    if what == Lid::Sleep {
        LID_WOKE.store(0, Ordering::Relaxed);
        LID_AT.store(now().max(1), Ordering::Relaxed);
    }
}

/// Sleep for a closed lid, if it's time. It may take several tries: VEILOS
/// may be installing, or something may have woken the PC in its bag.
fn lid_tick(t: u64) {
    let at = LID_AT.load(Ordering::Relaxed);
    if at == 0 {
        return;
    }
    let woke = LID_WOKE.load(Ordering::Relaxed);
    let input = users::LAST_INPUT_MS.load(Ordering::Relaxed);
    if crate::sys::acpi::status().lid_open != Some(false) || (woke != 0 && input > woke) {
        // Open, or used closed, with a keyboard and a monitor of its own.
        LID_AT.store(0, Ordering::Relaxed);
        LID_WOKE.store(0, Ordering::Relaxed);
        return;
    }
    if t < at {
        return;
    }
    LID_AT.store(t + LID_AGAIN_MS, Ordering::Relaxed);
    // Woken for the mesh's work, it does that first.
    if unfinished() || (woke != 0 && crate::net::mesh_kernel::working()) {
        return;
    }
    match sleep("the lid is closed") {
        Ok(()) => {
            LID_WOKE.store(users::LAST_INPUT_MS.load(Ordering::Relaxed).max(1), Ordering::Relaxed);
            LID_AT.store(now() + LID_AGAIN_MS, Ordering::Relaxed);
        }
        Err(e) => crate::serial_println!("[IDLE] can't sleep: {}", e),
    }
}

// -----| The desktop's loop |-----

/// From the desktop's loop, after the keys were read: no lock held.
pub fn tick() {
    static LOOKED: AtomicU64 = AtomicU64::new(0);
    static SOURCE: AtomicU8 = AtomicU8::new(u8::MAX);

    if crate::sys::acpi::take_lid_closed() {
        lid_closed();
    }
    let input = users::LAST_INPUT_MS.load(Ordering::Relaxed).max(CHANGED.load(Ordering::Relaxed));
    let display = crate::sys::awake::display_until();
    let off = OFF_SINCE.load(Ordering::Acquire);
    // (A shutdown that asks about unsaved work, or for heat, is to be seen.)
    if off != 0 && (input.max(display) > off || crate::gui::session_end::in_progress()) {
        crate::serial_println!("[IDLE] the screen is on again");
        turn_screen_on();
    }
    let t = now();
    if t.saturating_sub(LOOKED.load(Ordering::Relaxed)) < LOOK_MS {
        return;
    }
    LOOKED.store(t, Ordering::Relaxed);

    let source = source();
    if SOURCE.swap(source as u8, Ordering::Relaxed) != source as u8 {
        CHANGED.store(t, Ordering::Relaxed);
        return;
    }
    lid_tick(t);
    let t = now();
    if BOUNCES.load(Ordering::Relaxed) != 0 {
        let s = users::SESSION.lock();
        if s.logged_in && !s.locked {
            BOUNCES.store(0, Ordering::Relaxed);
        }
    }
    let failed = FAILED_AT.load(Ordering::Relaxed);
    if failed != 0 && t.saturating_sub(failed) >= FAILED_MS {
        FAILED_AT.store(0, Ordering::Relaxed);
    }

    let plan = plan(source);
    if plan.sleep != 0 {
        mesh_sleep::look();
    }
    let input = users::LAST_INPUT_MS.load(Ordering::Relaxed).max(CHANGED.load(Ordering::Relaxed));
    let (screen, asleep) = rules::due(&plan, t, input, display, crate::sys::awake::system_until(), mesh_sleep::touched());
    let busy = crate::gui::session_end::in_progress();
    if screen && !busy && !screen_off() {
        crate::serial_println!("[IDLE] nobody here for {} s: the screen is off", t.saturating_sub(input) / 1000);
        turn_screen_off();
    }
    if !asleep || unfinished() || blocked().is_some() {
        return;
    }
    match sleep(&format!("nothing to do for {} s", t.saturating_sub(input) / 1000)) {
        Ok(()) if crate::sys::sleep::slept_s() < BOUNCE_S && (crate::hal::wake::unasked() || crate::hal::wake::by_input()) => {
            BOUNCES.fetch_add(1, Ordering::Relaxed);
        }
        Ok(()) => BOUNCES.store(0, Ordering::Relaxed),
        Err(e) => {
            FAILED_AT.store(now().max(1), Ordering::Relaxed);
            notify(NotifCategory::Warning, "Power", &format!("This PC can't sleep: {}", e));
        }
    }
}

// -----| What Settings and SLEEP STATUS say |-----

/// Why it wouldn't sleep now, if something is in the way: a sentence.
pub fn in_the_way() -> Option<String> {
    if let Some(why) = blocked() {
        return Some(format!("This PC won't sleep by itself: {}.", why));
    }
    match &crate::sys::awake::holders()[..] {
        [] => None,
        held => Some(format!("Kept awake now by {}.", held.join(", "))),
    }
}

pub fn report() -> Vec<String> {
    let mut out = Vec::new();
    let here = source();
    let (laptop, lid) = (laptop(), has_lid());
    for (s, name) in [(Source::Battery, "On battery"), (Source::Mains, if laptop { "Plugged in" } else { "Unused" })] {
        if s == Source::Battery && !laptop {
            continue;
        }
        let p = plan(s);
        let lid = if lid { format!(", lid: {}", p.lid.name()) } else { String::new() };
        out.push(format!("  {}: screen off {}, sleep {}{}{}", name, rules::words(p.screen).to_lowercase(), rules::words(p.sleep).to_lowercase(), lid, if s == here { " (now)" } else { "" }));
    }
    let since = |t: u64| now().saturating_sub(t) / 1000;
    out.push(format!("  Last used {} s ago, last busy {} s ago.", since(users::LAST_INPUT_MS.load(Ordering::Relaxed)), since(mesh_sleep::touched())));
    out.extend(in_the_way().map(|w| format!("  {}", w)));
    out
}
