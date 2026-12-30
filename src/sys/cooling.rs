// -----| The heat watch: every temperature, a warning, and turning off |-----
//
// Every 2 s, from the executor on CPU 0: the processor (Intel: cpupower.rs,
// AMD: amdtemp.rs), the NVIDIA graphics cards, and the firmware's thermal
// zones as the "acpi" thread last read them (zones.rs, which also runs the
// fans those ask for). heat.rs judges each.
//
// Near a limit: a notification. Over one that says the PC must stop, three
// readings in a row: the user is told, 10 s later programs are asked to
// finish as in any shutdown, and 15 s after that the PC is turned off
// whatever they answered; unless it has cooled by either. The next start says
// why (OFF_LOG).
//
// Only reads: no fan is set here, and no register of a graphics card written.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

use super::heat::{self, Judge, Limits, Reading, Verdict};
use super::zones::Info;
use crate::gui::desktop::{notify, NotifCategory};

const EVERY_MS: u64 = 2000;
/// From telling the user to shutting down, and from there to turning off
/// though a program holds it up.
const NOTICE_MS: u64 = 10_000;
const GRACE_MS: u64 = 15_000;
/// Why the PC was last turned off for heat, until the next start has said it.
const OFF_LOG: &str = "/var/log/heat-off.log";
const REPORT: &str = "/var/log/temps.txt";

/// Graphics cards slow themselves down in the 90s, and are made to run in
/// the 80s at most.
const CARD: Limits = Limits { warn: Some(95), off: Some(105) };

/// The zones, and how many times they have been read.
static ZONES: Mutex<(Vec<Info>, u64)> = Mutex::new((Vec::new(), 0));
/// This AMD processor's limits, once found.
static AMD_LIMITS: Mutex<Option<Limits>> = Mutex::new(None);

/// From the "acpi" thread: what it just read.
pub fn zones_read(zones: Vec<Info>) {
    let old = without_interrupts(|| {
        let mut z = ZONES.lock();
        z.1 += 1;
        core::mem::replace(&mut z.0, zones)
    });
    drop(old);
}

fn zones() -> (Vec<Info>, u64) {
    without_interrupts(|| ZONES.lock().clone())
}

/// A zone's limits: the firmware's own. A warning at `_HOT`, or 5 degrees
/// before it must be off.
fn zone_limits(z: &Info) -> Limits {
    Limits { warn: z.hot.filter(|h| z.off.is_none_or(|o| *h < o)).or(z.off.map(|o| o - 5)), off: z.off }
}

// -----| Graphics cards |-----

struct Card {
    name: String,
    temp: Result<i32, String>,
}

/// Every graphics card, and its temperature or why there is none.
fn cards() -> Vec<Card> {
    crate::hal::devices()
        .iter()
        .filter(|d| d.class == crate::hal::DeviceClass::Display && d.state != crate::hal::DeviceState::Removed)
        .map(|d| {
            let maker = match d.pci.vendor_id {
                0x10DE => "NVIDIA ",
                0x1002 => "AMD ",
                0x8086 => "Intel ",
                _ => "",
            };
            Card { name: format!("{}graphics {} ({:04x}:{:04x})", maker, d.location(), d.pci.vendor_id, d.pci.device_id), temp: card_temp(&d.pci) }
        })
        .collect()
}

fn card_temp(d: &crate::hal::pci::PciDevice) -> Result<i32, String> {
    use crate::hal::pci::PowerState;
    match d.vendor_id {
        0x10DE => {}
        // Built-in graphics are always 00:02.0; an Arc card is behind a bridge.
        0x8086 if d.bus == 0 => return Err(String::from("in the processor: see above")),
        _ => return Err(String::from("no reading (NVIDIA cards only)")),
    }
    if d.command() == 0xFFFF || d.command() & 2 == 0 || d.power_state().is_some_and(|p| p != PowerState::D0) {
        return Err(String::from("the card is off"));
    }
    let base = d.bar(0).mem_base().ok_or("its registers have no address")?;
    let base = crate::mm::memory::get_phys_mem_offset().as_u64() + base;
    let read = |at: u32| -> Result<u32, String> {
        if at as usize + 4 > d.bar(0).size as usize || !crate::mm::memory::is_mapped(base + at as u64) {
            return Err(String::from("its registers can't be reached"));
        }
        // SAFETY: a register of the card's first BAR, mapped with all
        // physical memory; reading these two changes nothing.
        Ok(unsafe { core::ptr::read_volatile((base + at as u64) as *const u32) })
    };
    let chip = heat::nvidia_chip(read(0)?);
    let at = heat::nvidia_register(chip).ok_or_else(|| format!("no reading (generation {:#x} isn't known)", chip))?;
    let v = read(at)?;
    heat::nvidia(chip, v).ok_or_else(|| format!("its sensor gives nothing (it reads {:#x})", v))
}

