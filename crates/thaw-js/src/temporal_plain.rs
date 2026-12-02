//! Natives for PlainTime / PlainDate / PlainDateTime (see `temporal.rs`). Encodings: time "h,mi,s,ms,us,ns",
//! date "isoY,isoM,isoD,calendar", date-time "isoY,isoM,isoD,h,mi,s,ms,us,ns,calendar". `""` is an absent field.

use super::{
    difference, dur_from, dur_str, int, range, rounding, terr, to_string_opts, with_provider, Res,
};
use std::str::FromStr;
use temporal_rs::fields::CalendarFields;
use temporal_rs::options::{DisplayCalendar, Overflow};
use temporal_rs::partial::{PartialDate, PartialDateTime, PartialTime};
use temporal_rs::{Calendar, MonthCode, PlainDate, PlainDateTime, PlainTime, TimeZone};
use tinystr::TinyAsciiStr;

pub(super) fn opt<T: FromStr>(s: &str) -> Res<Option<T>> {
    if s.is_empty() {
        Ok(None)
    } else {
        int(s).map(Some)
    }
}

pub(super) fn overflow(s: &str) -> Res<Option<Overflow>> {
    if s.is_empty() {
        return Ok(None);
    }
    Overflow::from_str(s)
        .map(Some)
        .or_else(|_| range("invalid overflow"))
}

pub(super) fn cal(s: &str) -> Res<Calendar> {
    Calendar::from_str(s).map_err(terr)
}

pub(super) fn time_from(s: &str) -> Res<PlainTime> {
    let f: Vec<&str> = s.split(',').collect();
    if f.len() != 6 {
        return range("bad time");
    }
    PlainTime::try_new(
        int(f[0])?,
        int(f[1])?,
        int(f[2])?,
        int(f[3])?,
        int(f[4])?,
        int(f[5])?,
    )
    .map_err(terr)
}

pub(super) fn time_str(t: &PlainTime) -> String {
    format!(
        "{},{},{},{},{},{}",
        t.hour(),
        t.minute(),
        t.second(),
        t.millisecond(),
        t.microsecond(),
        t.nanosecond()
    )
}

pub(super) fn date_from(s: &str) -> Res<PlainDate> {
    let f: Vec<&str> = s.splitn(4, ',').collect();
    if f.len() != 4 {
        return range("bad date");
    }
    PlainDate::try_new(int(f[0])?, int(f[1])?, int(f[2])?, cal(f[3])?).map_err(terr)
}

pub(super) fn date_str(d: &PlainDate) -> String {
    format!(
        "{},{},{},{}",
        d.iso_year(),
        d.iso_month(),
        d.iso_day(),
        d.calendar().identifier()
    )
}

pub(super) fn dt_from(s: &str) -> Res<PlainDateTime> {
    let f: Vec<&str> = s.splitn(10, ',').collect();
    if f.len() != 10 {
        return range("bad date-time");
    }
    PlainDateTime::try_new(
        int(f[0])?,
        int(f[1])?,
        int(f[2])?,
        int(f[3])?,
        int(f[4])?,
        int(f[5])?,
        int(f[6])?,
        int(f[7])?,
        int(f[8])?,
        cal(f[9])?,
    )
    .map_err(terr)
}

pub(super) fn dt_str(d: &PlainDateTime) -> String {
    format!(
        "{},{},{},{},{},{},{},{},{},{}",
        d.iso_year(),
        d.iso_month(),
        d.iso_day(),
        d.hour(),
        d.minute(),
        d.second(),
        d.millisecond(),
        d.microsecond(),
        d.nanosecond(),
        d.calendar().identifier()
    )
}

/// `[era, eraYear, year, month, monthCode, day]`
pub(super) fn cal_fields(a: &[String]) -> Res<CalendarFields> {
    let mut f = CalendarFields::new();
    if !a[0].is_empty() {
        f.era = Some(TinyAsciiStr::try_from_str(&a[0]).or_else(|_| range("invalid era"))?);
    }
    f.era_year = opt(&a[1])?;
    f.year = opt(&a[2])?;
    f.month = opt(&a[3])?;
    if !a[4].is_empty() {
        f.month_code = Some(MonthCode::from_str(&a[4]).map_err(terr)?);
    }
    f.day = opt(&a[5])?;
    Ok(f)
}

/// `[hour, minute, second, millisecond, microsecond, nanosecond]`
pub(super) fn part_time(a: &[String]) -> Res<PartialTime> {
    Ok(PartialTime {
        hour: opt(&a[0])?,
        minute: opt(&a[1])?,
        second: opt(&a[2])?,
        millisecond: opt(&a[3])?,
        microsecond: opt(&a[4])?,
        nanosecond: opt(&a[5])?,
    })
}

