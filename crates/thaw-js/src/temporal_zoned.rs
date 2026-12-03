//! Natives for PlainYearMonth / PlainMonthDay / ZonedDateTime and `relativeTo` (see `temporal.rs`).
//! Encodings: year-month "isoY,isoM,isoRefDay,calendar", month-day "isoRefY,isoM,isoD,calendar",
//! zoned "epochNs|timeZone|calendar", relativeTo "p:<date>" | "z:<zoned>" | "".

use super::plain::{
    cal, cal_fields, date_from, date_str, dt_from, dt_str, opt, overflow, time_from,
};
use super::{
    difference, dur_from, dur_str, int, range, rounding, terr, to_string_opts, with_provider, Res,
};
use std::str::FromStr;
use temporal_rs::fields::{CalendarFields, YearMonthCalendarFields, ZonedDateTimeFields};
use temporal_rs::options::{
    Disambiguation, DisplayCalendar, DisplayOffset, DisplayTimeZone, OffsetDisambiguation,
    RelativeTo,
};
use temporal_rs::partial::{PartialDate, PartialZonedDateTime};
use temporal_rs::provider::TransitionDirection;
use temporal_rs::{
    Calendar, Duration, MonthCode, PlainMonthDay, PlainYearMonth, TimeZone, UtcOffset,
    ZonedDateTime,
};
use tinystr::TinyAsciiStr;

pub(super) fn ym_from(s: &str) -> Res<PlainYearMonth> {
    let f: Vec<&str> = s.splitn(4, ',').collect();
    if f.len() != 4 {
        return range("bad year-month");
    }
    PlainYearMonth::try_new(int(f[0])?, int(f[1])?, Some(int(f[2])?), cal(f[3])?).map_err(terr)
}

fn ym_str(d: &PlainYearMonth) -> String {
    format!(
        "{},{},{},{}",
        d.iso_year(),
        d.iso_month(),
        d.iso_day(),
        d.calendar_id()
    )
}

fn md_from(s: &str) -> Res<PlainMonthDay> {
    let f: Vec<&str> = s.splitn(4, ',').collect();
    if f.len() != 4 {
        return range("bad month-day");
    }
    PlainMonthDay::new_with_overflow(
        int(f[1])?,
        int(f[2])?,
        cal(f[3])?,
        temporal_rs::options::Overflow::Reject,
        Some(int(f[0])?),
    )
    .map_err(terr)
}

fn md_str(d: &PlainMonthDay) -> String {
    format!(
        "{},{},{},{}",
        d.iso_year(),
        d.iso_month(),
        d.iso_day(),
        d.calendar_id()
    )
}

/// `[era, eraYear, year, month, monthCode]`
fn ym_fields(a: &[String]) -> Res<YearMonthCalendarFields> {
    let mut f = YearMonthCalendarFields::new();
    if !a[0].is_empty() {
        f.era = Some(TinyAsciiStr::try_from_str(&a[0]).or_else(|_| range("invalid era"))?);
    }
    f.era_year = opt(&a[1])?;
    f.year = opt(&a[2])?;
    f.month = opt(&a[3])?;
    if !a[4].is_empty() {
        f.month_code = Some(MonthCode::from_str(&a[4]).map_err(terr)?);
    }
    Ok(f)
}

fn disamb(s: &str) -> Res<Option<Disambiguation>> {
    if s.is_empty() {
        return Ok(None);
    }
    Disambiguation::from_str(s)
        .map(Some)
        .or_else(|_| range("invalid disambiguation"))
}

fn offset_opt(s: &str) -> Res<Option<OffsetDisambiguation>> {
    if s.is_empty() {
        return Ok(None);
    }
    OffsetDisambiguation::from_str(s)
        .map(Some)
        .or_else(|_| range("invalid offset option"))
}

fn tz(s: &str) -> Res<TimeZone> {
    with_provider(|p| TimeZone::try_from_str_with_provider(s, p).map_err(terr))
}

