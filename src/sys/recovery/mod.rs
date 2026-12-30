//! Safe mode and recovery: a way back when a driver, a theme, a setting, a
//! script or a new build stops VEILOS reaching a usable desktop.
//!
//! **Counting.** `started` runs as soon as the VEILOS volume is `/`, before
//! anything else is read from it, and notes in /etc/boot.state (state.rs)
//! that a start is under way. The GUI loop (`tick`) moves the note on: the
//! sign-in screen is up; someone signed in; the desktop stayed up STABLE_MS
//! (a good start, which clears the counts). The next start reads how far the
//! last one got. LIMIT failures in a row bring up the recovery screen.
//!
//! | The last start ended...                          | Counts |
//! |--------------------------------------------------|--------|
//! | before the sign-in screen (crash, hang, reset)   | yes    |
//! | at the sign-in screen, power cut or reset        | no     |
//! | at the sign-in screen, with a crash report       | yes    |
//! | after signing in, before the desktop settled     | yes    |
//! | by Restart, Shut down or the power button        | no     |
//!
//! What can't be counted: a start that dies before a VEILOS volume is
//! mounted (memory, CPUs, PCI, the disk and USB drivers). Nothing the user
//! can change has been read by then, and there is nowhere to write.
//!
//! **Recovery** (screen.rs) also comes up when F8 is pressed while VEILOS
//! starts, at any time from the first interrupt to the sign-in screen.
//! Pressed too late to show it at once (a USB keyboard says nothing until
//! its controller is set up, just before `started`), it restarts the PC into
//! it. It draws on the firmware's framebuffer with the kernel's
//! own font and needs no display driver, font, script or theme. Starting
//! (normally or in safe mode) needs no sign-in; whatever changes the system
//! needs an `Admin` (repair.rs), which only an administrator signing in
//! there makes.
//!
//! **Safe mode** is for one start and changes nothing on the disk: the
//! firmware's framebuffer, no display, sound or (unless chosen) network
//! driver, no Windows kernel drivers, no firmware ACPI code (a laptop's
//! battery and lid), the shell, settings panel and themes
//! built into the kernel in place of /config.vsh, /SHELL.VSH, /ICONS.VSH,
//! /SETTINGS.VSH and /THEMES, no user scripts or looks, nothing launched at sign-in, no
//! mesh. Accounts, roles, file ownership and saved keys work as ever.
//!
//! **For the updater** (a new build that doesn't start): `builds()` says how
//! often in a row this build and the one before it failed, and how far each
//! ever got. `Boots::never_started` is the question to ask. It covers what
//! the counting covers: a build that dies before the volume is mounted
//! leaves no trace here.
//!
//! **Online updates** (sys/update) therefore have the boot loader fall back:
//! it takes the new build's one try away before starting it. Whether that
//! try went well is decided here alone: a good start is what confirms the
//! update (`tick`), and ending on purpose at the sign-in screen or later
//! gives it another try (`closing`), as does stopping at the recovery screen. While a build is on trial its failures
//! don't bring up the recovery screen, since the next start goes back; and
//! the build it goes back to isn't charged with them (`started`).

mod repair;
mod screen;
mod state;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use spin::Mutex;

use crate::hal::DeviceClass;
use state::{Build, Next, Phase, Reached, Record};

pub use repair::terminal;

/// Failures in a row that bring up the recovery screen.
pub const LIMIT: u32 = 2;
/// The sign-in screen up this long: the start got there.
const SIGNIN_MS: u64 = 5_000;
/// The desktop up this long, and this many passes of the GUI loop: a good
/// start. (Passes too: one long stall isn't a desktop.)
const STABLE_MS: u64 = 20_000;
const STABLE_PASSES: u32 = 100;
/// A shell script with nothing on the screen this long isn't one.
const EMPTY_SHELL_MS: u64 = 3_000;
/// F8's make code (set 1).
const F8: u8 = 0x42;

/// This build's id: the commit it was built from (build.rs). Two builds of
/// one commit are the same build here.
pub const BUILD: &str = env!("VEILOS_COMMIT");

