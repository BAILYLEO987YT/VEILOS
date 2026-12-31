// -----| Date, time and the time zone |-----
//
// The PC's clock chip (CMOS RTC) keeps either UTC (as QEMU's, and Linux's,
// do) or local time (as Windows keeps it, on a PC that has Windows too):
// which, the user says (`rtc_local`). From it and the time zone chosen
// here:
//
// - local time, which the desktop shows and writes (the taskbar's clock,
//   logs, FAT's file times, as Windows writes them) (shell::wall_clock);
// - UTC, which Windows programs are given as the system time
//   (KUSER_SHARED_DATA's SystemTime, nt/kusd.rs), with the bias in force
//   in its TimeZoneBias and TimeZoneId;
// - the zone as Windows keeps it, in the registry
//   (HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation), which
//   kernel32's GetTimeZoneInformation, GetLocalTime and the rest read.
//
// The clock sets itself from the internet (sys::clock_sync) unless turned
// off (`auto`).
//
// The rules (when daylight saving time starts and ends) are in
// nt_abi::tz, shared with kernel32. The choice is kept in
// /etc/timezone.cfg; anyone may change the time zone (Windows lets every
// user), only an administrator the clock (Windows' SeSystemtimePrivilege).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::gui::ui_runtime::DateTime;
use nt_abi::tz::{self, Rule, SystemTime};

const CFG: &str = "/etc/timezone.cfg";
const REG_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation";

pub struct Zone {
    /// The registry's name for it (TimeZoneKeyName).
    pub key: &'static str,
    /// As Windows lists it.
    pub display: &'static str,
    pub standard_name: &'static str,
    pub daylight_name: &'static str,
    pub rule: Rule,
}

const fn st(month: u16, week: u16, hour: u16) -> SystemTime {
    // The rules here all change on a Sunday.
    SystemTime::yearly(month, week, 0, hour)
}

/// No daylight saving time, at `bias`.
const fn fixed(bias: i32) -> Rule {
    Rule { bias, standard_bias: 0, daylight_bias: 0, standard_date: SystemTime::yearly(0, 0, 0, 0), daylight_date: SystemTime::yearly(0, 0, 0, 0) }
}

/// The US and Canada: from the second Sunday of March to the first of
/// November, at 02:00.
const fn us(bias: i32) -> Rule {
    Rule { bias, standard_bias: 0, daylight_bias: -60, standard_date: st(11, 1, 2), daylight_date: st(3, 2, 2) }
}

/// The EU: from the last Sunday of March to the last of October, at 01:00
/// UTC (`start` and `end` are that, in local standard and daylight time).
const fn eu(bias: i32, start: u16, end: u16) -> Rule {
    Rule { bias, standard_bias: 0, daylight_bias: -60, standard_date: st(10, 5, end), daylight_date: st(3, 5, start) }
}

macro_rules! zone {
    ($key:expr, $display:expr, $std:expr, $dlt:expr, $rule:expr) => {
        Zone { key: $key, display: $display, standard_name: $std, daylight_name: $dlt, rule: $rule }
    };
}