pub(super) fn date_get(d: &PlainDate, prop: &str) -> String {
    let n = |v: u64| v.to_string();
    let o = |v: Option<String>| v.unwrap_or_default();
    match prop {
        "year" => d.year().to_string(),
        "month" => n(d.month() as u64),
        "monthCode" => d.month_code().as_str().to_string(),
        "day" => n(d.day() as u64),
        "dayOfWeek" => n(d.day_of_week() as u64),
        "dayOfYear" => n(d.day_of_year() as u64),
        "weekOfYear" => o(d.week_of_year().map(|v| v.to_string())),
        "yearOfWeek" => o(d.year_of_week().map(|v| v.to_string())),
        "daysInWeek" => n(d.days_in_week() as u64),
        "daysInMonth" => n(d.days_in_month() as u64),
        "daysInYear" => n(d.days_in_year() as u64),
        "monthsInYear" => n(d.months_in_year() as u64),
        "inLeapYear" => d.in_leap_year().to_string(),
        "era" => o(d.era().map(|v| v.to_string())),
        "eraYear" => o(d.era_year().map(|v| v.to_string())),
        _ => String::new(),
    }
}

fn tz(a: &str) -> Res<TimeZone> {
    with_provider(|p| TimeZone::try_from_str_with_provider(a, p).map_err(terr))
}

fn display_cal(s: &str) -> Res<DisplayCalendar> {
    DisplayCalendar::from_str(s).or_else(|_| range("invalid calendarName"))
}

