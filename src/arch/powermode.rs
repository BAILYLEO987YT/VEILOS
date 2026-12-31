// =============================================================================
// VEILOS: power modes — how eager the processor is to speed up
// =============================================================================
//
// An Intel processor with hardware P-states picks its own speed; what it goes
// by is a hint for each CPU (the energy preference: 0 fast at any cost, 255
// sparing) and the highest speed it may take (arch/cpupower.rs). Here is which
// hint: by the mode the user chose, whether the PC runs on its battery, and
// whether the CPU runs work that can be gentle.
//
// Gentle work is a program's thread that says so (Windows' power throttling,
// "EcoQoS") or that runs well below normal priority (nt/priority.rs): how a
// browser marks its background tabs, and a program its updater.
//
//                front  gentle   highest speed
//   Performance   0x00   0x80    the turbo's
//   Balanced      0x80   0xFF    gentle work: without the turbo
//     on battery  0xC0   0xFF    the same
//   Efficient     0xC0   0xFF    without the turbo
//
// The numbers are those Linux calls performance, balance_performance (what
// VEILOS always gave before), balance_power and power. Kept in
// /etc/power.cfg; anyone may change it, as Windows lets every user.

use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const CFG: &str = "/etc/power.cfg";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Efficient = 0,
    Balanced = 1,
    Performance = 2,
}

pub const MODES: [Mode; 3] = [Mode::Efficient, Mode::Balanced, Mode::Performance];

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Efficient => "Efficient",
            Mode::Balanced => "Balanced",
            Mode::Performance => "Performance",
        }
    }

    pub fn named(name: &str) -> Option<Mode> {
        MODES.into_iter().find(|m| m.name().eq_ignore_ascii_case(name))
    }
}

static MODE: AtomicU8 = AtomicU8::new(Mode::Balanced as u8);
static ON_BATTERY: AtomicBool = AtomicBool::new(false);

pub fn mode() -> Mode {
    MODES[MODE.load(Ordering::Relaxed).min(2) as usize]
}

/// What a CPU is told: the energy preference, and whether it may go over its
/// lasting speed (the turbo). From the scheduler: takes no lock.
pub fn hint(gentle: bool) -> (u8, bool) {
    match (mode(), gentle) {
        (Mode::Performance, false) => (0x00, true),
        (Mode::Performance, true) => (0x80, true),
        (Mode::Balanced, false) => (if ON_BATTERY.load(Ordering::Relaxed) { 0xC0 } else { 0x80 }, true),
        (Mode::Efficient, false) => (0xC0, false),
        (_, true) => (0xFF, false),
    }
}

/// The charger came or went (sys/cooling.rs asks every 2 s). Each CPU takes
/// it up at its next `cpupower::sample`, within half a second.
pub fn on_battery(yes: bool) {
    if ON_BATTERY.swap(yes, Ordering::Relaxed) != yes {
        crate::serial_println!("[POWER] {}, {}", if yes { "on battery" } else { "plugged in" }, mode().name());
    }
}

/// After the disks mount: the mode kept.
pub fn load() {
    let kept = crate::fs::vfs::VFS.read_file(CFG).ok().and_then(|b| String::from_utf8(b).ok());
    let mut lines = kept.as_deref().unwrap_or("").lines();
    if lines.next() == Some("VPW1") {
        if let Some(m) = lines.filter_map(|l| l.strip_prefix("mode=")).find_map(Mode::named) {
            MODE.store(m as u8, Ordering::Relaxed);
        }
    }
    crate::serial_println!("[POWER] mode {}", mode().name());
}

/// Choose a mode, and keep it.
pub fn set(m: Mode) -> Result<(), &'static str> {
    MODE.store(m as u8, Ordering::Relaxed);
    crate::serial_println!("[POWER] mode {}", m.name());
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    crate::fs::vfs::VFS
        .write_file(CFG, format!("VPW1\nmode={}\n", m.name()).as_bytes())
        .map_err(|_| "the power mode changed, but couldn't be kept (/etc can't be written)")
}

/// What it means here, for Settings.
pub fn describe() -> &'static str {
    if !super::cpupower::takes_hints() {
        return "This processor's speed is left to its firmware, so this changes nothing here.";
    }
    match (mode(), ON_BATTERY.load(Ordering::Relaxed)) {
        (Mode::Efficient, _) => "Cooler and quieter, and longer on battery. Heavy work takes longer.",
        (Mode::Balanced, false) => "Fast when you need it. Background work is kept slow and cool.",
        (Mode::Balanced, true) => "On battery: slower to speed up. Background work is kept slow and cool.",
        (Mode::Performance, _) => "As fast as it can, with more heat and less time on battery.",
    }
}