// -----| The watch |-----

struct Sensor {
    name: String,
    judge: Judge,
}

/// The executor's task.
pub async fn watch_task() {
    crate::arch::cpupower::start_watch();
    let amd = crate::arch::amdtemp::find();
    if let Some(a) = &amd {
        *AMD_LIMITS.lock() = Some(a.limits);
        crate::serial_println!("[HEAT] AMD processor: {:?} C, {:?}", a.read(), a.limits);
    }
    for c in cards() {
        crate::serial_println!("[HEAT] {}: {:?}", c.name, c.temp);
    }
    say_why_it_was_off();

    let mut sensors: Vec<Sensor> = Vec::new();
    let mut zones_seen = 0;
    let mut turning_off: Option<Off> = None;
    loop {
        crate::arch::interrupts::SleepFuture::new(EVERY_MS).await;
        crate::arch::meter::tick();
        crate::arch::powermode::on_battery(super::acpi::status().ac == Some(false));
        let mut now: Vec<(String, Reading, Limits)> = Vec::new();
        let cpu = crate::arch::cpupower::reading().or_else(|| {
            let a = amd.as_ref()?;
            Some((Reading { temp: a.read()?, ..Default::default() }, a.limits))
        });
        now.extend(cpu.map(|(r, l)| (String::from("CPU"), r, l)));
        for c in cards() {
            if let Ok(temp) = c.temp {
                now.push((c.name, Reading { temp, ..Default::default() }, CARD));
            }
        }
        let (zones, count) = zones();
        // Each reading of a zone counts once.
        if count != zones_seen {
            zones_seen = count;
            for z in &zones {
                if let Some(temp) = z.temp {
                    now.push((format!("PC's sensor {}", z.name.rsplit('.').next().unwrap_or("")), Reading { temp, ..Default::default() }, zone_limits(z)));
                }
            }
        }

        let mut too_hot = None;
        for (name, r, l) in now {
            let k = sensors.iter().position(|s| s.name == name).unwrap_or_else(|| {
                sensors.push(Sensor { name: name.clone(), judge: Judge::default() });
                sensors.len() - 1
            });
            match sensors[k].judge.feed(r, l) {
                Verdict::Nothing => {}
                Verdict::Hot => {
                    crate::serial_println!("[HEAT] {} at {} C: hot ({:?}, {:?})", name, r.temp, r, l);
                    let limit = l.off.or(l.warn).unwrap_or(r.temp);
                    let text = if name == "CPU" {
                        format!("The CPU is at {} C, near its limit, and slows itself down. Check its fan and cooler.", r.temp)
                    } else {
                        format!("The {} is at {} C, near its {} C limit. Check the PC's fans.", name, r.temp, limit)
                    };
                    notify(NotifCategory::Warning, "Overheating", &text);
                }
                Verdict::Cooled => crate::serial_println!("[HEAT] {} cooled to {} C", name, r.temp),
                Verdict::TurnOff => too_hot = Some((name, r.temp)),
            }
        }

        let ms = crate::arch::time::now_ms();
        // Zones are read less often than this runs: the judges remember.
        let still = sensors.iter().any(|s| s.judge.too_hot());
        turning_off = match turning_off {
            None => match &too_hot {
                None => None,
                Some((name, temp)) => {
                    let why = format!("The {} reached {} C, over its limit.", name, temp);
                    crate::serial_println!("[HEAT] {} Turning the PC off in {} s", why, NOTICE_MS / 1000);
                    if let Err(e) = crate::fs::vfs::VFS.write_file(OFF_LOG, why.as_bytes()) {
                        crate::serial_println!("[HEAT] {} not saved: {:?}", OFF_LOG, e);
                    }
                    notify(NotifCategory::Warning, "Too hot: turning off", &format!("{} The PC turns off in {} seconds. Save your work now.", why, NOTICE_MS / 1000));
                    Some(Off::Said(ms + NOTICE_MS))
                }
            },
            Some(Off::Said(at) | Off::Asked(at)) if ms < at => turning_off,
            Some(_) if !still => {
                crate::serial_println!("[HEAT] it cooled: staying on");
                let _ = crate::fs::vfs::VFS.delete_file(OFF_LOG);
                None
            }
            Some(Off::Said(_)) => {
                crate::serial_println!("[HEAT] still too hot: shutting down");
                crate::gui::session_end::request(crate::gui::session_end::Action::Shutdown);
                Some(Off::Asked(ms + GRACE_MS))
            }
            Some(Off::Asked(_)) => {
                crate::serial_println!("[HEAT] programs are holding it up: turning off now");
                crate::vsh::shell::power_off();
                // Still here: this PC can't. Again in a while.
                Some(Off::Asked(crate::arch::time::now_ms() + GRACE_MS))
            }
        };
    }
}

