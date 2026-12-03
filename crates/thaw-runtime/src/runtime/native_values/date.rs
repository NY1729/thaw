use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Converts a day count relative to the Unix epoch (1970-01-01) into a
/// proleptic-Gregorian `(year, month, day)` triple, `month` and `day` both
/// 1-based. Howard Hinnant's `civil_from_days` algorithm (public domain),
/// valid over the full `i64` range with no leap-year special casing.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Inverse of `civil_from_days`: converts a proleptic-Gregorian `(year,
/// month 1-12, day 1-31)` into a day count relative to the Unix epoch.
/// Howard Hinnant's `days_from_civil` algorithm (public domain).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// The specification's `MakeDay(year, month, date)`: normalizes an
/// out-of-range zero-based `month` (folding the overflow into `year`) and
/// then an out-of-range `date`, computing the day count of the resulting
/// Gregorian calendar date. This is how JavaScript `Date` setters roll
/// over -- `setMonth(12)` on a January date advances into next January,
/// `setDate(0)` moves to the last day of the previous month. Returns `NaN`
/// if any input isn't finite.
fn make_day(year: f64, month: f64, date: f64) -> f64 {
    if !year.is_finite() || !month.is_finite() || !date.is_finite() {
        return f64::NAN;
    }
    let year = year.trunc();
    let month = month.trunc();
    let year_offset = (month / 12.0).floor();
    let normalized_year = year + year_offset;
    let normalized_month = month - year_offset * 12.0;
    if !(-1_000_000.0..=1_000_000.0).contains(&normalized_year)
        || !(0.0..12.0).contains(&normalized_month)
    {
        return f64::NAN;
    }
    let normalized_year = normalized_year as i64;
    let normalized_month = normalized_month as u32 + 1;
    let day_of_first = days_from_civil(normalized_year, normalized_month, 1);
    day_of_first as f64 + date.trunc() - 1.0
}

/// The specification's `MakeDate(day, time)`.
fn make_date(day: f64, time_within_day_ms: f64) -> f64 {
    day * 86_400_000.0 + time_within_day_ms
}

/// The milliseconds elapsed since local midnight for a decomposed
/// timestamp, i.e. the specification's `TimeWithinDay`.
fn time_within_day_ms(fields: &CivilDateTime) -> f64 {
    fields.hours as f64 * 3_600_000.0
        + fields.minutes as f64 * 60_000.0
        + fields.seconds as f64 * 1_000.0
        + fields.milliseconds as f64
}

/// `Date` setters treat a non-finite receiver timestamp as `+0`
/// (1970-01-01T00:00:00.000Z) rather than propagating `NaN`, matching the
/// specification (for example `Date.prototype.setMonth` starts from
/// `LocalTime(this value)`, substituting `+0` when that's `NaN`) --
/// setting one field of an otherwise-Invalid Date produces a valid one.
fn civil_for_full_year_setter(timestamp: f64) -> CivilDateTime {
    let effective = if timestamp.is_finite() { timestamp } else { 0.0 };
    civil_from_timestamp(effective).expect("finite timestamp always decomposes")
}

fn local_civil_for_setter(timestamp: f64, invalid_as_epoch: bool) -> Option<CivilDateTime> {
    if timestamp.is_finite() {
        local_civil_from_timestamp(timestamp)
    } else if invalid_as_epoch {
        civil_from_timestamp(0.0)
    } else {
        None
    }
}

/// The calendar fields of a JavaScript timestamp. `month` and `day` are
/// 1-based; `weekday` is 0-6 starting Sunday.
#[derive(Debug, PartialEq)]
struct CivilDateTime {
    year: i64,
    month: u32,
    day: u32,
    weekday: u32,
    hours: u32,
    minutes: u32,
    seconds: u32,
    milliseconds: u32,
}

/// Splits a JavaScript timestamp (milliseconds since the Unix epoch) into
/// its calendar fields, or `None` for a non-finite timestamp.
fn civil_from_timestamp(timestamp: f64) -> Option<CivilDateTime> {
    if !timestamp.is_finite() {
        return None;
    }
    let millis_total = timestamp.floor() as i64;
    let days = millis_total.div_euclid(86_400_000);
    let ms_of_day = millis_total.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    Some(CivilDateTime {
        year,
        month,
        day,
        weekday: (days.rem_euclid(7) + 4).rem_euclid(7) as u32,
        hours: (ms_of_day / 3_600_000) as u32,
        minutes: ((ms_of_day / 60_000) % 60) as u32,
        seconds: ((ms_of_day / 1000) % 60) as u32,
        milliseconds: (ms_of_day % 1000) as u32,
    })
}

fn local_civil_from_timestamp(timestamp: f64) -> Option<CivilDateTime> {
    if !timestamp.is_finite() {
        return None;
    }
    let millis = timestamp.floor() as i64;
    let seconds = millis.div_euclid(1000);
    let time = seconds as libc::time_t;
    if time as i128 != seconds as i128 {
        return None;
    }
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    if unsafe { crate::sys::localtime_r(&time, local.as_mut_ptr()) }.is_null() {
        return None;
    }
    let local = unsafe { local.assume_init() };
    Some(CivilDateTime {
        year: local.tm_year as i64 + 1900,
        month: local.tm_mon as u32 + 1,
        day: local.tm_mday as u32,
        weekday: local.tm_wday as u32,
        hours: local.tm_hour as u32,
        minutes: local.tm_min as u32,
        seconds: local.tm_sec as u32,
        milliseconds: millis.rem_euclid(1000) as u32,
    })
}

fn time_clip(value: f64) -> f64 {
    if value.is_finite() && value.abs() <= 8_640_000_000_000_000.0 {
        if value == 0.0 || value.abs() < 1.0 { 0.0 } else { value.trunc() }
    } else {
        f64::NAN
    }
}

#[no_mangle]
pub extern "C" fn thaw_date_time_clip(value: f64) -> f64 {
    time_clip(value)
}