static RECORD: Mutex<Option<Record>> = Mutex::new(None);

// -----| the mode of this start |-----

const NORMAL: u8 = 0;
const SAFE: u8 = 1;
const SAFE_NETWORK: u8 = 2;
static MODE: AtomicU8 = AtomicU8::new(NORMAL);

/// Is this start in safe mode?
pub fn safe_mode() -> bool {
    MODE.load(Ordering::Relaxed) != NORMAL
}

/// In safe mode, the file a script or the shell gets instead of the one on
/// the disk.
pub fn builtin_file(path: &str) -> Option<String> {
    if !safe_mode() {
        return None;
    }
    repair::shipped(path).and_then(|b| core::str::from_utf8(b).ok()).map(String::from)
}

/// Why `driver` isn't to run a `class` device this time (hal::bind_one asks
/// before every probe). None: it may, and is noted as what VEILOS is doing.
pub fn refuse_driver(driver: &str, class: DeviceClass) -> Option<String> {
    let mode = MODE.load(Ordering::Relaxed);
    let off = match class {
        DeviceClass::Display | DeviceClass::Multimedia => mode != NORMAL,
        DeviceClass::Network => mode == SAFE,
        _ => false,
    };
    if off {
        return Some(String::from("not used in safe mode"));
    }
    if repair::is_off(repair::Kind::Veilos, driver) {
        return Some(String::from("turned off in recovery"));
    }
    step(&format!("driver {}", driver));
    None
}

/// As refuse_driver, for the touchpad's own driver: without it, it's a PS/2
/// mouse.
pub fn refuse_touchpad() -> Option<String> {
    if safe_mode() {
        return Some(String::from("not used in safe mode"));
    }
    if repair::is_off(repair::Kind::Veilos, "touchpad") {
        return Some(String::from("turned off in recovery"));
    }
    None
}

/// As refuse_driver, for the Windows kernel driver at `path` (ntos::image).
pub fn refuse_windows_driver(path: &str) -> Option<String> {
    let name = repair::windows_name(path);
    if safe_mode() {
        return Some(String::from("Windows drivers aren't loaded in safe mode"));
    }
    if repair::is_off(repair::Kind::Windows, &name) {
        return Some(format!("{} is turned off (RECOVERY DRIVER {} ON turns it on again)", name, name));
    }
    note_step(&format!("Windows driver {}", name), true);
    None
}

// -----| the start |-----

/// Keys count from the first interrupt until the sign-in screen is up.
static LISTENING: AtomicBool = AtomicBool::new(true);
static F8_SEEN: AtomicBool = AtomicBool::new(false);

/// Every scancode, PS/2 and USB (task::keyboard, from the interrupt).
pub fn note_key(scancode: u8) {
    if scancode == F8 && LISTENING.load(Ordering::Relaxed) {
        F8_SEEN.store(true, Ordering::Relaxed);
    }
}

/// A key that arrived before the keyboard's interrupt was set up waits in
/// the 8042, which raises no new interrupt until it is read.
fn waiting_key() {
    use x86_64::instructions::port::Port;
    x86_64::instructions::interrupts::without_interrupts(|| {
        // SAFETY: the 8042's status and data ports, read only.
        let status = unsafe { Port::<u8>::new(0x64).read() };
        // 0xFF: no 8042. Bit 0: a byte waits; bit 5: from the mouse.
        if status != 0xFF && status & 0x21 == 0x01 {
            note_key(unsafe { Port::<u8>::new(0x60).read() });
        }
    });
}

/// The start is recorded, and step() writes each step (the last start
/// failed: say exactly where, if this one does too).
static TRACING: AtomicBool = AtomicBool::new(false);
/// The step on the disk is one written for itself (a Windows driver's), so
/// the next must be too, or a later hang would be put down to it.
static STEP_STALE: AtomicBool = AtomicBool::new(false);