/// How far turning off has got, and when it goes on.
#[derive(Clone, Copy)]
enum Off {
    /// The user has been told.
    Said(u64),
    /// Programs are being asked to finish.
    Asked(u64),
}

/// After a start: why the PC turned itself off, once.
fn say_why_it_was_off() {
    let vfs = &crate::fs::vfs::VFS;
    let Ok(why) = vfs.read_file(OFF_LOG) else { return };
    let why = String::from_utf8_lossy(&why).into_owned();
    crate::serial_println!("[HEAT] turned off last time: {}", why);
    notify(NotifCategory::Warning, "The PC was too hot", &format!("VEILOS turned it off. {} Check its fans and that air gets in.", why));
    let _ = vfs.delete_file(OFF_LOG);
}

// -----| TEMPS |-----

fn or_none(t: Option<i32>) -> String {
    t.map_or_else(|| String::from("no reading"), |t| format!("{} C", t))
}

/// A zone: itself, then a line for each temperature that needs fans.
pub fn describe(z: &Info) -> Vec<String> {
    let mut s = format!("{}: {}", z.name, or_none(z.temp));
    if let Some(h) = z.hot {
        s += &format!(", hot at {} C", h);
    }
    s += &z.off.map_or_else(|| String::from(", no limit given"), |o| format!(", off at {} C", o));
    let mut out = alloc::vec![s];
    out.extend(z.fans.iter().map(|(at, fans, on)| format!("  from {} C: fan {} ({})", at, fans, if *on { "needed now" } else { "not needed" })));
    out
}

/// Every temperature, a line each.
pub fn report() -> Vec<String> {
    let mut out = Vec::new();
    let limit = match *AMD_LIMITS.lock() {
        Some(l) => format!(" (warning from {})", or_none(l.warn)),
        None => String::new(),
    };
    out.push(format!("Processor: {}{}", or_none(crate::arch::cpupower::package_temp()), limit));
    for c in cards() {
        out.push(format!("{}: {}", c.name, c.temp.map_or_else(|e| e, |t| format!("{} C", t))));
    }
    let zones = zones().0;
    if zones.is_empty() {
        out.push(String::from("Firmware: no thermal zones, or not read yet"));
    }
    out.extend(zones.iter().flat_map(describe));
    out
}

/// TEMPS SAVE: that and the firmware's tables, in files. Nothing sleeps.
pub fn save() -> Vec<String> {
    let mut out = report();
    let mut files = super::power::dump_tables().len();
    if crate::fs::vfs::VFS.write_file(REPORT, (out.join("\n") + "\n").as_bytes()).is_ok() {
        files += 1;
    }
    crate::fs::block::flush_all();
    out.push(format!("Saved {} files in /var/log: temps.txt and acpi-*.aml", files));
    out.push(String::from("(acpi-MSDM.aml can hold this PC's Windows key: don't post it)"));
    out
}