fn timestamp_from_local_fields(
    year: f64,
    month: f64,
    date: f64,
    hours: f64,
    minutes: f64,
    seconds: f64,
    milliseconds: f64,
) -> f64 {
    if ![year, month, date, hours, minutes, seconds, milliseconds]
        .into_iter()
        .all(f64::is_finite)
    {
        return f64::NAN;
    }
    let naive = make_date(
        make_day(year, month, date),
        hours.trunc() * 3_600_000.0
            + minutes.trunc() * 60_000.0
            + seconds.trunc() * 1_000.0
            + milliseconds.trunc(),
    );
    let Some(fields) = civil_from_timestamp(naive) else {
        return f64::NAN;
    };
    let Ok(tm_year) = i32::try_from(fields.year - 1900) else {
        return f64::NAN;
    };
    let make_tm = |isdst| libc::tm {
        tm_sec: fields.seconds as libc::c_int,
        tm_min: fields.minutes as libc::c_int,
        tm_hour: fields.hours as libc::c_int,
        tm_mday: fields.day as libc::c_int,
        tm_mon: fields.month as libc::c_int - 1,
        tm_year,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: isdst,
        #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
        tm_gmtoff: 0,
        #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
        tm_zone: std::ptr::null_mut(),
    };
    let candidate = |isdst| {
        let mut value = make_tm(isdst);
        unsafe { crate::sys::mktime(&mut value) }
    };
    let matches = |value: libc::time_t| {
        local_civil_from_timestamp(value as f64 * 1000.0).is_some_and(|local| {
            local.year == fields.year
                && local.month == fields.month
                && local.day == fields.day
                && local.hours == fields.hours
                && local.minutes == fields.minutes
                && local.seconds == fields.seconds
        })
    };
    let automatic = candidate(-1);
    let standard = candidate(0);
    let daylight = candidate(1);
    let seconds = match (matches(standard), matches(daylight)) {
        (true, true) => standard.min(daylight),
        (true, false) => standard,
        (false, true) => daylight,
        (false, false) => automatic,
    };
    time_clip(seconds as f64 * 1000.0 + fields.milliseconds as f64)
}

/// Process-wide mock clock (node:test `mock.timers` with the `Date` API). `MOCK_CLOCK_ACTIVE` gates
/// `MOCK_CLOCK_MS`, which holds the `f64` bits of the mocked epoch milliseconds. Set and cleared by thaw-js
/// through `thaw_mock_clock_set` / `thaw_mock_clock_clear`; `thaw_date_now` consults it before the wall clock.
static MOCK_CLOCK_ACTIVE: AtomicBool = AtomicBool::new(false);
static MOCK_CLOCK_MS: AtomicU64 = AtomicU64::new(0);

#[no_mangle]
/// Mocks the clock read by `Date.now()` and `new Date()` to `ms` (epoch milliseconds).
pub extern "C" fn thaw_mock_clock_set(ms: f64) {
    MOCK_CLOCK_MS.store(ms.to_bits(), Ordering::Relaxed);
    MOCK_CLOCK_ACTIVE.store(true, Ordering::Release);
}

#[no_mangle]
/// Restores the real wall clock for `Date.now()` and `new Date()`.
pub extern "C" fn thaw_mock_clock_clear() {
    MOCK_CLOCK_ACTIVE.store(false, Ordering::Release);
}

#[no_mangle]
/// The current time as a JavaScript timestamp (milliseconds since the Unix
/// epoch), matching `Date.now()`. Returns the mocked time while a mock clock is set.
pub extern "C" fn thaw_date_now() -> f64 {
    if MOCK_CLOCK_ACTIVE.load(Ordering::Acquire) {
        return f64::from_bits(MOCK_CLOCK_MS.load(Ordering::Relaxed));
    }
    time_clip(
        std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64() * 1000.0)
        .unwrap_or(0.0),
    )
}

#[no_mangle]
/// `Date.UTC(year, month?, date?, hours?, minutes?, seconds?, ms?)`: the
/// generated code always supplies every parameter, defaulting an omitted
/// trailing one to `Date.UTC`'s own spec default (month 0, date 1, and 0
/// for the rest) rather than reading it from an existing receiver, since
/// there is none. A two-digit `year` in `[0, 99]` is interpreted as
/// `1900 + year`, matching the specification's legacy behavior (shared
/// with the `Date(...)` constructor's numeric-argument form, which isn't
/// implemented separately since it would just call this).
pub extern "C" fn thaw_date_utc(
    year: f64,
    month: f64,
    date: f64,
    hours: f64,
    minutes: f64,
    seconds: f64,
    milliseconds: f64,
) -> f64 {
    let year = if year.is_finite() && (0.0..=99.0).contains(&year.trunc()) {
        year.trunc() + 1900.0
    } else {
        year
    };
    if !hours.is_finite() || !minutes.is_finite() || !seconds.is_finite() || !milliseconds.is_finite() {
        return f64::NAN;
    }
    time_clip(make_date(
        make_day(year, month, date),
        hours.trunc() * 3_600_000.0
            + minutes.trunc() * 60_000.0
            + seconds.trunc() * 1_000.0
            + milliseconds.trunc(),
    ))
}