/// The zones offered, west to east (Windows' names and rules).
pub static ZONES: &[Zone] = &[
    zone!("Hawaiian Standard Time", "(UTC-10:00) Hawaii", "Hawaiian Standard Time", "Hawaiian Daylight Time", fixed(600)),
    zone!("Alaskan Standard Time", "(UTC-09:00) Alaska", "Alaskan Standard Time", "Alaskan Daylight Time", us(540)),
    zone!("Pacific Standard Time", "(UTC-08:00) Pacific Time (US & Canada)", "Pacific Standard Time", "Pacific Daylight Time", us(480)),
    zone!("US Mountain Standard Time", "(UTC-07:00) Arizona", "US Mountain Standard Time", "US Mountain Daylight Time", fixed(420)),
    zone!("Mountain Standard Time", "(UTC-07:00) Mountain Time (US & Canada)", "Mountain Standard Time", "Mountain Daylight Time", us(420)),
    zone!("Central Standard Time", "(UTC-06:00) Central Time (US & Canada)", "Central Standard Time", "Central Daylight Time", us(360)),
    zone!("Central Standard Time (Mexico)", "(UTC-06:00) Guadalajara, Mexico City, Monterrey", "Central Standard Time (Mexico)", "Central Daylight Time (Mexico)", fixed(360)),
    zone!("Eastern Standard Time", "(UTC-05:00) Eastern Time (US & Canada)", "Eastern Standard Time", "Eastern Daylight Time", us(300)),
    zone!("Atlantic Standard Time", "(UTC-04:00) Atlantic Time (Canada)", "Atlantic Standard Time", "Atlantic Daylight Time", us(240)),
    zone!("Newfoundland Standard Time", "(UTC-03:30) Newfoundland", "Newfoundland Standard Time", "Newfoundland Daylight Time", us(210)),
    zone!("E. South America Standard Time", "(UTC-03:00) Brasilia", "E. South America Standard Time", "E. South America Daylight Time", fixed(180)),
    zone!("Argentina Standard Time", "(UTC-03:00) City of Buenos Aires", "Argentina Standard Time", "Argentina Daylight Time", fixed(180)),
    zone!("UTC", "(UTC) Coordinated Universal Time", "Coordinated Universal Time", "Coordinated Universal Time", fixed(0)),
    zone!("GMT Standard Time", "(UTC+00:00) Dublin, Edinburgh, Lisbon, London", "GMT Standard Time", "GMT Daylight Time", eu(0, 1, 2)),
    zone!("W. Europe Standard Time", "(UTC+01:00) Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna", "W. Europe Standard Time", "W. Europe Daylight Time", eu(-60, 2, 3)),
    zone!("Romance Standard Time", "(UTC+01:00) Brussels, Copenhagen, Madrid, Paris", "Romance Standard Time", "Romance Daylight Time", eu(-60, 2, 3)),
    zone!("Central European Standard Time", "(UTC+01:00) Sarajevo, Skopje, Warsaw, Zagreb", "Central European Standard Time", "Central European Daylight Time", eu(-60, 2, 3)),
    zone!("GTB Standard Time", "(UTC+02:00) Athens, Bucharest", "GTB Standard Time", "GTB Daylight Time", eu(-120, 3, 4)),
    zone!("FLE Standard Time", "(UTC+02:00) Helsinki, Kyiv, Riga, Sofia, Tallinn, Vilnius", "FLE Standard Time", "FLE Daylight Time", eu(-120, 3, 4)),
    zone!("South Africa Standard Time", "(UTC+02:00) Harare, Pretoria", "South Africa Standard Time", "South Africa Daylight Time", fixed(-120)),
    zone!("Russian Standard Time", "(UTC+03:00) Moscow, St. Petersburg", "Russian Standard Time", "Russian Daylight Time", fixed(-180)),
    zone!("Turkey Standard Time", "(UTC+03:00) Istanbul", "Turkey Standard Time", "Turkey Daylight Time", fixed(-180)),
    zone!("Arabian Standard Time", "(UTC+04:00) Abu Dhabi, Muscat", "Arabian Standard Time", "Arabian Daylight Time", fixed(-240)),
    zone!("Pakistan Standard Time", "(UTC+05:00) Islamabad, Karachi", "Pakistan Standard Time", "Pakistan Daylight Time", fixed(-300)),
    zone!("India Standard Time", "(UTC+05:30) Chennai, Kolkata, Mumbai, New Delhi", "India Standard Time", "India Daylight Time", fixed(-330)),
    zone!("Bangladesh Standard Time", "(UTC+06:00) Dhaka", "Bangladesh Standard Time", "Bangladesh Daylight Time", fixed(-360)),
    zone!("SE Asia Standard Time", "(UTC+07:00) Bangkok, Hanoi, Jakarta", "SE Asia Standard Time", "SE Asia Daylight Time", fixed(-420)),
    zone!("China Standard Time", "(UTC+08:00) Beijing, Chongqing, Hong Kong, Urumqi", "China Standard Time", "China Daylight Time", fixed(-480)),
    zone!("Singapore Standard Time", "(UTC+08:00) Kuala Lumpur, Singapore", "Malay Peninsula Standard Time", "Malay Peninsula Daylight Time", fixed(-480)),
    zone!("Tokyo Standard Time", "(UTC+09:00) Osaka, Sapporo, Tokyo", "Tokyo Standard Time", "Tokyo Daylight Time", fixed(-540)),
    zone!("Korea Standard Time", "(UTC+09:00) Seoul", "Korea Standard Time", "Korea Daylight Time", fixed(-540)),
    zone!("AUS Central Standard Time", "(UTC+09:30) Darwin", "AUS Central Standard Time", "AUS Central Daylight Time", fixed(-570)),
    zone!("E. Australia Standard Time", "(UTC+10:00) Brisbane", "E. Australia Standard Time", "E. Australia Daylight Time", fixed(-600)),
    zone!("AUS Eastern Standard Time", "(UTC+10:00) Canberra, Melbourne, Sydney", "AUS Eastern Standard Time", "AUS Eastern Daylight Time",
        Rule { bias: -600, standard_bias: 0, daylight_bias: -60, standard_date: st(4, 1, 3), daylight_date: st(10, 1, 2) }),
    zone!("New Zealand Standard Time", "(UTC+12:00) Auckland, Wellington", "New Zealand Standard Time", "New Zealand Daylight Time",
        Rule { bias: -720, standard_bias: 0, daylight_bias: -60, standard_date: st(4, 1, 3), daylight_date: st(9, 5, 2) }),
];

