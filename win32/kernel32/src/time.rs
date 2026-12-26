//! Tick counts, the performance counter, system time and Sleep. The clocks
//! come from KUSER_SHARED_DATA, which the kernel keeps current; the
//! performance counter is the TSC.

use nt_abi::kusd;

use crate::Bool;

fn kusd_u64(offset: usize) -> u64 {
    unsafe { core::ptr::read_volatile((kusd::ADDRESS + offset) as *const u64) }
}

/// A KSYSTEM_TIME field: read until High1Time and High2Time agree.
fn ksystem_time(offset: usize) -> u64 {
    loop {
        let p = (kusd::ADDRESS + offset) as *const u32;
        let high1 = unsafe { core::ptr::read_volatile(p.add(1)) };
        let low = unsafe { core::ptr::read_volatile(p) };
        let high2 = unsafe { core::ptr::read_volatile(p.add(2)) };
        if high1 == high2 {
            return ((high1 as u64) << 32) | low as u64;
        }
    }
}

#[no_mangle]
pub extern "system" fn GetTickCount() -> u32 {
    ksystem_time(kusd::TICK_COUNT) as u32
}

#[no_mangle]
pub extern "system" fn GetTickCount64() -> u64 {
    ksystem_time(kusd::TICK_COUNT)
}

#[no_mangle]
pub unsafe extern "system" fn QueryPerformanceCounter(count: *mut i64) -> Bool {
    let tsc = unsafe { core::arch::x86_64::_rdtsc() };
    unsafe { *count = tsc as i64 };
    1
}