#[no_mangle]
pub extern "C" fn thaw_date_local(
    year: f64,
    month: f64,
    date: f64,
    hours: f64,
    minutes: f64,
    seconds: f64,
    milliseconds: f64,
) -> f64 {
    let year = if year.is_finite() && (0.0..=99.0).contains(&year.trunc()) {
        year.trunc() + 1900.0
    } else {
        year
    };
    timestamp_from_local_fields(year, month, date, hours, minutes, seconds, milliseconds)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// The implementation-defined fallback behind `Date.parse` for the common
/// non-ISO spellings V8 also accepts: `2030-01-01 10:20[:30]`,
/// `2030/01/02`, `01/02/2030`, `Jan 1, 2030`, `1 Jan 2030`, and RFC 2822
/// (`Tue, 01 Jan 2030 00:00:00 GMT`), with an optional time, `AM`/`PM`,
/// `GMT`/`UTC`/`Z` and `+hhmm` offset. Without a zone the fields are
/// host-local. Anything else (including an unknown word) is `NaN`.
fn parse_legacy_date(text: &str) -> f64 {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let chars: Vec<char> = text.trim().chars().collect();
    let (mut month_name, mut meridiem, mut zone): (Option<u32>, Option<bool>, Option<i64>) =
        (None, None, None);
    let mut numbers: Vec<(i64, usize)> = Vec::new();
    let mut time: Option<[i64; 4]> = None;
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if c == '(' {
            while index < chars.len() && chars[index] != ')' {
                index += 1;
            }
            index += 1;
        } else if c.is_ascii_alphabetic() {
            let start = index;
            while index < chars.len() && chars[index].is_ascii_alphabetic() {
                index += 1;
            }
            let word: String = chars[start..index].iter().collect::<String>().to_lowercase();
            match word.as_str() {
                "am" | "pm" => meridiem = Some(word == "pm"),
                "z" | "gmt" | "utc" | "ut" => zone = Some(0),
                "est" | "edt" | "cst" | "cdt" | "mst" | "mdt" | "pst" | "pdt" => {
                    let hours = [5, 4, 6, 5, 7, 6, 8, 7][["est", "edt", "cst", "cdt", "mst", "mdt", "pst", "pdt"]
                        .iter()
                        .position(|z| *z == word)
                        .unwrap()];
                    zone = Some(-hours * 60);
                }
                _ if word.len() >= 3 && MONTHS.iter().any(|m| word.starts_with(m)) => {
                    month_name = MONTHS.iter().position(|m| word.starts_with(m)).map(|i| i as u32 + 1);
                }
                _ if word.len() >= 3 && WEEKDAYS.iter().any(|d| word.starts_with(d)) => {}
                _ => return f64::NAN,
            }
        } else if c.is_ascii_digit() {
            let start = index;
            while index < chars.len() && chars[index].is_ascii_digit() {
                index += 1;
            }
            let digits: String = chars[start..index].iter().collect();
            let Ok(value) = digits.parse::<i64>() else { return f64::NAN };
            if index < chars.len() && chars[index] == ':' && time.is_none() {
                let mut parts = vec![value];
                while index < chars.len() && chars[index] == ':' && parts.len() < 3 {
                    index += 1;
                    let start = index;
                    while index < chars.len() && chars[index].is_ascii_digit() {
                        index += 1;
                    }
                    let Ok(part) = chars[start..index].iter().collect::<String>().parse() else {
                        return f64::NAN;
                    };
                    parts.push(part);
                }
                let mut milliseconds = 0;
                if index < chars.len() && chars[index] == '.' {
                    index += 1;
                    let start = index;
                    while index < chars.len() && chars[index].is_ascii_digit() {
                        index += 1;
                    }
                    let fraction: String = chars[start..index].iter().take(3).collect();
                    milliseconds = format!("{fraction:0<3}").parse().unwrap_or(0);
                }
                parts.resize(3, 0);
                time = Some([parts[0], parts[1], parts[2], milliseconds]);
            } else {
                numbers.push((value, digits.len()));
            }
        } else if (c == '+' || c == '-') && (time.is_some() || zone.is_some()) {
            // A numeric zone offset: `+hhmm` or `+hh:mm`.
            let sign = if c == '-' { -1 } else { 1 };
            index += 1;
            let start = index;
            while index < chars.len() && (chars[index].is_ascii_digit() || chars[index] == ':') {
                index += 1;
            }
            let digits: String = chars[start..index].iter().filter(|c| **c != ':').collect();
            let Ok(value) = digits.parse::<i64>() else { return f64::NAN };
            let minutes = if digits.len() <= 2 { value * 60 } else { value / 100 * 60 + value % 100 };
            zone = Some(sign * minutes);
        } else if matches!(c, ' ' | ',' | '/' | '-' | '.') {
            index += 1;
        } else {
            return f64::NAN;
        }
    }
    let (year, month, day) = match (month_name, numbers.as_slice()) {
        (Some(month), [(a, alen), (b, _)]) => {
            if *alen >= 3 || *a > 31 { (*a, month, *b) } else { (*b, month, *a) }
        }
        (Some(month), [(year, _)]) if *year > 31 => (*year, month, 1),
        (Some(month), [(day, _)]) => (2001, month, *day),
        (None, [(a, alen), (b, _), (c, _)]) => {
            // `YYYY/MM/DD`, otherwise `MM/DD/YYYY`.
            if *alen >= 3 || *a > 31 { (*a, *b as u32, *c) } else { (*c, *a as u32, *b) }
        }
        (None, [(a, _), (b, _)]) => (2001, *a as u32, *b),
        (None, [(0, _)]) => (2000, 1, 1),
        (None, [(a, _)]) if *a > 31 => (*a, 1, 1),
        (None, [(a, _)]) => (2001, *a as u32, 1),
        _ => return f64::NAN,
    };
    // Two-digit years follow the usual pivot (0-49 -> 20xx, 50-99 -> 19xx).
    let year = match year {
        0..=49 if numbers.iter().any(|(v, l)| *v == year && *l <= 2) => 2000 + year,
        50..=99 => 1900 + year,
        _ => year,
    };
    let [mut hours, minutes, seconds, milliseconds] = time.unwrap_or([0; 4]);
    if let Some(pm) = meridiem {
        if !(1..=12).contains(&hours) {
            return f64::NAN;
        }
        hours = hours % 12 + if pm { 12 } else { 0 };
    }
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=24).contains(&hours)
        || !(0..=59).contains(&minutes)
        || !(0..=59).contains(&seconds)
    {
        return f64::NAN;
    }
    match zone {
        Some(offset) => time_clip(
            (days_from_civil(year, month, 1) + day - 1) as f64 * 86_400_000.0
                + hours as f64 * 3_600_000.0
                + minutes as f64 * 60_000.0
                + seconds as f64 * 1_000.0
                + milliseconds as f64
                - offset as f64 * 60_000.0,
        ),
        None => timestamp_from_local_fields(
            year as f64,
            month as f64 - 1.0,
            day as f64,
            hours as f64,
            minutes as f64,
            seconds as f64,
            milliseconds as f64,
        ),
    }
}