/// The zone in force (an index into ZONES); UTC until /etc/timezone.cfg
/// is read.
static ZONE: AtomicUsize = AtomicUsize::new(usize::MAX);
/// The clock chip keeps local time (as Windows does), not UTC.
static RTC_LOCAL: AtomicBool = AtomicBool::new(false);
/// The clock sets itself from the internet.
static AUTO: AtomicBool = AtomicBool::new(true);
/// Somebody, or the internet, has set the clock or said what the chip
/// keeps: `notice_local` has nothing to find out any more.
static SET: AtomicBool = AtomicBool::new(false);

fn utc_index() -> usize {
    ZONES.iter().position(|z| z.key == "UTC").unwrap_or(0)
}

pub fn zone() -> &'static Zone {
    let i = ZONE.load(Ordering::Relaxed);
    &ZONES[if i < ZONES.len() { i } else { utc_index() }]
}

pub fn zone_index() -> usize {
    ZONES.iter().position(|z| core::ptr::eq(z, zone())).unwrap_or(0)
}

pub fn rtc_local() -> bool {
    RTC_LOCAL.load(Ordering::Relaxed)
}

pub fn auto() -> bool {
    AUTO.load(Ordering::Relaxed)
}

pub fn was_set() -> bool {
    SET.load(Ordering::Relaxed)
}

// -----| converting |-----

pub fn secs_of(t: &DateTime) -> i64 {
    tz::days_from_civil(t.year as i64, t.month.clamp(1, 12) as i64, t.day.clamp(1, 31) as i64) * 86_400
        + t.hour as i64 * 3600 + t.minute as i64 * 60 + t.second as i64
}