#[no_mangle]
pub unsafe extern "system" fn QueryPerformanceFrequency(frequency: *mut i64) -> Bool {
    unsafe { *frequency = kusd_u64(kusd::QPC_FREQUENCY) as i64 };
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetSystemTimeAsFileTime(ft: *mut u64) {
    unsafe { core::ptr::write_unaligned(ft, ksystem_time(kusd::SYSTEM_TIME)) };
}

#[no_mangle]
pub unsafe extern "system" fn GetSystemTimePreciseAsFileTime(ft: *mut u64) {
    unsafe { GetSystemTimeAsFileTime(ft) };
}

/// SYSTEMTIME: year, month, day of week, day, hour, minute, second, ms.
#[repr(C)]
pub struct SystemTime {
    pub(crate) year: u16,
    pub(crate) month: u16,
    pub(crate) day_of_week: u16,
    pub(crate) day: u16,
    pub(crate) hour: u16,
    pub(crate) minute: u16,
    pub(crate) second: u16,
    pub(crate) milliseconds: u16,
}

/// Days since 1601-01-01 → (year, month, day): civil_from_days (Howard
/// Hinnant), with the epoch moved from 1970.
fn civil(days_1601: i64) -> (i64, u16, u16) {
    let z = days_1601 - 134_774 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u16;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

fn days_1601(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + 134_774
}

/// `seconds` into the day `days` after 1 January 1601 (or before it).
pub fn from_days(days: i64, seconds: i64) -> SystemTime {
    let (y, m, d) = civil(days);
    SystemTime {
        year: y as u16,
        month: m,
        day_of_week: (days + 1).rem_euclid(7) as u16, // 1601-01-01 was a Monday
        day: d,
        hour: (seconds / 3600) as u16,
        minute: (seconds / 60 % 60) as u16,
        second: (seconds % 60) as u16,
        milliseconds: 0,
    }
}

#[no_mangle]
pub unsafe extern "system" fn FileTimeToSystemTime(ft: *const u64, st: *mut SystemTime) -> Bool {
    let t = unsafe { core::ptr::read_unaligned(ft) };
    if t > 0x7FFF_FFFF_FFFF_FFFF {
        return crate::fail(nt_abi::status::INVALID_PARAMETER);
    }
    let ms_total = t / 10_000;
    let ms = ms_total % 86_400_000;
    let t = from_days((ms_total / 86_400_000) as i64, (ms / 1000) as i64);
    unsafe { *st = SystemTime { milliseconds: (ms % 1000) as u16, ..t } };
    1
}

#[no_mangle]
pub unsafe extern "system" fn SystemTimeToFileTime(st: *const SystemTime, ft: *mut u64) -> Bool {
    let s = unsafe { &*st };
    if !(1..=12).contains(&s.month) || !(1..=31).contains(&s.day) || s.hour > 23 || s.minute > 59 || s.second > 59 || s.milliseconds > 999 {
        return crate::fail(nt_abi::status::INVALID_PARAMETER);
    }
    let days = days_1601(s.year as i64, s.month as i64, s.day as i64);
    let ms = days as u64 * 86_400_000 + s.hour as u64 * 3_600_000 + s.minute as u64 * 60_000 + s.second as u64 * 1000 + s.milliseconds as u64;
    unsafe { core::ptr::write_unaligned(ft, ms * 10_000) };
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetSystemTime(st: *mut SystemTime) {
    let ft = ksystem_time(kusd::SYSTEM_TIME);
    unsafe { FileTimeToSystemTime(&ft, st) };
}

// -----| the time zone |-----
//
// The kernel keeps the zone as Windows does, in the registry
// (HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation), and the
// bias in force now in KUSER_SHARED_DATA (TimeZoneBias, TimeZoneId); the
// rules for when daylight saving time starts and ends are nt_abi::tz's,
// the kernel's too. UTC = local + bias.

use nt_abi::tz::{self, Rule};

/// The bias in force now, in 100 ns units.
fn bias_now() -> i64 {
    ksystem_time(kusd::TIME_ZONE_BIAS) as i64
}

/// TIME_ZONE_ID_UNKNOWN (no daylight saving), _STANDARD or _DAYLIGHT, now.
fn zone_id_now() -> u32 {
    unsafe { core::ptr::read_volatile((kusd::ADDRESS + kusd::TIME_ZONE_ID) as *const u32) }
}

/// TIME_ZONE_INFORMATION: bias, names and transition dates, laid out as
/// Windows has it (172 bytes); and the zone's registry name.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TimeZoneInformation {
    bias: i32,
    standard_name: [u16; 32],
    standard_date: tz::SystemTime,
    standard_bias: i32,
    daylight_name: [u16; 32],
    daylight_date: tz::SystemTime,
    daylight_bias: i32,
}

impl TimeZoneInformation {
    fn utc() -> Self {
        TimeZoneInformation {
            bias: 0, standard_name: [0; 32], standard_date: tz::SystemTime::default(), standard_bias: 0,
            daylight_name: [0; 32], daylight_date: tz::SystemTime::default(), daylight_bias: 0,
        }
    }

    fn rule(&self) -> Rule {
        Rule {
            bias: self.bias, standard_bias: self.standard_bias, daylight_bias: self.daylight_bias,
            standard_date: self.standard_date, daylight_date: self.daylight_date,
        }
    }
}

/// `s` as a NUL-ended wide string in `buf`.
fn wide<'a>(s: &str, buf: &'a mut [u16; 96]) -> *const u16 {
    let mut n = 0;
    for u in s.encode_utf16().take(95) {
        buf[n] = u;
        n += 1;
    }
    buf[n] = 0;
    buf.as_ptr()
}

/// A value of the time zone's key into `out` (its size in bytes): false if
/// it isn't there.
fn reg_value(key: u64, name: &str, out: *mut u8, size: u32) -> bool {
    let mut b = [0u16; 96];
    let mut len = size;
    unsafe { crate::registry::RegQueryValueExW(key, wide(name, &mut b), 0, core::ptr::null_mut(), out, &mut len) == 0 }
}

/// The zone as the registry has it, and its key name (UTC if it isn't
/// there).
fn zone_info() -> (TimeZoneInformation, [u16; 128]) {
    let mut info = TimeZoneInformation::utc();
    let mut key_name = [0u16; 128];
    let mut b = [0u16; 96];
    let mut key: u64 = 0;
    let path = r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation";
    if unsafe { crate::registry::RegOpenKeyExW(0x8000_0002, wide(path, &mut b), 0, 0x20019, &mut key) } != 0 {
        return (info, key_name);
    }
    let i = &mut info;
    reg_value(key, "Bias", &mut i.bias as *mut i32 as *mut u8, 4);
    reg_value(key, "StandardName", i.standard_name.as_mut_ptr() as *mut u8, 62);
    reg_value(key, "StandardStart", &mut i.standard_date as *mut tz::SystemTime as *mut u8, 16);
    reg_value(key, "StandardBias", &mut i.standard_bias as *mut i32 as *mut u8, 4);
    reg_value(key, "DaylightName", i.daylight_name.as_mut_ptr() as *mut u8, 62);
    reg_value(key, "DaylightStart", &mut i.daylight_date as *mut tz::SystemTime as *mut u8, 16);
    reg_value(key, "DaylightBias", &mut i.daylight_bias as *mut i32 as *mut u8, 4);
    reg_value(key, "TimeZoneKeyName", key_name.as_mut_ptr() as *mut u8, 254);
    crate::registry::RegCloseKey(key);
    (info, key_name)
}

#[no_mangle]
pub unsafe extern "system" fn GetLocalTime(st: *mut SystemTime) {
    let local = ksystem_time(kusd::SYSTEM_TIME) as i64 - bias_now();
    unsafe { FileTimeToSystemTime(&(local as u64), st) };
}

#[no_mangle]
pub unsafe extern "system" fn FileTimeToLocalFileTime(ft: *const u64, local: *mut u64) -> Bool {
    let t = unsafe { core::ptr::read_unaligned(ft) } as i64;
    unsafe { core::ptr::write_unaligned(local, (t - bias_now()) as u64) };
    1
}

#[no_mangle]
pub unsafe extern "system" fn LocalFileTimeToFileTime(local: *const u64, ft: *mut u64) -> Bool {
    let t = unsafe { core::ptr::read_unaligned(local) } as i64;
    unsafe { core::ptr::write_unaligned(ft, (t + bias_now()) as u64) };
    1
}

/// TIME_ZONE_INFORMATION (172 bytes); TIME_ZONE_ID_UNKNOWN, _STANDARD or
/// _DAYLIGHT for now.
#[no_mangle]
pub unsafe extern "system" fn GetTimeZoneInformation(info: *mut u8) -> u32 {
    if info.is_null() {
        return u32::MAX;
    }
    let (z, _) = zone_info();
    unsafe { core::ptr::write_unaligned(info as *mut TimeZoneInformation, z) };
    zone_id_now()
}

/// DYNAMIC_TIME_ZONE_INFORMATION (432 bytes): the same, the key name, and
/// DynamicDaylightTimeDisabled.
#[no_mangle]
pub unsafe extern "system" fn GetDynamicTimeZoneInformation(info: *mut u8) -> u32 {
    if info.is_null() {
        return u32::MAX;
    }
    let (z, key) = zone_info();
    unsafe {
        core::ptr::write_bytes(info, 0, 432);
        core::ptr::write_unaligned(info as *mut TimeZoneInformation, z);
        core::ptr::copy_nonoverlapping(key.as_ptr() as *const u8, info.add(172), 256);
    }
    zone_id_now()
}

/// The rules of zone `zone` (a TIME_ZONE_INFORMATION), or the system's
/// with null.
fn rule_of(zone: *const u8) -> Rule {
    if zone.is_null() {
        zone_info().0.rule()
    } else {
        unsafe { core::ptr::read_unaligned(zone as *const TimeZoneInformation) }.rule()
    }
}

fn seconds_of(st: *const SystemTime) -> Option<(i64, u64)> {
    let mut ft = 0u64;
    if unsafe { SystemTimeToFileTime(st, &mut ft) } == 0 {
        return None;
    }
    Some(((ft / 10_000_000) as i64, ft % 10_000_000))
}

/// UTC to local time in `zone` (null: the system's), by its rules for that
/// date (not the bias in force today).
#[no_mangle]
pub unsafe extern "system" fn SystemTimeToTzSpecificLocalTime(zone: *const u8, utc: *const SystemTime, local: *mut SystemTime) -> Bool {
    let Some((secs, rest)) = seconds_of(utc) else { return 0 };
    let l = tz::utc_to_local(&rule_of(zone), secs);
    let ft = l as u64 * 10_000_000 + rest;
    unsafe { FileTimeToSystemTime(&ft, local) }
}

#[no_mangle]
pub unsafe extern "system" fn TzSpecificLocalTimeToSystemTime(zone: *const u8, local: *const SystemTime, utc: *mut SystemTime) -> Bool {
    let Some((secs, rest)) = seconds_of(local) else { return 0 };
    let u = tz::local_to_utc(&rule_of(zone), secs);
    let ft = u as u64 * 10_000_000 + rest;
    unsafe { FileTimeToSystemTime(&ft, utc) }
}

#[no_mangle]
pub extern "system" fn Sleep(ms: u32) {
    SleepEx(ms, 0);
}

#[no_mangle]
pub extern "system" fn SleepEx(ms: u32, alertable: Bool) -> u32 {
    if alertable != 0 {
        // WAIT_IO_COMPLETION if an APC ran, else 0 once the time is up.
        let r = crate::apc::alertable(ms, |t| {
            SleepEx(t, 0);
            258
        });
        return if r == crate::apc::WAIT_IO_COMPLETION { r } else { 0 };
    }
    // INFINITE: the longest the interval can say.
    let interval: i64 = if ms == u32::MAX { i64::MIN + 1 } else { -(ms as i64) * 10_000 };
    unsafe { crate::NtDelayExecution(0, &interval) };
    0
}