/// From main.rs, once the VEILOS volume is `/` and before anything else is
/// read from it. Counts the start; shows the recovery screen if it should
/// (and returns when a way of starting is chosen there).
pub fn started() {
    waiting_key();
    let key = F8_SEEN.load(Ordering::Relaxed);

    let mut r = Record::load().unwrap_or_else(|| Record::new(BUILD));
    // Only looked for if the last start may have failed: a good one costs
    // nothing here.
    let crash = if matches!(r.phase, Phase::None | Phase::Good | Phase::Closed) { None } else { repair::last_crash() };
    // What it was doing first: a crash report names the place in the
    // kernel, not the driver it was running.
    let what = || {
        let end = crash.as_ref().map_or("stopped with no report", |c| c.what.as_str());
        if r.step.is_empty() { format!("early in the start: {}", end) } else { format!("{}: {}", r.step, end) }
    };
    let (failed, what) = match r.phase {
        Phase::Starting | Phase::Desktop | Phase::SafeStarting => (true, what()),
        Phase::SignIn | Phase::Safe if crash.is_some() => (true, what()),
        _ => (false, String::new()),
    };
    let last = r.phase;
    if failed {
        r.note_failure(&what);
        r.build.failed += 1;
        match last {
            Phase::Starting => r.starts += 1,
            Phase::Desktop | Phase::SignIn => r.desktops += 1,
            // Safe mode's own failures don't add to the normal start's.
            _ => {}
        }
    }
    // Another build than last time: its own counts, the last one's kept.
    // Going back to the build before gets its counts back.
    if r.build.id != BUILD {
        let back = r.before.take().filter(|b| b.id == BUILD).unwrap_or_else(|| Build::new(BUILD));
        let was = core::mem::replace(&mut r.build, back);
        r.before = (!was.id.is_empty()).then_some(was);
    }

    // The failures were a new build's, and the update has been taken back.
    if crate::sys::update::went_back() {
        r.starts = 0;
        r.desktops = 0;
    }

    let next = core::mem::replace(&mut r.next, Next::Normal);
    let key = key || next == Next::Recovery;
    let safe_failed = last == Phase::SafeStarting && !crate::sys::update::went_back();
    let trial = crate::sys::update::on_trial();
    let limit = !trial && (r.starts >= LIMIT || r.desktops >= LIMIT);
    crate::serial_println!("[RECOVERY] build {}: the last start ended at {:?}{}; failures in a row: {} starting, {} after sign-in",
        BUILD, last, if failed { " (failed)" } else { "" }, r.starts, r.desktops);

    let t = crate::vsh::shell::wall_clock();
    r.at = format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second);
    r.step.clear();
    TRACING.store(failed || r.starts > 0 || r.desktops > 0, Ordering::Relaxed);

    let mode = if key || limit || safe_failed {
        let why = if key {
            screen::Why::Key
        } else if limit {
            screen::Why::Failed(r.starts.max(r.desktops))
        } else {
            screen::Why::SafeFailed
        };
        // Turned off at the recovery screen isn't a failed start. One more
        // failure from here brings it back.
        r.phase = Phase::Closed;
        r.starts = r.starts.min(LIMIT - 1);
        r.desktops = r.desktops.min(LIMIT - 1);
        r.save();
        crate::serial_println!("[RECOVERY] recovery screen: {:?}", why);
        // Nor is it a new build's one try: that is used again from here.
        crate::sys::update::keep_try(true);
        let mode = screen::run(why, &r).unwrap_or_else(|| {
            crate::serial_println!("[RECOVERY] no framebuffer to show it on: starting in safe mode");
            SAFE
        });
        F8_SEEN.store(false, Ordering::Relaxed);
        crate::sys::update::keep_try(false);
        mode
    } else if next == Next::Safe {
        SAFE
    } else {
        NORMAL
    };
    MODE.store(mode, Ordering::Relaxed);
    if mode != NORMAL {
        crate::serial_println!("[RECOVERY] starting in safe mode{}", if mode == SAFE_NETWORK { " with networking" } else { "" });
    }
    r.phase = if mode == NORMAL { Phase::Starting } else { Phase::SafeStarting };
    if !r.save() {
        crate::serial_println!("[RECOVERY] {} can't be written: failed starts won't be counted", state::FILE);
    }
    *RECORD.lock() = Some(r);
}

