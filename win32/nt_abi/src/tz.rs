//! Time zones as Windows describes them (TIME_ZONE_INFORMATION): a bias,
//! and for zones with daylight saving time, the yearly dates it starts and
//! ends. The kernel (the clock it shows, the bias it puts in
//! KUSER_SHARED_DATA) and kernel32 (GetLocalTime, SystemTimeToTz-
//! SpecificLocalTime and the rest) work out the same answers from here.
//!
//! Times are seconds since 1601-01-01 (FILETIME / 10^7). UTC = local +
//! bias, in minutes, as Windows has it: UTC+01:00 is bias -60.

/// A SYSTEMTIME. In a transition date (`Rule::standard_date`,
/// `daylight_date`) with year 0, `day` is the week of the month (1-4, or
/// 5 for the last) and `day_of_week` the day (0 Sunday): "the last Sunday
/// of March at 02:00".
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milliseconds: u16,
}

impl SystemTime {
    /// A yearly transition: the `week`th (5: last) `dow` of `month`, at
    /// `hour`:00.
    pub const fn yearly(month: u16, week: u16, dow: u16, hour: u16) -> SystemTime {
        SystemTime { year: 0, month, day_of_week: dow, day: week, hour, minute: 0, second: 0, milliseconds: 0 }
    }
}

/// A zone: TIME_ZONE_INFORMATION's numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rule {
    pub bias: i32,
    pub standard_bias: i32,
    pub daylight_bias: i32,
    /// When daylight time ends (in daylight time); month 0: no daylight
    /// time.
    pub standard_date: SystemTime,
    /// When it starts (in standard time).
    pub daylight_date: SystemTime,
}

impl Rule {
    pub fn has_daylight(&self) -> bool {
        self.daylight_date.month != 0 && self.standard_date.month != 0
    }
}

/// Days from 1601-01-01 to y-m-d (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + 134_774
}

/// The date `days` after 1601-01-01.
pub fn civil_from_days(days: i64) -> (i64, u16, u16) {
    let z = days - 134_774 + 719_468;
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

/// The day of the week `days` after 1601-01-01 (a Monday), 0 for Sunday.
pub fn weekday(days: i64) -> u16 {
    (days + 1).rem_euclid(7) as u16
}

fn days_in_month(y: i64, m: u16) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// When transition `t` falls in `year`: seconds since 1601, in the time
/// it's given in.
fn transition(year: i64, t: &SystemTime) -> i64 {
    let first = days_from_civil(year, t.month as i64, 1);
    // The first such weekday of the month, then on by weeks; the 5th is
    // the last (back a week if past the month's end).
    let offset = (t.day_of_week as i64 - weekday(first) as i64).rem_euclid(7);
    let mut day = 1 + offset + 7 * (t.day.clamp(1, 5) as i64 - 1);
    while day > days_in_month(year, t.month) {
        day -= 7;
    }
    (first + day - 1) * 86_400 + t.hour as i64 * 3600 + t.minute as i64 * 60 + t.second as i64
}

/// The bias in force at `utc` (seconds since 1601), and whether that's
/// daylight time.
pub fn bias_at(rule: &Rule, utc: i64) -> (i32, bool) {
    let standard = rule.bias + rule.standard_bias;
    if !rule.has_daylight() {
        return (standard, false);
    }
    let daylight = rule.bias + rule.daylight_bias;
    let (year, _, _) = civil_from_days((utc - standard as i64 * 60).div_euclid(86_400));
    // Daylight time starts at a time in standard time, ends at one in
    // daylight time; both to UTC.
    let start = transition(year, &rule.daylight_date) + standard as i64 * 60;
    let end = transition(year, &rule.standard_date) + daylight as i64 * 60;
    let dst = if start < end {
        utc >= start && utc < end
    } else {
        // The southern hemisphere: daylight time over the new year.
        utc >= start || utc < end
    };
    (if dst { daylight } else { standard }, dst)
}

/// Local time to UTC (seconds since 1601). A local time daylight saving
/// skips or repeats is taken as standard time, as Windows takes it.
pub fn local_to_utc(rule: &Rule, local: i64) -> i64 {
    let standard = rule.bias + rule.standard_bias;
    let utc = local + standard as i64 * 60;
    if !rule.has_daylight() {
        return utc;
    }
    let daylight = rule.bias + rule.daylight_bias;
    let as_daylight = local + daylight as i64 * 60;
    if bias_at(rule, utc).1 && bias_at(rule, as_daylight).1 {
        as_daylight
    } else {
        utc
    }
}

pub fn utc_to_local(rule: &Rule, utc: i64) -> i64 {
    utc - bias_at(rule, utc).0 as i64 * 60
}
