//! The calendar arithmetic of `Date`, on time values in milliseconds (ECMA-262 21.4.1).

const DAY: f64 = 86_400_000.0;

/// Days from 1970-01-01 to the first of `month` (0-based) of `year`.
fn days_to_month(year: i64, month: i64) -> i64 {
    // count in years that start in March, so the leap day comes last
    let (y, m) = if month < 2 {
        (year - 1, month + 10)
    } else {
        (year, month - 3 + 1)
    };
    let era = y.div_euclid(400);
    let of_era = y.rem_euclid(400);
    let day_of_year = (153 * m + 2) / 5;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + day_of_year - 719_468
}

/// `[year, month, date, hours, minutes, seconds, milliseconds, weekday]` of a finite time value.
pub(crate) fn parts(t: f64) -> [f64; 8] {
    // a time value is a whole number of milliseconds: integers are cheaper than `fmod`
    let ms = t.floor() as i64;
    let day = ms.div_euclid(DAY as i64);
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let day_of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let m = (5 * day_of_year + 2) / 153;
    let date = day_of_year - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 2 } else { m - 10 };
    let year = year_of_era + era * 400 + i64::from(month < 2);
    let time = ms.rem_euclid(DAY as i64);
    [
        year as f64,
        month as f64,
        date as f64,
        (time / 3_600_000) as f64,
        (time / 60_000 % 60) as f64,
        (time / 1000 % 60) as f64,
        (time % 1000) as f64,
        (day + 4).rem_euclid(7) as f64,
    ]
}

/// `MakeDate(MakeDay(..), MakeTime(..))`, or NaN.
pub(crate) fn make(fields: [f64; 7]) -> f64 {
    if fields.iter().any(|f| !f.is_finite()) {
        return f64::NAN;
    }
    let [year, month, date, hours, minutes, seconds, ms] = fields.map(f64::trunc);
    let year = year + (month / 12.0).floor();
    // far outside what a time value can hold
    if year.abs() > 1e6 {
        return f64::NAN;
    }
    let month = month.rem_euclid(12.0);
    let day = days_to_month(year as i64, month as i64) as f64 + date - 1.0;
    day * DAY + (hours * 3_600_000.0 + minutes * 60_000.0 + seconds * 1000.0 + ms)
}

#[cfg(unix)]
pub(crate) fn offset_minutes(ms: f64) -> Option<f64> {
    use std::cell::Cell;
    // by quarter hour, for programs that move among a few dates
    thread_local!(static SEEN: [Cell<Option<(libc::time_t, f64)>>; 64] = const { [const { Cell::new(None) }; 64] });
    let seconds = (ms / 1000.0).floor() as libc::time_t;
    // zones change their offset on a quarter of an hour, and glibc reads the zone's rule again on every call
    // ponytail: `TZ` cannot change while a program runs
    let quarter = seconds.div_euclid(900);
    // days apart are 96 quarters apart: mix the day in
    let at = (quarter ^ (quarter >> 6)).rem_euclid(64) as usize;
    if let Some((_, offset)) = SEEN.with(|s| s[at].get()).filter(|(q, _)| *q == quarter) {
        return Some(offset);
    }
    // SAFETY: both pointers are to locals; `localtime_r` fills `parts` or returns null.
    let offset = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        (!libc::localtime_r(&seconds, &mut parts).is_null()).then(|| parts.tm_gmtoff as f64 / 60.0)
    }?;
    SEEN.with(|s| s[at].set(Some((quarter, offset))));
    Some(offset)
}

#[cfg(not(unix))]
pub(crate) fn offset_minutes(_: f64) -> Option<f64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_goes_to_parts_and_back() {
        for day in (-1_000_000..1_000_000).step_by(17) {
            let t = day as f64 * DAY + 3_723_004.0;
            let p = parts(t);
            assert_eq!(make([p[0], p[1], p[2], p[3], p[4], p[5], p[6]]), t, "{day}");
        }
        assert_eq!(parts(0.0), [1970.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 4.0]);
        assert_eq!(
            parts(make([2024.0, 1.0, 29.0, 0.0, 0.0, 0.0, 0.0]))[2],
            29.0
        );
    }
}