/// What VEILOS is starting now, for the next start to say if this is as far
/// as it gets.
pub fn step(what: &str) {
    late_key();
    note_step(what, false);
}

/// F8 pressed since `started` looked: restart into the recovery screen.
/// Showing it here instead would be too late for it to keep its word: a
/// network driver may be running already. No one is at the desktop yet (an
/// automatic sign-in may have happened, but none of its scripts has run).
fn late_key() {
    if !LISTENING.load(Ordering::Relaxed) || !F8_SEEN.load(Ordering::Relaxed) {
        return;
    }
    let mut g = RECORD.lock();
    // The disk's and USB's drivers start (and call `step`) before `started`:
    // the key is left for it.
    let Some(r) = g.as_mut() else { return };
    F8_SEEN.store(false, Ordering::Relaxed);
    if crate::fs::block::root_on_ram_disk() {
        crate::serial_println!("[RECOVERY] F8, but nothing is kept over a restart here (RAM disk): press it earlier");
        return;
    }
    r.phase = Phase::Closed;
    r.next = Next::Recovery;
    if r.save() {
        crate::serial_println!("[RECOVERY] F8: restarting into the recovery screen");
        crate::sys::update::keep_try(true);
        close_disks();
        crate::sys::power::reset(crate::sys::power::Method::Any);
    }
}

/// Before a restart or power-off from here: everything on the disks, and the
/// volumes marked closed. Not shell::save_for_power_off: the accounts and the
/// rest it saves may not have been loaded yet, and would be saved empty.
fn close_disks() {
    crate::fs::block::flush_all();
    crate::fs::vfs::VFS.settle_all();
}

fn note_step(what: &str, always: bool) {
    let mut g = RECORD.lock();
    let Some(r) = g.as_mut() else { return };
    if !matches!(r.phase, Phase::Starting | Phase::SafeStarting) {
        return;
    }
    r.step = String::from(what);
    if always || TRACING.load(Ordering::Relaxed) || STEP_STALE.load(Ordering::Relaxed) {
        r.save();
        STEP_STALE.store(always, Ordering::Relaxed);
    }
}

fn set_phase(phase: Phase, change: impl FnOnce(&mut Record)) {
    let mut g = RECORD.lock();
    let Some(r) = g.as_mut() else { return };
    r.phase = phase;
    change(r);
    r.save();
}

// -----| the sign-in screen and the desktop |-----

/// Where `tick` is.
const BOOTING: u8 = 0;
const AT_SIGNIN: u8 = 1;
const ON_DESKTOP: u8 = 2;
const SETTLED: u8 = 3;
static STAGE: AtomicU8 = AtomicU8::new(BOOTING);
/// When this stage began (u64::MAX: not yet), and the passes since.
static SINCE: AtomicU64 = AtomicU64::new(u64::MAX);
static PASSES: AtomicU32 = AtomicU32::new(0);
/// Since when the shell has had nothing on the screen (u64::MAX: it has).
static EMPTY_SINCE: AtomicU64 = AtomicU64::new(u64::MAX);

