//! Host side of `Temporal` (temporal_rs, vendored under `vendor/temporal_rs`): the wall clock, the process
//! time zone and the jiff-tzdb-backed time-zone provider. temporal_rs is built without `sys` (no web-time,
//! no iana-time-zone); everything it needs from the host comes from here.
#![allow(dead_code)] // ponytail: wired up by the Temporal JS surface (next stage)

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
