//! The Temporal Now component

use crate::iso::IsoDateTime;
use crate::TemporalResult;
use crate::{host::HostHooks, provider::TimeZoneProvider};

use super::{
    calendar::Calendar, time_zone::TimeZone, Instant, PlainDate, PlainDateTime, PlainTime,
    ZonedDateTime,
};

pub struct Now<H: HostHooks> {
    host_hooks: H,
}

impl<H: HostHooks> Now<H> {
    /// Create a new `Now`
    pub const fn new(host_hooks: H) -> Self {
        Self { host_hooks }
    }
}

impl<H: HostHooks> Now<H> {
    pub(crate) fn system_datetime_with_provider(
        self,
        time_zone: Option<TimeZone>,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<IsoDateTime> {
        let system_nanoseconds = self.host_hooks.get_system_epoch_nanoseconds()?;
        let time_zone = time_zone.unwrap_or(self.host_hooks.get_system_time_zone(provider)?);
        time_zone.get_iso_datetime_for(&Instant::from(system_nanoseconds), provider)
    }
}

impl<H: HostHooks> Now<H> {
    /// Converts the current [`Now`] into a [`TimeZone`].
    pub fn time_zone_with_provider(
        self,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<TimeZone> {
        self.host_hooks.get_system_time_zone(provider)
    }

    /// Converts the current [`Now`] into an [`Instant`].
    pub fn instant(self) -> TemporalResult<Instant> {
        Ok(Instant::from(
            self.host_hooks.get_system_epoch_nanoseconds()?,
        ))
    }

    /// Converts the current [`Now`] into an [`ZonedDateTime`] with an ISO8601 calendar.
    pub fn zoned_date_time_iso_with_provider(
        self,
        time_zone: Option<TimeZone>,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<ZonedDateTime> {
        let system_nanoseconds = self.host_hooks.get_system_epoch_nanoseconds()?;
        let time_zone = time_zone.unwrap_or(self.host_hooks.get_system_time_zone(provider)?);
        let instant = Instant::from(system_nanoseconds);
        ZonedDateTime::new_unchecked_with_provider(instant, time_zone, Calendar::ISO, provider)
    }

    /// Converts `Now` into the current system [`PlainDateTime`] with an ISO8601 calendar.
    ///
    /// When `TimeZone` is `None`, the value will default to the
    /// system time zone or UTC if the system zone is unavailable.
    pub fn plain_date_time_iso_with_provider(
        self,
        time_zone: Option<TimeZone>,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<PlainDateTime> {
        let iso = self.system_datetime_with_provider(time_zone, provider)?;
        Ok(PlainDateTime::new_unchecked(iso, Calendar::ISO))
    }

    /// Converts `Now` into the current system [`PlainDate`] with an ISO8601 calendar.
    ///
    /// When `TimeZone` is `None`, the value will default to the
    /// system time zone or UTC if the system zone is unavailable.
    pub fn plain_date_iso_with_provider(
        self,
        time_zone: Option<TimeZone>,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<PlainDate> {
        let iso = self.system_datetime_with_provider(time_zone, provider)?;
        Ok(PlainDate::new_unchecked(iso.date, Calendar::ISO))
    }

    /// Converts `Now` into the current system [`PlainTime`].
    ///
    /// When `TimeZone` is `None`, the value will default to the
    /// system time zone or UTC if the system zone is unavailable.
    /// Deprecated: Use `plain_time_iso_with_provider` instead.
    #[deprecated(since = "0.1.2", note = "Use `plain_time_iso_with_provider` instead")]
    pub fn plain_time_with_provider(
        self,
        time_zone: Option<TimeZone>,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<PlainTime> {
        self.plain_time_iso_with_provider(time_zone, provider)
    }

    /// Converts `Now` into the current system [`PlainTime`].
    ///
    /// When `TimeZone` is `None`, the value will default to the
    /// system time zone or UTC if the system zone is unavailable.
    pub fn plain_time_iso_with_provider(
        self,
        time_zone: Option<TimeZone>,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<PlainTime> {
        let iso = self.system_datetime_with_provider(time_zone, provider)?;
        Ok(PlainTime::new_unchecked(iso.time))
    }
}