#[no_mangle]
/// Parses `text` against the ECMA-262 "Date Time String Format" (a
/// restricted ISO 8601 profile: `YYYY`, `YYYY-MM`, or `YYYY-MM-DD`,
/// optionally followed by `THH:mm`, `THH:mm:ss`, or `THH:mm:ss.sss`, and
/// then an optional `Z` or `+HH:mm`/`-HH:mm` offset), returning the
/// resulting timestamp, matching `Date.parse` and the `Date(text)`
/// constructor overload. Other date string formats are implementation-
/// defined by the specification and are not supported here -- they parse
/// as `NaN` (`Invalid Date`) rather than being rejected at compile time,
/// matching a real engine encountering a format it doesn't recognize.
/// Out-of-range fields (an invalid day for the given month, including
/// leap years, or an hour/minute/second outside `0-23`/`0-59`) also parse
/// as `NaN`, since the specification does not roll these over the way
/// `Date.UTC`/the setters do. Date-only forms are UTC; date-time forms
/// without an offset use host-local time.
///
/// # Safety
/// `text` must be null or point to a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_date_parse(text: *const c_char) -> f64 {
    if text.is_null() {
        return f64::NAN;
    }
    let text = unsafe { thaw_arena::NativeStr::from_ptr(text) }.to_string_lossy();
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        regex::Regex::new(
            r"^([0-9]{4}|[+-][0-9]{6})(?:-([0-9]{2})(?:-([0-9]{2}))?)?(?:T([0-9]{2}):([0-9]{2})(?::([0-9]{2})(?:\.([0-9]+))?)?(Z|[+-][0-9]{2}:?[0-9]{2})?)?$",
        )
        .unwrap()
    });
    let Some(captures) = pattern.captures(&text) else {
        return parse_legacy_date(&text);
    };
    let field = |index: usize| -> Option<i64> { captures.get(index)?.as_str().parse().ok() };
    let year_text = captures.get(1).unwrap().as_str();
    if year_text == "-000000" {
        return f64::NAN;
    }
    let Some(year) = field(1) else { return f64::NAN };
    let month = field(2).unwrap_or(1) as u32;
    let day = field(3).unwrap_or(1) as u32;
    let hours = field(4).unwrap_or(0);
    let minutes = field(5).unwrap_or(0);
    let seconds = field(6).unwrap_or(0);
    let milliseconds = captures.get(7).map_or(0, |fraction| {
        // Only the first three fractional digits are significant.
        format!("{:0<3}", &fraction.as_str()[..fraction.as_str().len().min(3)])
            .parse()
            .unwrap_or(0)
    });
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day) // V8 rolls `2024-02-30` over into March.
        || !(0..=24).contains(&hours)
        || (hours == 24 && (minutes != 0 || seconds != 0 || milliseconds != 0))
        || !(0..=59).contains(&minutes)
        || !(0..=59).contains(&seconds)
    {
        return f64::NAN;
    }
    if let Some(offset) = captures.get(8) {
        let offset = offset.as_str().replace(':', "");
        if offset != "Z" {
            let offset_hours: i64 = offset[1..3].parse().unwrap();
            let offset_minutes: i64 = offset[3..5].parse().unwrap();
            if offset_hours > 23 || offset_minutes > 59 {
                return f64::NAN;
            }
        }
    }
    if captures.get(4).is_some() && captures.get(8).is_none() {
        return timestamp_from_local_fields(
            year as f64,
            month as f64 - 1.0,
            day as f64,
            hours as f64,
            minutes as f64,
            seconds as f64,
            milliseconds as f64,
        );
    }
    let day_count = days_from_civil(year, month, day) as f64;
    let mut timestamp = day_count * 86_400_000.0
        + hours as f64 * 3_600_000.0
        + minutes as f64 * 60_000.0
        + seconds as f64 * 1_000.0
        + milliseconds as f64;
    if let Some(offset) = captures.get(8) {
        let offset = offset.as_str().replace(':', "");
        if offset != "Z" {
            let sign = if offset.starts_with('-') { -1.0 } else { 1.0 };
            let offset_hours: f64 = offset[1..3].parse().unwrap();
            let offset_minutes: f64 = offset[3..5].parse().unwrap();
            timestamp -= sign * (offset_hours * 3_600_000.0 + offset_minutes * 60_000.0);
        }
    }
    time_clip(timestamp)
}

macro_rules! date_field_getter {
    ($name:ident, $field:ident) => {
        #[no_mangle]
        pub extern "C" fn $name(timestamp: f64) -> f64 {
            civil_from_timestamp(timestamp)
                .map(|fields| fields.$field as f64)
                .unwrap_or(f64::NAN)
        }
    };
}

date_field_getter!(thaw_date_get_full_year, year);
date_field_getter!(thaw_date_get_day, weekday);
date_field_getter!(thaw_date_get_hours, hours);
date_field_getter!(thaw_date_get_minutes, minutes);
date_field_getter!(thaw_date_get_seconds, seconds);
date_field_getter!(thaw_date_get_milliseconds, milliseconds);

macro_rules! local_date_field_getter {
    ($name:ident, $field:ident) => {
        #[no_mangle]
        pub extern "C" fn $name(timestamp: f64) -> f64 {
            local_civil_from_timestamp(timestamp)
                .map(|fields| fields.$field as f64)
                .unwrap_or(f64::NAN)
        }
    };
}

local_date_field_getter!(thaw_date_get_local_full_year, year);
local_date_field_getter!(thaw_date_get_local_day, weekday);
local_date_field_getter!(thaw_date_get_local_hours, hours);
local_date_field_getter!(thaw_date_get_local_minutes, minutes);
local_date_field_getter!(thaw_date_get_local_seconds, seconds);
local_date_field_getter!(thaw_date_get_local_milliseconds, milliseconds);

#[no_mangle]
/// `Date.prototype.getMonth`: 0-based, matching JavaScript (January is 0).
pub extern "C" fn thaw_date_get_month(timestamp: f64) -> f64 {
    civil_from_timestamp(timestamp)
        .map(|fields| (fields.month - 1) as f64)
        .unwrap_or(f64::NAN)
}

#[no_mangle]
/// `Date.prototype.getDate`: the 1-based day of the month.
pub extern "C" fn thaw_date_get_date(timestamp: f64) -> f64 {
    civil_from_timestamp(timestamp)
        .map(|fields| fields.day as f64)
        .unwrap_or(f64::NAN)
}

#[no_mangle]
pub extern "C" fn thaw_date_get_local_month(timestamp: f64) -> f64 {
    local_civil_from_timestamp(timestamp)
        .map(|fields| (fields.month - 1) as f64)
        .unwrap_or(f64::NAN)
}

#[no_mangle]
pub extern "C" fn thaw_date_get_local_date(timestamp: f64) -> f64 {
    local_civil_from_timestamp(timestamp)
        .map(|fields| fields.day as f64)
        .unwrap_or(f64::NAN)
}

#[no_mangle]
pub extern "C" fn thaw_date_get_month_for_full_year(timestamp: f64) -> f64 {
    civil_from_timestamp(timestamp)
        .map(|fields| (fields.month - 1) as f64)
        .unwrap_or(0.0)
}

