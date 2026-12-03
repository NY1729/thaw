//! Host side of `Temporal` (temporal_rs, vendored under `vendor/temporal_rs`): the wall clock, the process
//! time zone and the jiff-tzdb-backed time-zone provider. temporal_rs is built without `sys` (no web-time,
//! no iana-time-zone); everything it needs from the host comes from here.

use crate::{arg, Interp, Value};
use std::str::FromStr;
#[path = "temporal_plain.rs"]
mod plain;
#[path = "temporal_zoned.rs"]
mod zoned;
use temporal_rs::host::{HostClock, HostHooks, HostTimeZone};
use temporal_rs::provider::TimeZoneProvider;
use temporal_rs::unix_time::EpochNanoseconds;
use temporal_rs::{TemporalResult, TimeZone};
use timezone_provider::tzif::CompiledTzdbProvider;

thread_local! {
    static PROVIDER: CompiledTzdbProvider = CompiledTzdbProvider::default();
}

/// Runs `f` with the time-zone provider (jiff-tzdb data, the tzdata Date/Intl already use).
pub(crate) fn with_provider<R>(f: impl FnOnce(&CompiledTzdbProvider) -> R) -> R {
    PROVIDER.with(f)
}

/// Wall clock and `$TZ`/`/etc/localtime` zone (the same zone `Date` reads).
pub(crate) struct Host;

impl HostClock for Host {
    fn get_host_epoch_nanoseconds(&self) -> TemporalResult<EpochNanoseconds> {
        let d = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Ok(EpochNanoseconds(d.as_nanos() as i128))
    }
}