pub(super) fn z_from(s: &str) -> Res<ZonedDateTime> {
    let f: Vec<&str> = s.splitn(3, '|').collect();
    if f.len() != 3 {
        return range("bad zoned date-time");
    }
    with_provider(|p| {
        ZonedDateTime::try_new_with_provider(int(f[0])?, tz(f[1])?, cal(f[2])?, p).map_err(terr)
    })
}

fn z_str(z: &ZonedDateTime) -> Res<String> {
    let id = with_provider(|p| z.time_zone().identifier_with_provider(p).map_err(terr))?;
    Ok(format!(
        "{}|{}|{}",
        z.epoch_nanoseconds().as_i128(),
        id,
        z.calendar().identifier()
    ))
}

fn utc_offset(s: &str) -> Res<Option<UtcOffset>> {
    if s.is_empty() {
        return Ok(None);
    }
    UtcOffset::from_utf8(s.as_bytes()).map(Some).map_err(terr)
}

/// `[hour, minute, second, millisecond, microsecond, nanosecond]`
fn part_time(a: &[String]) -> Res<temporal_rs::partial::PartialTime> {
    super::plain::part_time(a)
}

fn relative(s: &str) -> Res<Option<RelativeTo>> {
    if s.is_empty() {
        return Ok(None);
    }
    if let Some(d) = s.strip_prefix("p:") {
        return Ok(Some(RelativeTo::PlainDate(date_from(d)?)));
    }
    if let Some(z) = s.strip_prefix("z:") {
        return Ok(Some(RelativeTo::ZonedDateTime(z_from(z)?)));
    }
    range("bad relativeTo")
}

fn rel_str(r: RelativeTo) -> Res<String> {
    Ok(match r {
        RelativeTo::PlainDate(d) => format!("p:{}", date_str(&d)),
        RelativeTo::ZonedDateTime(z) => format!("z:{}", z_str(&z)?),
    })
}

fn z_get(z: &ZonedDateTime, prop: &str) -> Res<String> {
    Ok(match prop {
        "epochMilliseconds" => z.epoch_milliseconds().to_string(),
        "epochNanoseconds" => z.epoch_nanoseconds().as_i128().to_string(),
        "offset" => z.offset(),
        "offsetNanoseconds" => z.offset_nanoseconds().to_string(),
        "hoursInDay" => {
            with_provider(|p| z.hours_in_day_with_provider(p).map_err(terr))?.to_string()
        }
        "timeZoneId" => with_provider(|p| z.time_zone().identifier_with_provider(p).map_err(terr))?,
        "calendarId" => z.calendar().identifier().to_string(),
        "year" => z.year().to_string(),
        "month" => z.month().to_string(),
        "monthCode" => z.month_code().as_str().to_string(),
        "day" => z.day().to_string(),
        "hour" => z.hour().to_string(),
        "minute" => z.minute().to_string(),
        "second" => z.second().to_string(),
        "millisecond" => z.millisecond().to_string(),
        "microsecond" => z.microsecond().to_string(),
        "nanosecond" => z.nanosecond().to_string(),
        "dayOfWeek" => z.day_of_week().to_string(),
        "dayOfYear" => z.day_of_year().to_string(),
        "weekOfYear" => z.week_of_year().map(|v| v.to_string()).unwrap_or_default(),
        "yearOfWeek" => z.year_of_week().map(|v| v.to_string()).unwrap_or_default(),
        "daysInWeek" => z.days_in_week().to_string(),
        "daysInMonth" => z.days_in_month().to_string(),
        "daysInYear" => z.days_in_year().to_string(),
        "monthsInYear" => z.months_in_year().to_string(),
        "inLeapYear" => z.in_leap_year().to_string(),
        "era" => z.era().map(|v| v.to_string()).unwrap_or_default(),
        "eraYear" => z.era_year().map(|v| v.to_string()).unwrap_or_default(),
        _ => String::new(),
    })
}