pub(super) fn op(name: &str, a: &[String]) -> Option<Res<String>> {
    let x = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
    let r: Res<String> = (|| {
        Ok(match name {
            // ---- PlainTime ----
            "t_new" => time_str(&time_from(&a.join(","))?),
            "t_fields" => time_str(
                &PlainTime::from_partial(part_time(&a[1..])?, overflow(x(0))?).map_err(terr)?,
            ),
            "t_parse" => time_str(&PlainTime::from_utf8(x(0).as_bytes()).map_err(terr)?),
            "t_with" => time_str(
                &time_from(x(0))?
                    .with(part_time(&a[2..])?, overflow(x(1))?)
                    .map_err(terr)?,
            ),
            "t_add" => time_str(&time_from(x(0))?.add(&dur_from(x(1))?).map_err(terr)?),
            "t_sub" => time_str(&time_from(x(0))?.subtract(&dur_from(x(1))?).map_err(terr)?),
            "t_until" => dur_str(
                &time_from(x(0))?
                    .until(&time_from(x(1))?, difference(&a[2..])?)
                    .map_err(terr)?,
            ),
            "t_since" => dur_str(
                &time_from(x(0))?
                    .since(&time_from(x(1))?, difference(&a[2..])?)
                    .map_err(terr)?,
            ),
            "t_round" => time_str(&time_from(x(0))?.round(rounding(&a[1..])?).map_err(terr)?),
            "t_cmp" => {
                let (p, q) = (time_from(x(0))?, time_from(x(1))?);
                let k = |t: &PlainTime| {
                    (
                        t.hour(),
                        t.minute(),
                        t.second(),
                        t.millisecond(),
                        t.microsecond(),
                        t.nanosecond(),
                    )
                };
                (k(&p).cmp(&k(&q)) as i8).to_string()
            }
            "t_str" => time_from(x(0))?
                .to_ixdtf_string(to_string_opts(&a[1..])?)
                .map_err(terr)?,
            // ---- PlainDate ----
            "d_new" => date_str(&date_from(&a.join(","))?),
            "d_fields" => {
                let p = PartialDate {
                    calendar_fields: cal_fields(&a[2..])?,
                    calendar: cal(x(1))?,
                };
                date_str(&PlainDate::from_partial(p, overflow(x(0))?).map_err(terr)?)
            }
            "d_parse" => date_str(&PlainDate::from_utf8(x(0).as_bytes()).map_err(terr)?),
            "d_with" => date_str(
                &date_from(x(0))?
                    .with(cal_fields(&a[2..])?, overflow(x(1))?)
                    .map_err(terr)?,
            ),
            "d_withcal" => date_str(&date_from(x(0))?.with_calendar(cal(x(1))?)),
            "d_add" => date_str(
                &date_from(x(0))?
                    .add(&dur_from(x(1))?, overflow(x(2))?)
                    .map_err(terr)?,
            ),
            "d_sub" => date_str(
                &date_from(x(0))?
                    .subtract(&dur_from(x(1))?, overflow(x(2))?)
                    .map_err(terr)?,
            ),
            "d_until" => dur_str(
                &date_from(x(0))?
                    .until(&date_from(x(1))?, difference(&a[2..])?)
                    .map_err(terr)?,
            ),
            "d_since" => dur_str(
                &date_from(x(0))?
                    .since(&date_from(x(1))?, difference(&a[2..])?)
                    .map_err(terr)?,
            ),
            "d_get" => date_get(&date_from(x(0))?, x(1)),
            "d_cmp" => (date_from(x(0))?.compare_iso(&date_from(x(1))?) as i8).to_string(),
            "d_str" => date_from(x(0))?.to_ixdtf_string(display_cal(x(1))?),
            "d_todt" => {
                let t = if x(1).is_empty() {
                    None
                } else {
                    Some(time_from(x(1))?)
                };
                dt_str(&date_from(x(0))?.to_plain_date_time(t).map_err(terr)?)
            }
            // ---- PlainDateTime ----
            "dt_new" => dt_str(&dt_from(&a.join(","))?),
            "dt_fields" => {
                let p = PartialDateTime {
                    fields: temporal_rs::fields::DateTimeFields {
                        calendar_fields: cal_fields(&a[2..])?,
                        time: part_time(&a[8..])?,
                    },
                    calendar: cal(x(1))?,
                };
                dt_str(&PlainDateTime::from_partial(p, overflow(x(0))?).map_err(terr)?)
            }
            "dt_parse" => dt_str(&PlainDateTime::from_utf8(x(0).as_bytes()).map_err(terr)?),
            "dt_with" => {
                let f = temporal_rs::fields::DateTimeFields {
                    calendar_fields: cal_fields(&a[2..])?,
                    time: part_time(&a[8..])?,
                };
                dt_str(&dt_from(x(0))?.with(f, overflow(x(1))?).map_err(terr)?)
            }
            "dt_withtime" => {
                let t = if x(1).is_empty() {
                    None
                } else {
                    Some(time_from(x(1))?)
                };
                dt_str(&dt_from(x(0))?.with_time(t).map_err(terr)?)
            }
            "dt_withcal" => dt_str(&dt_from(x(0))?.with_calendar(cal(x(1))?)),
            "dt_add" => dt_str(
                &dt_from(x(0))?
                    .add(&dur_from(x(1))?, overflow(x(2))?)
                    .map_err(terr)?,
            ),
            "dt_sub" => dt_str(
                &dt_from(x(0))?
                    .subtract(&dur_from(x(1))?, overflow(x(2))?)
                    .map_err(terr)?,
            ),
            "dt_until" => dur_str(
                &dt_from(x(0))?
                    .until(&dt_from(x(1))?, difference(&a[2..])?)
                    .map_err(terr)?,
            ),
            "dt_since" => dur_str(
                &dt_from(x(0))?
                    .since(&dt_from(x(1))?, difference(&a[2..])?)
                    .map_err(terr)?,
            ),
            "dt_round" => dt_str(&dt_from(x(0))?.round(rounding(&a[1..])?).map_err(terr)?),
            "dt_cmp" => (dt_from(x(0))?.compare_iso(&dt_from(x(1))?) as i8).to_string(),
            "dt_get" => {
                let d = dt_from(x(0))?;
                match x(1) {
                    "hour" => d.hour().to_string(),
                    "minute" => d.minute().to_string(),
                    "second" => d.second().to_string(),
                    "millisecond" => d.millisecond().to_string(),
                    "microsecond" => d.microsecond().to_string(),
                    "nanosecond" => d.nanosecond().to_string(),
                    p => date_get(&d.to_plain_date(), p),
                }
            }
            "dt_str" => dt_from(x(0))?
                .to_ixdtf_string(to_string_opts(&a[2..])?, display_cal(x(1))?)
                .map_err(terr)?,
            "dt_todate" => date_str(&dt_from(x(0))?.to_plain_date()),
            "dt_totime" => time_str(&dt_from(x(0))?.to_plain_time()),
            // ---- calendar / Now ----
            "cal_canon" => cal(x(0))?.identifier().to_string(),
            "now_dt" => {
                let zone = if x(0).is_empty() {
                    None
                } else {
                    Some(tz(x(0))?)
                };
                with_provider(|p| {
                    let now = temporal_rs::now::Now::new(super::Host);
                    now.plain_date_time_iso_with_provider(zone, p)
                        .map_err(terr)
                        .map(|d| dt_str(&d))
                })?
            }
            _ => {
                return super::zoned::op(name, a)
                    .map(|r| r.map(|v| v))
                    .unwrap_or(Err(("", String::new())))
            }
        })
    })();
    match r {
        Err(("", _)) => None,
        r => Some(r),
    }
}