impl HostTimeZone for Host {
    fn get_host_time_zone(
        &self,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<TimeZone> {
        let name = crate::date::system_zone_name();
        TimeZone::try_from_identifier_str_with_provider(&name, provider)
            .or_else(|_| TimeZone::try_from_identifier_str_with_provider("UTC", provider))
    }
}

impl HostHooks for Host {}

// ---- natives for web/temporal.js: `__thaw_temporal(op, ...string args)` -> string ----
// Values cross as strings (exact for the 128-bit nanosecond fields); "" is `undefined` for options.
// A Duration is "y,mo,w,d,h,mi,s,ms,us,ns".

use temporal_rs::error::ErrorKind;
use temporal_rs::options::{
    DifferenceSettings, RoundingIncrement, RoundingMode, RoundingOptions, ToStringRoundingOptions,
    Unit,
};
use temporal_rs::parsers::Precision;
use temporal_rs::{Duration, Instant, TemporalError};

pub(crate) type Res<T> = Result<T, (&'static str, String)>;

pub(super) fn terr(e: TemporalError) -> (&'static str, String) {
    let class = match e.kind() {
        ErrorKind::Type => "TypeError",
        ErrorKind::Generic | ErrorKind::Assert => "Error",
        _ => "RangeError",
    };
    (class, e.into_message().to_string())
}

fn range<T>(m: &str) -> Res<T> {
    Err(("RangeError", m.to_string()))
}

fn int<T: FromStr>(s: &str) -> Res<T> {
    s.parse().or_else(|_| range("number out of range"))
}

pub(super) fn dur_from(s: &str) -> Res<Duration> {
    let f: Vec<&str> = s.split(',').collect();
    if f.len() != 10 {
        return range("bad duration");
    }
    Duration::new(
        int(f[0])?,
        int(f[1])?,
        int(f[2])?,
        int(f[3])?,
        int(f[4])?,
        int(f[5])?,
        int(f[6])?,
        int(f[7])?,
        int(f[8])?,
        int(f[9])?,
    )
    .map_err(terr)
}

pub(super) fn dur_str(d: &Duration) -> String {
    format!(
        "{},{},{},{},{},{},{},{},{},{}",
        d.years(),
        d.months(),
        d.weeks(),
        d.days(),
        d.hours(),
        d.minutes(),
        d.seconds(),
        d.milliseconds(),
        d.microseconds(),
        d.nanoseconds()
    )
}

pub(super) fn unit(s: &str) -> Res<Option<Unit>> {
    if s.is_empty() {
        return Ok(None);
    }
    Unit::from_str(s)
        .map(Some)
        .or_else(|_| range("invalid unit"))
}

pub(super) fn mode(s: &str) -> Res<Option<RoundingMode>> {
    if s.is_empty() {
        return Ok(None);
    }
    RoundingMode::from_str(s)
        .map(Some)
        .or_else(|_| range("invalid rounding mode"))
}

pub(super) fn incr(s: &str) -> Res<Option<RoundingIncrement>> {
    if s.is_empty() {
        return Ok(None);
    }
    RoundingIncrement::try_new(int(s)?).map(Some).map_err(terr)
}

pub(super) fn rounding(a: &[String]) -> Res<RoundingOptions> {
    let mut o = RoundingOptions::default();
    o.largest_unit = unit(&a[0])?;
    o.smallest_unit = unit(&a[1])?;
    o.increment = incr(&a[2])?;
    o.rounding_mode = mode(&a[3])?;
    Ok(o)
}

pub(super) fn difference(a: &[String]) -> Res<DifferenceSettings> {
    let mut o = DifferenceSettings::default();
    o.largest_unit = unit(&a[0])?;
    o.smallest_unit = unit(&a[1])?;
    o.increment = incr(&a[2])?;
    o.rounding_mode = mode(&a[3])?;
    Ok(o)
}

/// `[precision ("auto" | "minute" | "0".."9"), smallestUnit, roundingMode]`
pub(super) fn to_string_opts(a: &[String]) -> Res<ToStringRoundingOptions> {
    Ok(ToStringRoundingOptions {
        precision: match a[0].as_str() {
            "auto" | "" => Precision::Auto,
            "minute" => Precision::Minute,
            d => Precision::Digit(int(d)?),
        },
        smallest_unit: unit(&a[1])?,
        rounding_mode: mode(&a[2])?,
    })
}

fn inst(s: &str) -> Res<Instant> {
    Instant::try_new(int(s)?).map_err(terr)
}

fn ns(i: &Instant) -> String {
    i.as_i128().to_string()
}

pub(crate) fn op(name: &str, a: &[String]) -> Res<String> {
    let a_ = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
    Ok(match name {
        "dur_new" => dur_str(&dur_from(&a.join(","))?),
        "dur_parse" => dur_str(&Duration::from_utf8(a_(0).as_bytes()).map_err(terr)?),
        "dur_neg" => dur_str(&dur_from(a_(0))?.negated()),
        "dur_abs" => dur_str(&dur_from(a_(0))?.abs()),
        "dur_sign" => (dur_from(a_(0))?.sign() as i8).to_string(),
        "dur_add" => dur_str(&dur_from(a_(0))?.add(&dur_from(a_(1))?).map_err(terr)?),
        "dur_sub" => dur_str(&dur_from(a_(0))?.subtract(&dur_from(a_(1))?).map_err(terr)?),
        "dur_round" => {
            let r = with_provider(|p| {
                dur_from(a_(0))?
                    .round_with_provider(rounding(&a[1..])?, None, p)
                    .map_err(terr)
            })?;
            dur_str(&r)
        }
        "dur_total" => {
            let u = unit(a_(1))?.unwrap_or(Unit::Auto);
            let t = with_provider(|p| {
                dur_from(a_(0))?
                    .total_with_provider(u, None, p)
                    .map_err(terr)
            })?;
            t.as_inner().to_string()
        }
        "dur_cmp" => {
            let o = with_provider(|p| {
                dur_from(a_(0))?
                    .compare_with_provider(&dur_from(a_(1))?, None, p)
                    .map_err(terr)
            })?;
            (o as i8).to_string()
        }
        "dur_str" => dur_from(a_(0))?
            .as_temporal_string(to_string_opts(&a[1..])?)
            .map_err(terr)?,
        "inst_new" => ns(&inst(a_(0))?),
        "inst_parse" => ns(&Instant::from_utf8(a_(0).as_bytes()).map_err(terr)?),
        "inst_add" => ns(&inst(a_(0))?.add(&dur_from(a_(1))?).map_err(terr)?),
        "inst_sub" => ns(&inst(a_(0))?.subtract(&dur_from(a_(1))?).map_err(terr)?),
        "inst_until" => dur_str(
            &inst(a_(0))?
                .until(&inst(a_(1))?, difference(&a[2..])?)
                .map_err(terr)?,
        ),
        "inst_since" => dur_str(
            &inst(a_(0))?
                .since(&inst(a_(1))?, difference(&a[2..])?)
                .map_err(terr)?,
        ),
        "inst_round" => ns(&inst(a_(0))?.round(rounding(&a[1..])?).map_err(terr)?),
        "inst_str" => with_provider(|p| {
            let tz = if a_(1).is_empty() {
                None
            } else {
                Some(TimeZone::try_from_str_with_provider(a_(1), p).map_err(terr)?)
            };
            inst(a_(0))?
                .to_ixdtf_string_with_provider(tz, to_string_opts(&a[2..])?, p)
                .map_err(terr)
        })?,
        "tz_canon" => with_provider(|p| {
            let tz = TimeZone::try_from_str_with_provider(a_(0), p).map_err(terr)?;
            tz.identifier_with_provider(p).map_err(terr)
        })?,
        "now_ns" => Host
            .get_host_epoch_nanoseconds()
            .map_err(terr)?
            .0
            .to_string(),
        "now_tz" => with_provider(|p| {
            Host.get_host_time_zone(p)
                .and_then(|t| t.identifier_with_provider(p))
                .map_err(terr)
        })?,
        _ => return plain::op(name, a).unwrap_or_else(|| range("unknown temporal op")),
    })
}

impl Interp {
    pub(crate) fn install_temporal(&mut self) {
        let f = self.native(move |it, _, a| {
            let strs: Vec<String> = (0..a.len())
                .map(|i| it.to_str(&arg(a, i)).to_string())
                .collect();
            let name = strs.first().cloned().unwrap_or_default();
            match op(&name, &strs[1..]) {
                Ok(s) => Ok(Value::str(&s)),
                Err((class, msg)) => it.throw_error(class, &msg),
            }
        });
        self.global.declare("__thaw_temporal", f, true);
        self.run_prelude(include_str!("web/temporal.js"))
            .unwrap_or_else(|_| panic!("thaw-js Temporal prelude must evaluate"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_clock_zone_and_provider() {
        let ns = Host.get_host_epoch_nanoseconds().unwrap().0;
        assert!(ns > 1_700_000_000_000_000_000);
        with_provider(|p| {
            let tz = Host.get_host_time_zone(p).unwrap();
            assert!(!tz.identifier_with_provider(p).unwrap().is_empty());
            let tokyo = TimeZone::try_from_identifier_str_with_provider("Asia/Tokyo", p).unwrap();
            assert_eq!(tokyo.identifier_with_provider(p).unwrap(), "Asia/Tokyo");
        });
    }
}