/// Every pass of the GUI loop, before a user's script or /config.vsh runs.
pub fn tick(ms: u64) {
    use crate::gui::desktop::{DesktopPhase, DESKTOP_PHASE};
    if LISTENING.load(Ordering::Relaxed) {
        late_key();
        LISTENING.store(false, Ordering::Relaxed);
    }
    let login = DESKTOP_PHASE.load(Ordering::Acquire) == DesktopPhase::Login as u8;
    if !login {
        empty_shell(ms);
    }
    let stage = STAGE.load(Ordering::Relaxed);
    if stage == SETTLED {
        return;
    }
    let enter = |stage: u8| {
        STAGE.store(stage, Ordering::Relaxed);
        SINCE.store(ms, Ordering::Relaxed);
        PASSES.store(0, Ordering::Relaxed);
    };
    if SINCE.load(Ordering::Relaxed) == u64::MAX {
        SINCE.store(ms, Ordering::Relaxed);
    }
    let passes = PASSES.fetch_add(1, Ordering::Relaxed);
    let up = ms.saturating_sub(SINCE.load(Ordering::Relaxed));
    if safe_mode() {
        // Reaching either is enough, and clears nothing: the normal start is
        // no better for it.
        if !login || up >= SIGNIN_MS {
            set_phase(Phase::Safe, |_| {});
            enter(SETTLED);
        }
        return;
    }
    let got_to_signin = |r: &mut Record| {
        r.starts = 0;
        r.build.reached = r.build.reached.max(Reached::SignIn);
    };
    match stage {
        BOOTING | AT_SIGNIN if !login => {
            set_phase(Phase::Desktop, |r| {
                got_to_signin(r);
                r.step = String::from("the desktop, after signing in");
            });
            enter(ON_DESKTOP);
        }
        BOOTING if up >= SIGNIN_MS => {
            set_phase(Phase::SignIn, got_to_signin);
            enter(AT_SIGNIN);
        }
        // Signed out again before it settled.
        ON_DESKTOP if login => {
            set_phase(Phase::SignIn, |_| {});
            enter(AT_SIGNIN);
        }
        ON_DESKTOP if up >= STABLE_MS && passes >= STABLE_PASSES => {
            set_phase(Phase::Good, |r| {
                r.starts = 0;
                r.desktops = 0;
                r.build.failed = 0;
                r.build.reached = Reached::Desktop;
            });
            enter(SETTLED);
            crate::sys::update::proved();
            crate::serial_println!("[RECOVERY] a good start: the desktop has been up {} s", STABLE_MS / 1000);
        }
        _ => {}
    }
}

/// A shell that runs with no elements (its theme missing or broken, say)
/// hides the built-in panel and shows nothing instead: no taskbar and no
/// menu. The panel comes back.
fn empty_shell(ms: u64) {
    if crate::vsh::shell::has_elements() != Some(false) {
        EMPTY_SINCE.store(u64::MAX, Ordering::Relaxed);
        return;
    }
    let since = EMPTY_SINCE.load(Ordering::Relaxed);
    if since == u64::MAX {
        EMPTY_SINCE.store(ms, Ordering::Relaxed);
    } else if ms.saturating_sub(since) >= EMPTY_SHELL_MS {
        EMPTY_SINCE.store(u64::MAX, Ordering::Relaxed);
        crate::serial_println!("[RECOVERY] the shell script shows nothing: the built-in panel is back");
        crate::vsh::shell::stop();
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "Shell",
            "The shell script shows nothing, so the built-in panel is used. Press F8 while VEILOS starts to put the default files back",
        );
    }
}

/// Safe mode's /config.vsh (apps::load_config_vsh): the built-in shell.
pub fn start_safe_shell() {
    crate::vsh::shell::request_start(crate::vsh::shell::DEFAULT_PATH);
    crate::vsh::shell::mark_system_shell();
}

/// The mark on every screen in safe mode, drawn last (gui::login and
/// desktop::paint_desktop).
pub fn paint_marker() {
    if !safe_mode() {
        return;
    }
    use crate::gfx::graphics::Color;
    use crate::gui::gui_toolkit::{Rect, Renderer};
    let r = Renderer::new(0);
    let text = if MODE.load(Ordering::Relaxed) == SAFE_NETWORK { "Safe mode with networking" } else { "Safe mode" };
    let (x, w, _) = crate::gui::desktop::main_display();
    let wide = r.text_width(text) + 28;
    let left = x + (w as i32 - wide) / 2;
    r.fill_rect(Rect::new(left, 0, wide as u32, 26), Color { r: 240, g: 180, b: 40 });
    r.draw_text(text, left + 14, 9, Color { r: 20, g: 16, b: 0 });
}

// -----| ending |-----