pub(super) fn op(name: &str, a: &[String]) -> Option<Res<String>> {
    let x = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
    let r: Res<String> = (|| {
        Ok(match name {
            // ---- PlainYearMonth ----
            "ym_new" => ym_str(&ym_from(&a.join(","))?),
            "ym_fields" => {
                let p = temporal_rs::partial::PartialYearMonth {
                    calendar_fields: ym_fields(&a[2..])?,
                    calendar: cal(x(1))?,
                };
                ym_str(&PlainYearMonth::from_partial(p, overflow(x(0))?).map_err(terr)?)
            }
            "ym_parse" => ym_str(&PlainYearMonth::from_utf8(x(0).as_bytes()).map_err(terr)?),
            "ym_with" => ym_str(
                &ym_from(x(0))?
                    .with(ym_fields(&a[2..])?, overflow(x(1))?)
                    .map_err(terr)?,
            ),
            "ym_add" => ym_str(
                &ym_from(x(0))?
                    .add(&dur_from(x(1))?, overflow(x(2))?.unwrap_or_default())
                    .map_err(terr)?,
            ),
            "ym_sub" => ym_str(
                &ym_from(x(0))?
                    .subtract(&dur_from(x(1))?, overflow(x(2))?.unwrap_or_default())
                    .map_err(terr)?,
            ),
            "ym_until" => dur_str(
                &ym_from(x(0))?
                    .until(&ym_from(x(1))?, difference(&a[2..])?)
                    .map_err(terr)?,
            ),
            "ym_since" => dur_str(
                &ym_from(x(0))?
                    .since(&ym_from(x(1))?, difference(&a[2..])?)
                    .map_err(terr)?,
            ),
            "ym_get" => {
                let y = ym_from(x(0))?;
                match x(1) {
                    "year" => y.year().to_string(),
                    "month" => y.month().to_string(),
                    "monthCode" => y.month_code().as_str().to_string(),
                    "era" => y.era().map(|v| v.to_string()).unwrap_or_default(),
                    "eraYear" => y.era_year().map(|v| v.to_string()).unwrap_or_default(),
                    "daysInYear" => y.days_in_year().to_string(),
                    "daysInMonth" => y.days_in_month().to_string(),
                    "monthsInYear" => y.months_in_year().to_string(),
                    "inLeapYear" => y.in_leap_year().to_string(),
                    _ => String::new(),
                }
            }
            "ym_cmp" => (ym_from(x(0))?.compare_iso(&ym_from(x(1))?) as i8).to_string(),
            "ym_str" => ym_from(x(0))?.to_ixdtf_string(
                DisplayCalendar::from_str(x(1)).or_else(|_| range("invalid calendarName"))?,
            ),
            "ym_todate" => {
                let mut f = CalendarFields::new();
                f.day = opt(x(1))?;
                date_str(&ym_from(x(0))?.to_plain_date(Some(f)).map_err(terr)?)
            }
            // ---- PlainMonthDay ----
            "md_new" => md_str(&md_from(&a.join(","))?),
            "md_fields" => {
                let p = PartialDate {
                    calendar_fields: cal_fields(&a[2..])?,
                    calendar: cal(x(1))?,
                };
                md_str(&PlainMonthDay::from_partial(p, overflow(x(0))?).map_err(terr)?)
            }
            "md_parse" => md_str(&PlainMonthDay::from_utf8(x(0).as_bytes()).map_err(terr)?),
            "md_with" => md_str(
                &md_from(x(0))?
                    .with(cal_fields(&a[2..])?, overflow(x(1))?)
                    .map_err(terr)?,
            ),
            "md_get" => {
                let m = md_from(x(0))?;
                match x(1) {
                    "monthCode" => m.month_code().as_str().to_string(),
                    "day" => m.day().to_string(),
                    _ => String::new(),
                }
            }
            "md_str" => md_from(x(0))?.to_ixdtf_string(
                DisplayCalendar::from_str(x(1)).or_else(|_| range("invalid calendarName"))?,
            ),
            "md_todate" => {
                let f = cal_fields(&[
                    x(1).into(),
                    x(2).into(),
                    x(3).into(),
                    String::new(),
                    String::new(),
                    String::new(),
                ])?;
                date_str(&md_from(x(0))?.to_plain_date(Some(f)).map_err(terr)?)
            }
            // ---- ZonedDateTime ----
            "z_new" => z_str(&with_provider(|p| {
                ZonedDateTime::try_new_with_provider(int(x(0))?, tz(x(1))?, cal(x(2))?, p)
                    .map_err(terr)
            })?)?,
            "z_parse" => z_str(&with_provider(|p| {
                ZonedDateTime::from_utf8_with_provider(
                    x(0).as_bytes(),
                    disamb(x(1))?.unwrap_or_default(),
                    offset_opt(x(2))?.unwrap_or(OffsetDisambiguation::Reject),
                    p,
                )
                .map_err(terr)
            })?)?,
            // [overflow, disambiguation, offsetOption, calendar, timeZone, offset, era, eraYear, year, month, monthCode, day, h..ns]
            "z_fields" => {
                let mut part = PartialZonedDateTime::new();
                part.calendar = cal(x(3))?;
                part.timezone = Some(tz(x(4))?);
                part.fields = ZonedDateTimeFields {
                    calendar_fields: cal_fields(&a[6..12])?,
                    time: part_time(&a[12..18])?,
                    offset: utc_offset(x(5))?,
                };
                z_str(&with_provider(|p| {
                    ZonedDateTime::from_partial_with_provider(
                        part,
                        overflow(x(0))?,
                        disamb(x(1))?,
                        offset_opt(x(2))?,
                        p,
                    )
                    .map_err(terr)
                })?)?
            }
            "z_get" => z_get(&z_from(x(0))?, x(1))?,
            // [z, overflow, disambiguation, offsetOption, offset, era..day(6), h..ns(6)]
            "z_with" => {
                let f = ZonedDateTimeFields {
                    calendar_fields: cal_fields(&a[5..11])?,
                    time: part_time(&a[11..17])?,
                    offset: utc_offset(x(4))?,
                };
                z_str(&with_provider(|p| {
                    z_from(x(0))?
                        .with_with_provider(f, disamb(x(2))?, offset_opt(x(3))?, overflow(x(1))?, p)
                        .map_err(terr)
                })?)?
            }
            "z_withtime" => {
                let t = if x(1).is_empty() {
                    None
                } else {
                    Some(time_from(x(1))?)
                };
                z_str(&with_provider(|p| {
                    z_from(x(0))?
                        .with_plain_time_and_provider(t, p)
                        .map_err(terr)
                })?)?
            }
            "z_withtz" => z_str(&with_provider(|p| {
                z_from(x(0))?
                    .with_time_zone_with_provider(tz(x(1))?, p)
                    .map_err(terr)
            })?)?,
            "z_withcal" => z_str(&z_from(x(0))?.with_calendar(cal(x(1))?))?,
            "z_add" => z_str(&with_provider(|p| {
                z_from(x(0))?
                    .add_with_provider(&dur_from(x(1))?, overflow(x(2))?, p)
                    .map_err(terr)
            })?)?,
            "z_sub" => z_str(&with_provider(|p| {
                z_from(x(0))?
                    .subtract_with_provider(&dur_from(x(1))?, overflow(x(2))?, p)
                    .map_err(terr)
            })?)?,
            "z_until" => dur_str(&with_provider(|p| {
                z_from(x(0))?
                    .until_with_provider(&z_from(x(1))?, difference(&a[2..])?, p)
                    .map_err(terr)
            })?),
            "z_since" => dur_str(&with_provider(|p| {
                z_from(x(0))?
                    .since_with_provider(&z_from(x(1))?, difference(&a[2..])?, p)
                    .map_err(terr)
            })?),
            "z_round" => z_str(&with_provider(|p| {
                z_from(x(0))?
                    .round_with_provider(rounding(&a[1..])?, p)
                    .map_err(terr)
            })?)?,
            "z_equals" => with_provider(|p| {
                z_from(x(0))?
                    .equals_with_provider(&z_from(x(1))?, p)
                    .map_err(terr)
            })?
            .to_string(),
            "z_start" => z_str(&with_provider(|p| {
                z_from(x(0))?.start_of_day_with_provider(p).map_err(terr)
            })?)?,
            "z_transition" => {
                let dir =
                    TransitionDirection::from_str(x(1)).or_else(|_| range("invalid direction"))?;
                match with_provider(|p| {
                    z_from(x(0))?
                        .get_time_zone_transition_with_provider(dir, p)
                        .map_err(terr)
                })? {
                    Some(z) => z_str(&z)?,
                    None => String::new(),
                }
            }
            // [z, calendarName, offsetName, timeZoneName, precision, smallestUnit, roundingMode]
            "z_str" => {
                let dc =
                    DisplayCalendar::from_str(x(1)).or_else(|_| range("invalid calendarName"))?;
                let off = if x(2) == "never" {
                    DisplayOffset::Never
                } else {
                    DisplayOffset::Auto
                };
                let dz = match x(3) {
                    "never" => DisplayTimeZone::Never,
                    "critical" => DisplayTimeZone::Critical,
                    _ => DisplayTimeZone::Auto,
                };
                let o = to_string_opts(&a[4..])?;
                with_provider(|p| {
                    z_from(x(0))?
                        .to_ixdtf_string_with_provider(off, dz, dc, o, p)
                        .map_err(terr)
                })?
            }
            "z_todt" => dt_str(&z_from(x(0))?.to_plain_date_time()),
            "z_todate" => date_str(&z_from(x(0))?.to_plain_date()),
            "z_totime" => super::plain::time_str(&z_from(x(0))?.to_plain_time()),
            "inst_tozdt" => {
                let zone = tz(x(1))?;
                z_str(&with_provider(|p| {
                    temporal_rs::Instant::try_new(int(x(0))?)
                        .and_then(|i| i.to_zoned_date_time_iso_with_provider(zone, p))
                        .map_err(terr)
                })?)?
            }
            "d_tozdt" => {
                let t = if x(2).is_empty() {
                    None
                } else {
                    Some(time_from(x(2))?)
                };
                z_str(&with_provider(|p| {
                    date_from(x(0))?
                        .to_zoned_date_time_with_provider(tz(x(1))?, t, p)
                        .map_err(terr)
                })?)?
            }
            "dt_tozdt" => z_str(&with_provider(|p| {
                dt_from(x(0))?
                    .to_zoned_date_time_with_provider(
                        tz(x(1))?,
                        disamb(x(2))?.unwrap_or_default(),
                        p,
                    )
                    .map_err(terr)
            })?)?,
            "now_z" => {
                let zone = if x(0).is_empty() {
                    None
                } else {
                    Some(tz(x(0))?)
                };
                z_str(&with_provider(|p| {
                    temporal_rs::now::Now::new(super::Host)
                        .zoned_date_time_iso_with_provider(zone, p)
                        .map_err(terr)
                })?)?
            }
            // relativeTo from a string
            "rel_parse" => rel_str(with_provider(|p| {
                RelativeTo::try_from_str_with_provider(x(0), p).map_err(terr)
            })?)?,
            "dur_round_rel" => {
                let r = with_provider(|p| {
                    dur_from(x(0))?
                        .round_with_provider(rounding(&a[1..5])?, relative(x(5))?, p)
                        .map_err(terr)
                })?;
                dur_str(&r)
            }
            "dur_total_rel" => {
                let u = super::unit(x(1))?.unwrap_or(temporal_rs::options::Unit::Auto);
                with_provider(|p| {
                    dur_from(x(0))?
                        .total_with_provider(u, relative(x(2))?, p)
                        .map_err(terr)
                })?
                .as_inner()
                .to_string()
            }
            "dur_cmp_rel" => {
                let o = with_provider(|p| {
                    dur_from(x(0))?
                        .compare_with_provider(&dur_from(x(1))?, relative(x(2))?, p)
                        .map_err(terr)
                })?;
                (o as i8).to_string()
            }
            _ => return Err(("", String::new())),
        })
    })();
    match r {
        Err(("", _)) => None,
        r => Some(r),
    }
}

#[allow(unused)]
fn _use(_: Duration, _: Calendar) {}