#[no_mangle]
pub extern "C" fn thaw_date_get_date_for_full_year(timestamp: f64) -> f64 {
    civil_from_timestamp(timestamp)
        .map(|fields| fields.day as f64)
        .unwrap_or(1.0)
}

#[no_mangle]
pub extern "C" fn thaw_date_get_local_month_for_full_year(timestamp: f64) -> f64 {
    local_civil_from_timestamp(timestamp)
        .map(|fields| (fields.month - 1) as f64)
        .unwrap_or(0.0)
}

#[no_mangle]
pub extern "C" fn thaw_date_get_local_date_for_full_year(timestamp: f64) -> f64 {
    local_civil_from_timestamp(timestamp)
        .map(|fields| fields.day as f64)
        .unwrap_or(1.0)
}

#[no_mangle]
pub extern "C" fn thaw_date_get_timezone_offset(timestamp: f64) -> f64 {
    let Some(fields) = local_civil_from_timestamp(timestamp) else {
        return f64::NAN;
    };
    let utc_seconds = (timestamp.floor() as i64).div_euclid(1000);
    let local_seconds = days_from_civil(fields.year, fields.month, fields.day) * 86_400
        + fields.hours as i64 * 3_600
        + fields.minutes as i64 * 60
        + fields.seconds as i64;
    ((utc_seconds - local_seconds) / 60) as f64
}

#[no_mangle]
/// Renders `timestamp` as an ISO 8601 / RFC 3339 string with millisecond
/// precision and a `Z` (UTC) offset, matching `Date.prototype.toISOString`.
/// Returns a null pointer for a non-finite timestamp (to be reported as a
/// `RangeError: Invalid time value`, matching the specification).
///
/// # Safety
/// The returned pointer, if non-null, is arena-allocated and must not be
/// freed by the caller.
pub extern "C" fn thaw_date_to_iso_string(timestamp: f64) -> *const c_char {
    let Some(fields) = civil_from_timestamp(timestamp) else {
        return std::ptr::null();
    };
    let CivilDateTime {
        year,
        month,
        day,
        hours,
        minutes,
        seconds,
        milliseconds,
        ..
    } = fields;
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.abs())
    };
    let text = format!(
        "{year}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{milliseconds:03}Z"
    );
    arena_c_string(&text).map_or(std::ptr::null(), |value| value.cast())
}

const WEEKDAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The date portion shared by `toDateString` and `toString`: `"Www Mmm
/// dd yyyy"`.
fn date_string_part(fields: &CivilDateTime) -> String {
    format!(
        "{} {} {:02} {:04}",
        WEEKDAY_NAMES[fields.weekday as usize],
        MONTH_NAMES[(fields.month - 1) as usize],
        fields.day,
        fields.year
    )
}