/// Restart in safe mode was chosen, and programs are being asked.
static SAFE_NEXT: AtomicBool = AtomicBool::new(false);

/// The restart about to be asked for is into safe mode (`on`), or was
/// cancelled.
pub fn safe_next(on: bool) {
    SAFE_NEXT.store(on, Ordering::Release);
}

/// Restarting or powering off on purpose (shell::save_for_power_off, before
/// the disks are flushed): not a failed start.
pub fn closing() {
    let safe = SAFE_NEXT.swap(false, Ordering::AcqRel);
    let mut g = RECORD.lock();
    let Some(r) = g.as_mut() else { return };
    let open = matches!(r.phase, Phase::Starting | Phase::SafeStarting | Phase::SignIn | Phase::Desktop);
    let got_there = matches!(r.phase, Phase::SignIn | Phase::Desktop | Phase::Safe);
    if open {
        r.phase = Phase::Closed;
        // Sleep comes through here too: the desktop is counted again after.
        if STAGE.load(Ordering::Relaxed) == ON_DESKTOP {
            SINCE.store(crate::arch::interrupts::TICKS.load(Ordering::Relaxed), Ordering::Relaxed);
        }
    }
    if open || safe {
        r.next = if safe { Next::Safe } else { Next::Normal };
        r.save();
    }
    drop(g);
    if got_there {
        crate::sys::update::keep_try(true);
    }
}

/// F8 was pressed: whoever starts VEILOS wants the recovery screen.
pub fn wanted() -> bool {
    waiting_key();
    F8_SEEN.load(Ordering::Relaxed)
}

/// Has the GUI loop begun (the sign-in screen, or the desktop)?
pub fn gui_up() -> bool {
    !LISTENING.load(Ordering::Relaxed)
}

// -----| for the updater (online updates) |-----

/// How the starts of one build went.
#[derive(Clone, Debug)]
pub struct Boots {
    /// The build (`BUILD` of that kernel).
    pub build: String,
    /// Starts of it that failed since its last good one, not counting this
    /// start.
    pub failed: u32,
    /// It has ever reached the sign-in screen, and a desktop that stayed up.
    pub reached_signin: bool,
    pub reached_desktop: bool,
}

impl Boots {
    fn of(b: &Build) -> Boots {
        Boots {
            build: b.id.clone(),
            failed: b.failed,
            reached_signin: b.reached >= Reached::SignIn,
            reached_desktop: b.reached >= Reached::Desktop,
        }
    }

    /// It failed LIMIT times or more and never once got to the sign-in
    /// screen: a build to go back from.
    pub fn never_started(&self) -> bool {
        !self.reached_signin && self.failed >= LIMIT
    }
}

/// This build's starts, and those of the build that ran before it (None
/// before the first update). Any time after `started`.
pub fn builds() -> Option<(Boots, Option<Boots>)> {
    RECORD.lock().as_ref().map(|r| (Boots::of(&r.build), r.before.as_ref().map(Boots::of)))
}

/// For RECOVERY in a terminal.
fn status() -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!("  This start: {}", match MODE.load(Ordering::Relaxed) {
        SAFE => "safe mode",
        SAFE_NETWORK => "safe mode with networking",
        _ => "normal",
    }));
    if let Some((now, before)) = builds() {
        let line = |b: &Boots| format!("{}, {} ({} failed in a row)", b.build,
            if b.reached_desktop { "has worked" } else if b.reached_signin { "got to sign-in" } else { "never started" }, b.failed);
        out.push(format!("  This build: {}", line(&now)));
        if let Some(b) = before {
            out.push(format!("  The one before: {}", line(&b)));
        }
    }
    let failures = RECORD.lock().as_ref().map(|r| r.failures.clone()).unwrap_or_default();
    out.push(String::from(if failures.is_empty() { "  No failed starts recorded." } else { "  The last failed starts (clock chip's time):" }));
    for f in failures {
        out.push(format!("    {}  build {}", f.when, f.build));
        out.push(format!("      {}", f.what));
    }
    out
}