pub fn date_of(secs: i64) -> DateTime {
    let (y, m, d) = tz::civil_from_days(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    DateTime { year: y as u16, month: m as u8, day: d as u8, hour: (s / 3600) as u8, minute: (s % 3600 / 60) as u8, second: (s % 60) as u8 }
}

/// UTC (seconds since 1601) from what the clock chip says.
pub fn utc_from_rtc(raw: &DateTime) -> i64 {
    let s = secs_of(raw);
    if rtc_local() { tz::local_to_utc(&zone().rule, s) } else { s }
}

/// Local time from what the clock chip says.
pub fn local_from_rtc(raw: &DateTime) -> DateTime {
    date_of(tz::utc_to_local(&zone().rule, utc_from_rtc(raw)))
}

/// UTC seconds to local, and back (a FAT file's time is local).
pub fn utc_to_local(utc: i64) -> i64 {
    tz::utc_to_local(&zone().rule, utc)
}

pub fn local_to_utc(local: i64) -> i64 {
    tz::local_to_utc(&zone().rule, local)
}

/// The bias in force now (minutes; UTC = local + bias), and whether it's
/// daylight time.
pub fn bias_now(utc: i64) -> (i32, bool) {
    tz::bias_at(&zone().rule, utc)
}

/// "UTC+01:00" for a bias.
pub fn offset_text(bias: i32) -> String {
    let east = -bias;
    format!("UTC{}{:02}:{:02}", if east < 0 { '-' } else { '+' }, east.abs() / 60, east.abs() % 60)
}

// -----| keeping and telling |-----

/// After the disks mount: the zone kept, published (registry, shared page).
pub fn load() {
    if let Some(text) = crate::fs::vfs::VFS.read_file(CFG).ok().and_then(|b| String::from_utf8(b).ok()) {
        let mut lines = text.lines();
        if lines.next() == Some("VTZ1") {
            for line in lines {
                match line.split_once('=') {
                    Some(("zone", k)) => {
                        if let Some(i) = ZONES.iter().position(|z| z.key == k) {
                            ZONE.store(i, Ordering::Relaxed);
                        }
                    }
                    Some(("rtc", v)) => RTC_LOCAL.store(v == "local", Ordering::Relaxed),
                    Some(("auto", v)) => AUTO.store(v != "off", Ordering::Relaxed),
                    Some(("set", v)) => SET.store(v == "yes", Ordering::Relaxed),
                    _ => {}
                }
            }
        }
    }
    publish();
    crate::serial_println!("[TIME] time zone {} ({}), clock chip keeps {}", zone().key, offset_text(zone().rule.bias),
        if rtc_local() { "local time" } else { "UTC" });
}

fn save() -> bool {
    let text = format!("VTZ1\nzone={}\nrtc={}\nauto={}\nset={}\n", zone().key, if rtc_local() { "local" } else { "utc" },
        if auto() { "on" } else { "off" }, if was_set() { "yes" } else { "no" });
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    crate::fs::vfs::VFS.write_file(CFG, text.as_bytes()).is_ok()
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(core::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect()
}

fn systemtime_bytes(t: &SystemTime) -> Vec<u8> {
    [t.year, t.month, t.day_of_week, t.day, t.hour, t.minute, t.second, t.milliseconds]
        .iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Tell Windows programs: the registry's TimeZoneInformation, and the
/// shared page's bias (its time too, if the clock chip's meaning changed).
fn publish() {
    use crate::nt::registry::{kernel_key, kernel_set};
    let z = zone();
    let r = &z.rule;
    let _ = kernel_key(REG_KEY, true);
    let dword = |v: i32| (v as u32).to_le_bytes().to_vec();
    kernel_set(REG_KEY, "Bias", 4, dword(r.bias));
    kernel_set(REG_KEY, "StandardName", 1, wide(z.standard_name));
    kernel_set(REG_KEY, "StandardBias", 4, dword(r.standard_bias));
    kernel_set(REG_KEY, "StandardStart", 3, systemtime_bytes(&r.standard_date));
    kernel_set(REG_KEY, "DaylightName", 1, wide(z.daylight_name));
    kernel_set(REG_KEY, "DaylightBias", 4, dword(r.daylight_bias));
    kernel_set(REG_KEY, "DaylightStart", 3, systemtime_bytes(&r.daylight_date));
    kernel_set(REG_KEY, "TimeZoneKeyName", 1, wide(z.key));
    kernel_set(REG_KEY, "DynamicDaylightTimeDisabled", 4, dword(0));
    kernel_set(REG_KEY, "RealTimeIsUniversal", 4, dword(!rtc_local() as i32));
    crate::nt::kusd::resync();
}

/// Choose the time zone (by its index in ZONES).
pub fn set_zone(i: usize) -> Result<(), &'static str> {
    if i >= ZONES.len() {
        return Err("no such time zone");
    }
    ZONE.store(i, Ordering::Relaxed);
    publish();
    let saved = save();
    crate::security::access::seclog(&format!("changed the time zone to {}", ZONES[i].key));
    if saved { Ok(()) } else { Err("the time zone changed, but couldn't be kept (/etc can't be written)") }
}

/// Say what the clock chip keeps: local time (true) or UTC.
pub fn set_rtc_local(local: bool) -> Result<(), &'static str> {
    crate::security::users::authorize(crate::security::users::Action::AdminTask)?;
    RTC_LOCAL.store(local, Ordering::Relaxed);
    SET.store(true, Ordering::Relaxed);
    publish();
    crate::security::access::seclog(if local { "set the clock chip to keep local time" } else { "set the clock chip to keep UTC" });
    if save() { Ok(()) } else { Err("changed, but couldn't be kept (/etc can't be written)") }
}

/// Whether the clock sets itself (an administrator).
pub fn set_auto(on: bool) -> Result<(), &'static str> {
    crate::security::users::authorize(crate::security::users::Action::AdminTask)?;
    AUTO.store(on, Ordering::Relaxed);
    crate::security::access::seclog(if on { "the clock sets itself from the internet" } else { "the clock no longer sets itself" });
    if save() { Ok(()) } else { Err("changed, but couldn't be kept (/etc can't be written)") }
}