/// The local time portion shared by `toTimeString` and `toString`.
fn time_string_part(timestamp: f64, fields: &CivilDateTime) -> String {
    let utc_seconds = (timestamp.floor() as i64).div_euclid(1000);
    let local_seconds = days_from_civil(fields.year, fields.month, fields.day) * 86_400
        + fields.hours as i64 * 3_600
        + fields.minutes as i64 * 60
        + fields.seconds as i64;
    let offset_minutes = (local_seconds - utc_seconds) / 60;
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let offset_minutes = offset_minutes.abs();
    let zone = if offset_minutes == 0 {
        "Coordinated Universal Time"
    } else {
        let seconds = utc_seconds as libc::time_t;
        let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
        let result = unsafe { crate::sys::localtime_r(&seconds, local.as_mut_ptr()) };
        if result.is_null() {
            ""
        } else {
            #[allow(unused_variables)]
            let local = unsafe { local.assume_init() };
            #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
            {
                if local.tm_zone.is_null() {
                    ""
                } else {
                    unsafe { CStr::from_ptr(local.tm_zone) }.to_str().unwrap_or("")
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
            {
                ""
            }
        }
    };
    let zone = zone_long_name(zone);
    format!(
        "{:02}:{:02}:{:02} GMT{sign}{:02}{:02} ({zone})",
        fields.hours,
        fields.minutes,
        fields.seconds,
        offset_minutes / 60,
        offset_minutes % 60,
    )
}

/// V8 prints the long zone name; only the common ones are tabulated (the runtime cannot link thaw-intl),
/// others fall back to the abbreviation.
// ponytail: table mirrors thaw-js date.rs zone_long_name; real CLDR names would need a runtime-side data copy
fn zone_long_name(abbrev: &str) -> &str {
    match abbrev {
        "UTC" | "Z" => "Coordinated Universal Time",
        "GMT" => "Greenwich Mean Time",
        "JST" => "Japan Standard Time",
        "KST" => "Korean Standard Time",
        "IST" => "India Standard Time",
        "CET" => "Central European Standard Time",
        "CEST" => "Central European Summer Time",
        "EET" => "Eastern European Standard Time",
        "EEST" => "Eastern European Summer Time",
        "BST" => "British Summer Time",
        "EST" => "Eastern Standard Time",
        "EDT" => "Eastern Daylight Time",
        "CST" => "Central Standard Time",
        "CDT" => "Central Daylight Time",
        "MST" => "Mountain Standard Time",
        "MDT" => "Mountain Daylight Time",
        "PST" => "Pacific Standard Time",
        "PDT" => "Pacific Daylight Time",
        other => other,
    }
}

fn arena_c_string_or_invalid_date(text: Option<String>) -> *const c_char {
    let text = text.unwrap_or_else(|| "Invalid Date".to_string());
    arena_c_string(&text).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// `Date.prototype.toDateString`: `"Www Mmm dd yyyy"`, or the literal
/// string `"Invalid Date"` for a non-finite timestamp (unlike
/// `toISOString`, this does not signal failure with a null pointer --
/// there is nothing for the generated code to check and throw on).
pub extern "C" fn thaw_date_to_date_string(timestamp: f64) -> *const c_char {
    arena_c_string_or_invalid_date(
        local_civil_from_timestamp(timestamp).map(|fields| date_string_part(&fields)),
    )
}

#[no_mangle]
/// `Date.prototype.toTimeString`: `"hh:mm:ss GMT+0000 (Coordinated
/// Universal Time)"` (there is no host timezone database, so this is
/// always UTC's offset and name), or `"Invalid Date"`.
pub extern "C" fn thaw_date_to_time_string(timestamp: f64) -> *const c_char {
    arena_c_string_or_invalid_date(
        local_civil_from_timestamp(timestamp).map(|fields| time_string_part(timestamp, &fields)),
    )
}

#[no_mangle]
/// `Date.prototype.toString`: the date and time portions joined by a
/// space, or `"Invalid Date"`.
pub extern "C" fn thaw_date_to_string(timestamp: f64) -> *const c_char {
    arena_c_string_or_invalid_date(
        local_civil_from_timestamp(timestamp).map(|fields| {
            format!(
                "{} {}",
                date_string_part(&fields),
                time_string_part(timestamp, &fields)
            )
        }),
    )
}

#[no_mangle]
/// `Date.prototype.toUTCString`: the RFC 7231 `IMF-fixdate`-shaped format
/// `Date.prototype.toUTCString` actually specifies, `"Www, dd Mmm yyyy
/// hh:mm:ss GMT"`, or `"Invalid Date"`.
pub extern "C" fn thaw_date_to_utc_string(timestamp: f64) -> *const c_char {
    arena_c_string_or_invalid_date(civil_from_timestamp(timestamp).map(|fields| {
        format!(
            "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
            WEEKDAY_NAMES[fields.weekday as usize],
            fields.day,
            MONTH_NAMES[(fields.month - 1) as usize],
            fields.year,
            fields.hours,
            fields.minutes,
            fields.seconds
        )
    }))
}

#[no_mangle]
/// `Date.prototype.setFullYear`: `year`, `month` (0-based) and `date` are
/// always explicit here -- the generated code fills in an omitted trailing
/// argument by reading the receiver's current value first, matching how
/// the specification consults `MonthFromTime`/`DateFromTime`. Returns the
/// new timestamp, which the caller assigns back into the receiver.
pub extern "C" fn thaw_date_set_full_year(timestamp: f64, year: f64, month: f64, date: f64) -> f64 {
    let fields = civil_for_full_year_setter(timestamp);
    time_clip(make_date(make_day(year, month, date), time_within_day_ms(&fields)))
}

#[no_mangle]
/// `Date.prototype.setMonth`: `month` is 0-based; `year` is always taken
/// from the receiver's current value (there is no `setYear`-style year
/// override here).
pub extern "C" fn thaw_date_set_month(timestamp: f64, month: f64, date: f64) -> f64 {
    let Some(fields) = civil_from_timestamp(timestamp) else {
        return f64::NAN;
    };
    time_clip(make_date(
        make_day(fields.year as f64, month, date),
        time_within_day_ms(&fields),
    ))
}

#[no_mangle]
/// `Date.prototype.setDate`: the 1-based day of the month, replacing only
/// that field of the receiver's current value.
pub extern "C" fn thaw_date_set_date(timestamp: f64, date: f64) -> f64 {
    let Some(fields) = civil_from_timestamp(timestamp) else {
        return f64::NAN;
    };
    time_clip(make_date(
        make_day(fields.year as f64, (fields.month - 1) as f64, date),
        time_within_day_ms(&fields),
    ))
}

#[no_mangle]
/// `Date.prototype.setHours`: `hours`, `minutes`, `seconds` and
/// `milliseconds` are always explicit here, following the same
/// fill-in-from-the-current-value convention as `setFullYear`.
pub extern "C" fn thaw_date_set_hours(
    timestamp: f64,
    hours: f64,
    minutes: f64,
    seconds: f64,
    milliseconds: f64,
) -> f64 {
    let Some(fields) = civil_from_timestamp(timestamp) else {
        return f64::NAN;
    };
    let day = days_from_civil(fields.year, fields.month, fields.day) as f64;
    if !hours.is_finite() || !minutes.is_finite() || !seconds.is_finite() || !milliseconds.is_finite() {
        return f64::NAN;
    }
    time_clip(make_date(
        day,
        hours.trunc() * 3_600_000.0
            + minutes.trunc() * 60_000.0
            + seconds.trunc() * 1_000.0
            + milliseconds.trunc(),
    ))
}

#[no_mangle]
/// `Date.prototype.setMinutes`: the receiver's current hour is kept;
/// `minutes`, `seconds` and `milliseconds` are always explicit here.
pub extern "C" fn thaw_date_set_minutes(
    timestamp: f64,
    minutes: f64,
    seconds: f64,
    milliseconds: f64,
) -> f64 {
    let Some(fields) = civil_from_timestamp(timestamp) else {
        return f64::NAN;
    };
    let day = days_from_civil(fields.year, fields.month, fields.day) as f64;
    if !minutes.is_finite() || !seconds.is_finite() || !milliseconds.is_finite() {
        return f64::NAN;
    }
    time_clip(make_date(
        day,
        fields.hours as f64 * 3_600_000.0
            + minutes.trunc() * 60_000.0
            + seconds.trunc() * 1_000.0
            + milliseconds.trunc(),
    ))
}

#[no_mangle]
/// `Date.prototype.setSeconds`: the receiver's current hour and minute are
/// kept; `seconds` and `milliseconds` are always explicit here.
pub extern "C" fn thaw_date_set_seconds(timestamp: f64, seconds: f64, milliseconds: f64) -> f64 {
    let Some(fields) = civil_from_timestamp(timestamp) else {
        return f64::NAN;
    };
    let day = days_from_civil(fields.year, fields.month, fields.day) as f64;
    if !seconds.is_finite() || !milliseconds.is_finite() {
        return f64::NAN;
    }
    time_clip(make_date(
        day,
        fields.hours as f64 * 3_600_000.0
            + fields.minutes as f64 * 60_000.0
            + seconds.trunc() * 1_000.0
            + milliseconds.trunc(),
    ))
}

#[no_mangle]
/// `Date.prototype.setMilliseconds`: the receiver's current hour, minute
/// and second are kept.
pub extern "C" fn thaw_date_set_milliseconds(timestamp: f64, milliseconds: f64) -> f64 {
    let Some(fields) = civil_from_timestamp(timestamp) else {
        return f64::NAN;
    };
    if !milliseconds.is_finite() {
        return f64::NAN;
    }
    time_clip(make_date(
        days_from_civil(fields.year, fields.month, fields.day) as f64,
        fields.hours as f64 * 3_600_000.0
            + fields.minutes as f64 * 60_000.0
            + fields.seconds as f64 * 1_000.0
            + milliseconds.trunc(),
    ))
}

#[no_mangle]
pub extern "C" fn thaw_date_set_local_full_year(
    timestamp: f64,
    year: f64,
    month: f64,
    date: f64,
) -> f64 {
    let Some(fields) = local_civil_for_setter(timestamp, true) else {
        return f64::NAN;
    };
    timestamp_from_local_fields(
        year,
        month,
        date,
        fields.hours as f64,
        fields.minutes as f64,
        fields.seconds as f64,
        fields.milliseconds as f64,
    )
}

#[no_mangle]
pub extern "C" fn thaw_date_set_local_month(timestamp: f64, month: f64, date: f64) -> f64 {
    let Some(fields) = local_civil_for_setter(timestamp, false) else {
        return f64::NAN;
    };
    timestamp_from_local_fields(
        fields.year as f64,
        month,
        date,
        fields.hours as f64,
        fields.minutes as f64,
        fields.seconds as f64,
        fields.milliseconds as f64,
    )
}

#[no_mangle]
pub extern "C" fn thaw_date_set_local_date(timestamp: f64, date: f64) -> f64 {
    let Some(fields) = local_civil_for_setter(timestamp, false) else {
        return f64::NAN;
    };
    timestamp_from_local_fields(
        fields.year as f64,
        (fields.month - 1) as f64,
        date,
        fields.hours as f64,
        fields.minutes as f64,
        fields.seconds as f64,
        fields.milliseconds as f64,
    )
}

#[no_mangle]
pub extern "C" fn thaw_date_set_local_hours(
    timestamp: f64,
    hours: f64,
    minutes: f64,
    seconds: f64,
    milliseconds: f64,
) -> f64 {
    let Some(fields) = local_civil_for_setter(timestamp, false) else {
        return f64::NAN;
    };
    timestamp_from_local_fields(
        fields.year as f64,
        (fields.month - 1) as f64,
        fields.day as f64,
        hours,
        minutes,
        seconds,
        milliseconds,
    )
}

#[no_mangle]
pub extern "C" fn thaw_date_set_local_minutes(
    timestamp: f64,
    minutes: f64,
    seconds: f64,
    milliseconds: f64,
) -> f64 {
    let Some(fields) = local_civil_for_setter(timestamp, false) else {
        return f64::NAN;
    };
    timestamp_from_local_fields(
        fields.year as f64,
        (fields.month - 1) as f64,
        fields.day as f64,
        fields.hours as f64,
        minutes,
        seconds,
        milliseconds,
    )
}

#[no_mangle]
pub extern "C" fn thaw_date_set_local_seconds(
    timestamp: f64,
    seconds: f64,
    milliseconds: f64,
) -> f64 {
    let Some(fields) = local_civil_for_setter(timestamp, false) else {
        return f64::NAN;
    };
    timestamp_from_local_fields(
        fields.year as f64,
        (fields.month - 1) as f64,
        fields.day as f64,
        fields.hours as f64,
        fields.minutes as f64,
        seconds,
        milliseconds,
    )
}

#[no_mangle]
pub extern "C" fn thaw_date_set_local_milliseconds(timestamp: f64, milliseconds: f64) -> f64 {
    let Some(fields) = local_civil_for_setter(timestamp, false) else {
        return f64::NAN;
    };
    timestamp_from_local_fields(
        fields.year as f64,
        (fields.month - 1) as f64,
        fields.day as f64,
        fields.hours as f64,
        fields.minutes as f64,
        fields.seconds as f64,
        milliseconds,
    )
}

#[cfg(test)]
mod date_native_tests {
    use super::*;

    // Only this test touches the process-wide mock cell; it always clears it before returning.
    #[test]
    fn mock_clock_set_overrides_date_now_then_clear_restores_wall_clock() {
        thaw_mock_clock_set(1000.0);
        assert_eq!(thaw_date_now(), 1000.0);
        thaw_mock_clock_set(-5.5);
        assert_eq!(thaw_date_now(), -5.5);
        thaw_mock_clock_clear();
        let real = thaw_date_now();
        assert!(real > 1.6e12, "real clock after clear, got {real}");
    }

    #[test]
    fn epoch_is_1970_01_01_thursday() {
        assert_eq!(
            civil_from_timestamp(0.0),
            Some(CivilDateTime {
                year: 1970,
                month: 1,
                day: 1,
                weekday: 4,
                hours: 0,
                minutes: 0,
                seconds: 0,
                milliseconds: 0,
            })
        );
    }

    #[test]
    fn matches_known_timestamp() {
        assert_eq!(
            civil_from_timestamp(1_704_067_200_000.0),
            Some(CivilDateTime {
                year: 2024,
                month: 1,
                day: 1,
                weekday: 1,
                hours: 0,
                minutes: 0,
                seconds: 0,
                milliseconds: 0,
            })
        );
    }

    #[test]
    fn handles_pre_epoch_timestamps() {
        assert_eq!(
            civil_from_timestamp(-86_400_000.0 + 500.0),
            Some(CivilDateTime {
                year: 1969,
                month: 12,
                day: 31,
                weekday: 3,
                hours: 0,
                minutes: 0,
                seconds: 0,
                milliseconds: 500,
            })
        );
    }

    #[test]
    fn non_finite_timestamps_are_none() {
        assert_eq!(civil_from_timestamp(f64::NAN), None);
        assert_eq!(civil_from_timestamp(f64::INFINITY), None);
    }

    #[test]
    fn days_from_civil_round_trips_civil_from_days() {
        for days in [-800_000_i64, -1, 0, 1, 19_723, 730_000] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days, "days={days}");
        }
    }

    #[test]
    fn set_month_rolls_overflow_into_next_year() {
        let jan_1_2024 = 1_704_067_200_000.0;
        // December (month index 11) of the same year.
        assert_eq!(
            thaw_date_set_month(jan_1_2024, 11.0, 1.0),
            days_from_civil(2024, 12, 1) as f64 * 86_400_000.0
        );
        // Month index 12 (one past December) rolls into next January.
        assert_eq!(
            thaw_date_set_month(jan_1_2024, 12.0, 1.0),
            days_from_civil(2025, 1, 1) as f64 * 86_400_000.0
        );
    }

    #[test]
    fn set_date_zero_moves_to_last_day_of_previous_month() {
        let mar_15_2024 = days_from_civil(2024, 3, 15) as f64 * 86_400_000.0;
        // 2024 is a leap year, so day 0 of March is February 29th.
        assert_eq!(
            thaw_date_set_date(mar_15_2024, 0.0),
            days_from_civil(2024, 2, 29) as f64 * 86_400_000.0
        );
    }

    #[test]
    fn set_hours_overflow_rolls_into_next_day() {
        let midnight = days_from_civil(2024, 1, 1) as f64 * 86_400_000.0;
        assert_eq!(
            thaw_date_set_hours(midnight, 25.0, 0.0, 0.0, 0.0),
            days_from_civil(2024, 1, 2) as f64 * 86_400_000.0 + 3_600_000.0
        );
    }

    #[test]
    fn only_full_year_setter_recovers_an_invalid_receiver() {
        assert_eq!(
            thaw_date_set_full_year(f64::NAN, 2000.0, 0.0, 1.0),
            days_from_civil(2000, 1, 1) as f64 * 86_400_000.0
        );
        assert!(thaw_date_set_milliseconds(f64::NAN, 500.0).is_nan());
    }

    #[test]
    fn setters_propagate_nan_argument() {
        assert!(thaw_date_set_full_year(0.0, f64::NAN, 0.0, 1.0).is_nan());
        assert!(thaw_date_set_milliseconds(0.0, f64::NAN).is_nan());
    }

    #[test]
    fn to_iso_string_formats_and_rejects_nan() {
        let text = unsafe { CStr::from_ptr(thaw_date_to_iso_string(1_704_067_200_500.0)) }
            .to_str()
            .unwrap();
        assert_eq!(text, "2024-01-01T00:00:00.500Z");
        assert!(thaw_date_to_iso_string(f64::NAN).is_null());
    }

    fn text_of(pointer: *const c_char) -> String {
        unsafe { CStr::from_ptr(pointer) }.to_str().unwrap().to_string()
    }

    #[test]
    fn formats_utc_string() {
        // 2024-01-01T00:00:00.500Z is a Monday.
        let timestamp = 1_704_067_200_500.0;
        assert_eq!(
            text_of(thaw_date_to_utc_string(timestamp)),
            "Mon, 01 Jan 2024 00:00:00 GMT"
        );
    }

    #[test]
    fn formatting_functions_report_invalid_date_for_nan() {
        assert_eq!(text_of(thaw_date_to_date_string(f64::NAN)), "Invalid Date");
        assert_eq!(text_of(thaw_date_to_time_string(f64::NAN)), "Invalid Date");
        assert_eq!(text_of(thaw_date_to_string(f64::NAN)), "Invalid Date");
        assert_eq!(text_of(thaw_date_to_utc_string(f64::NAN)), "Invalid Date");
    }

    fn parse(text: &str) -> f64 {
        let text = CString::new(text).unwrap();
        unsafe { thaw_date_parse(text.as_ptr()) }
    }

    #[test]
    fn date_utc_matches_known_timestamp() {
        assert_eq!(
            thaw_date_utc(2024.0, 0.0, 1.0, 0.0, 0.0, 0.0, 500.0),
            1_704_067_200_500.0
        );
    }

    #[test]
    fn date_utc_applies_two_digit_year_quirk() {
        assert_eq!(
            thaw_date_utc(70.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0),
            thaw_date_utc(1970.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn rejects_unicode_digits_and_embedded_nul() {
        assert!(parse("٢٠٢٤-01-01").is_nan());
        let bytes = b"2024-01-01\0invalid\0";
        let pointer = bytes.as_ptr().cast();
        unsafe { thaw_arena::thaw_string_register(pointer, bytes.len() - 1) };
        assert!(unsafe { thaw_date_parse(pointer) }.is_nan());
    }

    #[test]
    fn time_clip_normalizes_negative_zero_and_huge_year() {
        assert_eq!(1.0 / thaw_date_time_clip(-0.5), f64::INFINITY);
        assert!(thaw_date_utc(1e20, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0).is_nan());
    }

    #[test]
    fn parses_full_iso_string_round_trip() {
        assert_eq!(parse("2024-01-01T00:00:00.500Z"), 1_704_067_200_500.0);
    }

    #[test]
    fn parses_date_only_forms_as_utc() {
        assert_eq!(parse("2024-01-01"), 1_704_067_200_000.0);
        assert_eq!(parse("2024-01"), 1_704_067_200_000.0);
        assert_eq!(parse("2024"), 1_704_067_200_000.0);
    }

    #[test]
    fn parses_timezone_offset() {
        // +05:00 is 5 hours ahead of UTC, so the UTC instant is 5 hours earlier.
        assert_eq!(
            parse("2024-01-01T05:00:00+05:00"),
            1_704_067_200_000.0
        );
    }

    #[test]
    fn rejects_invalid_calendar_fields_without_rolling_over() {
        // V8 accepts day 1-31 in any month and rolls it over.
        assert_eq!(parse("2024-02-30"), parse("2024-03-01"));
        assert_eq!(parse("2023-02-29"), parse("2023-03-01"));
        assert!(parse("2024-02-32").is_nan());
        assert!(parse("2024-01-00").is_nan());
        assert!(parse("2024-13-01").is_nan());
        assert!(parse("2024-01-01T24:00:01").is_nan());
    }

    #[test]
    fn parses_legacy_formats_like_v8() {
        assert_eq!(parse("01/01/2024"), parse("2024-01-01T00:00:00"));
        assert_eq!(parse("Jan 1, 2024 10:00 PM"), parse("2024-01-01T22:00:00"));
        assert_eq!(parse("12/25/2024 10:30 +0530"), parse("2024-12-25T05:00:00Z"));
        assert_eq!(parse("Jan 1 2024 10:00 PST"), parse("2024-01-01T18:00:00Z"));
        assert_eq!(parse("2024-01-01T10:00:00+0530"), parse("2024-01-01T04:30:00Z"));
        assert!(parse("13/01/2024").is_nan());
    }

    #[test]
    fn rejects_unrecognized_formats() {
        assert!(parse("not a date").is_nan());
        assert!(parse("").is_nan());
        assert!(parse("12:00").is_nan());
        assert!(parse("Foo 1 2024").is_nan());
    }
}