/// Set the clock chip to `utc` (seconds since 1601), in what it keeps.
pub fn put_right(utc: i64) {
    crate::vsh::shell::write_rtc(&date_of(if rtc_local() { utc_to_local(utc) } else { utc }));
    crate::nt::kusd::resync();
}

/// The clock has been put right once: kept, so that `notice_local` is only
/// asked about a clock nobody has set yet.
pub fn set_done() -> bool {
    SET.swap(true, Ordering::Relaxed) || save()
}

/// The clock chip said `off` seconds more than the right time (`utc`) before
/// anybody set it. If that is just what this time zone is ahead of UTC, it
/// keeps local time, as Windows left it: say so, rather than put UTC in it,
/// which would make the clock wrong in a Windows beside VEILOS. True if so.
pub fn notice_local(off: i64, utc: i64) -> bool {
    let ahead = utc_to_local(utc) - utc;
    if rtc_local() || ahead == 0 || (off - ahead).abs() > 120 {
        return false;
    }
    RTC_LOCAL.store(true, Ordering::Relaxed);
    publish();
    save();
    crate::serial_println!("[TIME] the clock chip keeps local time (it was {} s ahead)", off);
    true
}

/// Set the clock to `local` (local time; an administrator). It stays as it
/// is set: it no longer sets itself.
pub fn set_clock(local: &DateTime) -> Result<(), &'static str> {
    crate::security::users::authorize(crate::security::users::Action::AdminTask)?;
    if !(2000..=2099).contains(&local.year) || !(1..=12).contains(&local.month) || local.day < 1
        || local.day as i64 > {
            let (y, m) = (local.year as i64, local.month as i64);
            let next = if m == 12 { tz::days_from_civil(y + 1, 1, 1) } else { tz::days_from_civil(y, m + 1, 1) };
            next - tz::days_from_civil(y, m, 1)
        }
        || local.hour > 23 || local.minute > 59 || local.second > 59
    {
        return Err("not a date and time the clock can keep (2000-2099)");
    }
    let utc = local_to_utc(secs_of(local));
    let chip = if rtc_local() { local.clone() } else { date_of(utc) };
    crate::vsh::shell::write_rtc(&chip);
    crate::nt::kusd::resync();
    AUTO.store(false, Ordering::Relaxed);
    SET.store(true, Ordering::Relaxed);
    save();
    crate::security::access::seclog(&format!("set the clock to {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.year, local.month, local.day, local.hour, local.minute, local.second));
    Ok(())
}
