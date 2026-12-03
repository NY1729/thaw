//! This module implements `YearMonth` and any directly related algorithms.

use alloc::string::String;
use core::{cmp::Ordering, str::FromStr};

use tinystr::TinyAsciiStr;

use crate::{
    builtins::calendar::{CalendarFields, YearMonthCalendarFields},
    error::ErrorMessage,
    iso::{year_month_within_limits, IsoDate, IsoDateTime, IsoTime},
    options::{
        DifferenceOperation, DifferenceSettings, Disambiguation, DisplayCalendar, Overflow,
        ResolvedRoundingOptions, RoundingIncrement, Unit, UnitGroup,
    },
    parsed_intermediates::ParsedDate,
    parsers::{FormattableCalendar, FormattableDate, FormattableYearMonth},
    provider::{NeverProvider, TimeZoneProvider},
    unix_time::EpochNanoseconds,
    Calendar, MonthCode, TemporalError, TemporalResult, TimeZone,
};

use super::{duration::normalized::InternalDurationRecord, Duration, PlainDate, PlainDateTime};
use writeable::Writeable;

/// A partial PlainYearMonth record
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PartialYearMonth {
    pub calendar_fields: YearMonthCalendarFields,
    /// The calendar field
    pub calendar: Calendar,
}

/// The native Rust implementation of `Temporal.PlainYearMonth`.
///
/// Represents a specific month within a specific year, such as "January 2024"
/// or "December 2023", without a specific day component.
///
/// Useful for representing time periods at month granularity, such as billing
/// periods, reporting intervals, or any scenario where you need to work with
/// entire months rather than specific dates.
///
/// ## Examples
///
/// ### Creating a PlainYearMonth
///
/// ```rust
/// use temporal_rs::{PlainYearMonth, Calendar};
///
/// // Create with ISO 8601 calendar
/// let ym = PlainYearMonth::try_new_iso(2024, 3, None).unwrap();
/// assert_eq!(ym.year(), 2024);
/// assert_eq!(ym.month(), 3);
/// assert_eq!(ym.calendar().identifier(), "iso8601");
///
/// // Create with explicit calendar and reference day
/// let ym = PlainYearMonth::try_new(2024, 3, Some(15), Calendar::default()).unwrap();
/// assert_eq!(ym.year(), 2024);
/// assert_eq!(ym.month(), 3);
/// // Reference day helps with calendar calculations but doesn't affect the YearMonth itself
/// ```
///
/// ### Parsing ISO 8601 year-month strings
///
/// ```rust
/// use temporal_rs::PlainYearMonth;
/// use core::str::FromStr;
///
/// // Parse year-month strings
/// let ym = PlainYearMonth::from_str("2024-03").unwrap();
/// assert_eq!(ym.year(), 2024);
/// assert_eq!(ym.month(), 3);
///
/// // Also accepts full date strings (day is ignored for YearMonth semantics)
/// let ym2 = PlainYearMonth::from_str("2024-03-15").unwrap();
/// assert_eq!(ym2.year(), 2024);
/// assert_eq!(ym2.month(), 3);
/// assert_eq!(ym, ym2); // equivalent
/// ```
///
/// ### YearMonth arithmetic
///
/// ```rust
/// use temporal_rs::{PlainYearMonth, options::DifferenceSettings};
/// use core::str::FromStr;
///
/// let ym1 = PlainYearMonth::from_str("2024-01").unwrap();
/// let ym2 = PlainYearMonth::from_str("2024-04").unwrap();
///
/// // Calculate difference between year-months
/// let duration = ym1.until(&ym2, DifferenceSettings::default()).unwrap();
/// assert_eq!(duration.months(), 3); // January to April = 3 months
/// ```
///
/// ### Working with partial fields
///
/// ```rust
/// use temporal_rs::{PlainYearMonth, fields::YearMonthCalendarFields};
/// use core::str::FromStr;
///
/// let ym = PlainYearMonth::from_str("2024-01").unwrap();
///
/// // Change only the year
/// let fields = YearMonthCalendarFields::new().with_year(2025);
/// let modified = ym.with(fields, None).unwrap();
/// assert_eq!(modified.year(), 2025);
/// assert_eq!(modified.month(), 1); // unchanged
///
/// // Change only the month
/// let fields = YearMonthCalendarFields::new().with_month(6);
/// let modified = ym.with(fields, None).unwrap();
/// assert_eq!(modified.year(), 2024); // unchanged
/// assert_eq!(modified.month(), 6);
/// ```
///
/// ### Converting to PlainDate
///
/// ```rust
/// use temporal_rs::{PlainYearMonth, fields::CalendarFields};
/// use core::str::FromStr;
///
/// let ym = PlainYearMonth::from_str("2024-03").unwrap();
///
/// // Convert to a specific date by providing a day
/// let day_fields = CalendarFields::new().with_day(15);
/// let date = ym.to_plain_date(Some(day_fields)).unwrap();
/// assert_eq!(date.year(), 2024);
/// assert_eq!(date.month(), 3);
/// assert_eq!(date.day(), 15);
/// ```
///
/// ### Calendar properties
///
/// ```rust
/// use temporal_rs::PlainYearMonth;
/// use core::str::FromStr;
///
/// let ym = PlainYearMonth::from_str("2024-02").unwrap(); // February 2024
///
/// // Get calendar-specific properties
/// assert_eq!(ym.days_in_month(), 29); // 2024 is a leap year
/// assert_eq!(ym.days_in_year(), 366); // leap year has 366 days
/// assert_eq!(ym.months_in_year(), 12); // ISO calendar has 12 months
/// assert!(ym.in_leap_year()); // 2024 is indeed a leap year
/// ```
///
/// ## Reference
///
/// For more information, see the [MDN documentation][mdn-plainyearmonth].
///
/// [mdn-plainyearmonth]: https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Global_Objects/Temporal/PlainYearMonth
#[non_exhaustive]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PlainYearMonth {
    pub(crate) iso: IsoDate,
    calendar: Calendar,
}

impl core::fmt::Display for PlainYearMonth {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.to_ixdtf_string(DisplayCalendar::Auto))
    }
}

impl PlainYearMonth {
    /// Creates an unvalidated `YearMonth`.
    #[inline]
    #[must_use]
    pub(crate) fn new_unchecked(iso: IsoDate, calendar: Calendar) -> Self {
        Self { iso, calendar }
    }

    /// [`9.5.8 AddDurationToYearMonth(operation, yearMonth, temporalDurationLike, options)`][spec]
    ///
    /// Internal addition method for adding `Duration` to a `PlainYearMonth`
    ///
    /// [spec]: <https://tc39.es/proposal-temporal/#sec-temporal-adddurationtoyearmonth>
    ///
    // spec(2025-06-23): https://github.com/tc39/proposal-temporal/tree/ed49b0b482981119c9b5e28b0686d877d4a9bae0
    pub(crate) fn add_duration(
        &self,
        duration: &Duration,
        overflow: Overflow,
    ) -> TemporalResult<Self> {
        // NOTE: The following are engine specific:
        //    SKIP: 1. Let duration be ? ToTemporalDuration(temporalDurationLike).

        // NOTE: The following operation has been moved to the caller.
        //    MOVE: 2. If operation is subtract, set duration to CreateNegatedTemporalDuration(duration).

        // 3. Let internalDuration be ToInternalDurationRecord(duration).
        let internal_duration = duration.to_internal_duration_record();

        // 4. Let durationToAdd be internalDuration.[[Date]].
        let duration_to_add = internal_duration.date();

        // NOTE: The following are engine specific:
        //    SKIP: 5. Let resolvedOptions be ? GetOptionsObject(options).
        //    SKIP: 6. Let overflow be ? GetTemporalOverflowOption(resolvedOptions).

        // 7. If durationToAdd.[[Weeks]] ≠ 0, or durationToAdd.[[Days]] ≠ 0, or internalDuration.[[Time]] ≠ 0,
        // throw a RangeError exception.

        if duration_to_add.weeks != 0
            || duration_to_add.days != 0
            || internal_duration.normalized_time_duration().0 != 0
        {
            return Err(TemporalError::range()
                .with_message("Can only add years or months to PlainYearMonth."));
        }

        // 8. Let calendar be yearMonth.[[Calendar]].
        let calendar = self.calendar();

        // 9. Let fields be ISODateToFields(calendar, yearMonth.[[ISODate]], year-month).
        let fields = CalendarFields::from(YearMonthCalendarFields::try_from_year_month(self)?);

        // 10. Set fields.[[Day]] to 1.
        let fields = fields.with_day(1);

        // 11. Let date be ? CalendarDateFromFields(calendar, fields, constrain).
        let date = calendar.date_from_fields(fields, Overflow::Constrain)?;

        // 12. Let addedDate be ? CalendarDateAdd(calendar, date, durationToAdd, overflow).
        let added_date = calendar.date_add(&date.iso, &duration_to_add, overflow)?;

        // 13. Let addedDateFields be ISODateToFields(calendar, addedDate, year-month).
        let added_date_fields = YearMonthCalendarFields::new()
            .with_month_code(added_date.month_code())
            .with_year(added_date.year());

        // 14. Let isoDate be ? CalendarYearMonthFromFields(calendar, addedDateFields, overflow).
        let iso_date = calendar.year_month_from_fields(added_date_fields, overflow)?;

        // 15. Return ! CreateTemporalYearMonth(isoDate, calendar).
        Ok(iso_date)
    }

    /// The internal difference operation of `PlainYearMonth`.
    pub(crate) fn diff(
        &self,
        op: DifferenceOperation,
        other: &Self,
        settings: DifferenceSettings,
    ) -> TemporalResult<Duration> {
        // 1. Set other to ? ToTemporalYearMonth(other).
        // 2. Let calendar be yearMonth.[[Calendar]].
        // 3. If CalendarEquals(calendar, other.[[Calendar]]) is false, throw a RangeError exception.
        if self.calendar().identifier() != other.calendar().identifier() {
            return Err(TemporalError::range()
                .with_message("Calendars for difference operation are not the same."));
        }

        // Check if weeks or days are disallowed in this operation
        if matches!(settings.largest_unit, Some(Unit::Week) | Some(Unit::Day))
            || matches!(settings.smallest_unit, Some(Unit::Week) | Some(Unit::Day))
        {
            return Err(TemporalError::range()
                .with_message("Weeks and days are not allowed in this operation."));
        }

        // 4. Let resolvedOptions be ? GetOptionsObject(options).
        // 5. Let settings be ? GetDifferenceSettings(operation, resolvedOptions, date, « week, day », month, year).
        let resolved = ResolvedRoundingOptions::from_diff_settings(
            settings,
            op,
            UnitGroup::Date,
            Unit::Year,
            Unit::Month,
        )?;

        // 6. If CompareISODate(yearMonth.[[ISODate]], other.[[ISODate]]) = 0, then
        if self.iso == other.iso {
            // a. Return ! CreateTemporalDuration(0, 0, 0, 0, 0, 0, 0, 0, 0, 0).
            return Ok(Duration::default());
        }

        // 7. Let thisFields be ISODateToFields(calendar, yearMonth.[[ISODate]], year-month).
        // 8. Set thisFields.[[Day]] to 1.
        // 9. Let thisDate be ? CalendarDateFromFields(calendar, thisFields, constrain).
        let this_fields = CalendarFields::from(YearMonthCalendarFields::try_from_year_month(self)?);
        let this_fields = this_fields.with_day(1);
        let this_date = self
            .calendar()
            .date_from_fields(this_fields, Overflow::Constrain)?;
        // 10. Let otherFields be ISODateToFields(calendar, other.[[ISODate]], year-month).
        // 11. Set otherFields.[[Day]] to 1.
        // 12. Let otherDate be ? CalendarDateFromFields(calendar, otherFields, constrain).
        let other_fields =
            CalendarFields::from(YearMonthCalendarFields::try_from_year_month(other)?);
        let other_fields = other_fields.with_day(1);
        let other_date = self
            .calendar()
            .date_from_fields(other_fields, Overflow::Constrain)?;

        // 13. Let dateDifference be CalendarDateUntil(calendar, thisDate, otherDate, settings.[[LargestUnit]]).
        let result =
            self.calendar()
                .date_until(&this_date.iso, &other_date.iso, resolved.largest_unit)?;
        // 14. Let yearsMonthsDifference be ! AdjustDateDurationRecord(dateDifference, 0, 0).
        let result = result.date().adjust(0, Some(0), None)?;

        // 15. Let duration be CombineDateAndTimeDuration(yearsMonthsDifference, 0).
        let mut duration = InternalDurationRecord::from_date_duration(result)?;

        // 16. If settings.[[SmallestUnit]] is not month or settings.[[RoundingIncrement]] ≠ 1, then
        if resolved.smallest_unit != Unit::Month || resolved.increment != RoundingIncrement::ONE {
            // a. Let isoDateTime be CombineISODateAndTimeRecord(thisDate, MidnightTimeRecord()).
            let iso_date_time = IsoDateTime::new_unchecked(this_date.iso, IsoTime::default());
            // b. Let isoDateTimeOther be CombineISODateAndTimeRecord(otherDate, MidnightTimeRecord()).
            let target_iso_date_time =
                IsoDateTime::new_unchecked(other_date.iso, IsoTime::default());
            // c. Let destEpochNs be GetUTCEpochNanoseconds(isoDateTimeOther).
            let dest_epoch_ns = target_iso_date_time.as_nanoseconds();
            // d. Set duration to ? RoundRelativeDuration(duration, destEpochNs, isoDateTime, unset, calendar, resolved.[[LargestUnit]], resolved.[[RoundingIncrement]], resolved.[[SmallestUnit]], resolved.[[RoundingMode]]).
            duration = duration.round_relative_duration(
                iso_date_time.as_nanoseconds(),
                dest_epoch_ns.as_i128(),
                &PlainDateTime::new_unchecked(iso_date_time, self.calendar.clone()),
                Option::<(&TimeZone, &NeverProvider)>::None,
                resolved,
            )?;
        }

        // 17. Let result be ! TemporalDurationFromInternal(duration, day).
        let result = Duration::from_internal(duration, Unit::Day)?;

        // 18. If operation is since, set result to CreateNegatedTemporalDuration(result).
        // 19. Return result.
        match op {
            DifferenceOperation::Since => Ok(result.negated()),
            DifferenceOperation::Until => Ok(result),
        }
    }

    /// Returns the iso month value for this `YearMonth`.
    #[inline]
    #[must_use]
    pub fn iso_month(&self) -> u8 {
        self.iso.month
    }

    /// Returns the iso year value for this `YearMonth`.
    #[inline]
    #[must_use]
    pub fn iso_year(&self) -> i32 {
        self.iso.year
    }

    /// thaw: the ISO day of the reference date.
    pub fn iso_day(&self) -> u8 {
        self.iso.day
    }
}

// ==== Public method implementations ====

impl PlainYearMonth {
    /// Creates a new `PlainYearMonth`, constraining any arguments that are invalid into a valid range.
    #[inline]
    pub fn new(
        year: i32,
        month: u8,
        reference_day: Option<u8>,
        calendar: Calendar,
    ) -> TemporalResult<Self> {
        Self::new_with_overflow(year, month, reference_day, calendar, Overflow::Constrain)
    }

    /// Creates a new `PlainYearMonth`, rejecting any date that may be invalid.
    #[inline]
    pub fn try_new(
        year: i32,
        month: u8,
        reference_day: Option<u8>,
        calendar: Calendar,
    ) -> TemporalResult<Self> {
        Self::new_with_overflow(year, month, reference_day, calendar, Overflow::Reject)
    }

    /// Creates a new `PlainYearMonth` with an ISO 8601 calendar, rejecting any date that may be invalid.
    #[inline]
    pub fn try_new_iso(year: i32, month: u8, reference_day: Option<u8>) -> TemporalResult<Self> {
        Self::try_new(year, month, reference_day, Calendar::ISO)
    }

    /// Creates a new `PlainYearMonth` with an ISO 8601 calendar, constraining any arguments
    /// that are invalid into a valid range.
    #[inline]
    pub fn new_iso(year: i32, month: u8, reference_day: Option<u8>) -> TemporalResult<Self> {
        Self::new(year, month, reference_day, Calendar::ISO)
    }

    /// Creates a new valid `YearMonth` with provided [`Overflow`] option.
    #[inline]
    pub fn new_with_overflow(
        year: i32,
        month: u8,
        reference_day: Option<u8>,
        calendar: Calendar,
        overflow: Overflow,
    ) -> TemporalResult<Self> {
        let day = reference_day.unwrap_or(1);
        let iso = IsoDate::regulate(year, month, day, overflow)?;
        if !year_month_within_limits(iso.year, iso.month) {
            return Err(TemporalError::range().with_message("Exceeded valid range."));
        }
        Ok(Self::new_unchecked(iso, calendar))
    }

    /// Create a `PlainYearMonth` from a `PartialYearMonth`
    pub fn from_partial(
        partial: PartialYearMonth,
        overflow: Option<Overflow>,
    ) -> TemporalResult<Self> {
        partial
            .calendar
            .year_month_from_fields(partial.calendar_fields, overflow.unwrap_or_default())
    }

    // Converts a UTF-8 encoded string into a `PlainYearMonth`.
    pub fn from_utf8(s: &[u8]) -> TemporalResult<Self> {
        let parsed = ParsedDate::year_month_from_utf8(s)?;
        Self::from_parsed(parsed)
    }

    /// Converts a ParsedDate into a `PlainYearMonth`.
    ///
    /// Be sure to parse this using [`ParsedDate::year_month_from_utf8()`]~
    pub fn from_parsed(parsed: ParsedDate) -> TemporalResult<Self> {
        let date = parsed.record;
        // The below steps are from `ToTemporalYearMonth`
        // 10. Let isoDate be CreateISODateRecord(result.[[Year]], result.[[Month]], result.[[Day]]).
        let iso = IsoDate::new_unchecked(date.year, date.month, date.day);

        // 11. If ISOYearMonthWithinLimits(isoDate) is false, throw a RangeError exception.
        if !year_month_within_limits(iso.year, iso.month) {
            return Err(TemporalError::range().with_message("Exceeded valid range."));
        }
        debug_assert!(iso.check_validity().is_ok(), "Found invalid ParsedDate");

        let intermediate = Self::new_unchecked(iso, Calendar::new(parsed.calendar));
        // 12. Set result to ISODateToFields(calendar, isoDate, year-month).
        let fields = YearMonthCalendarFields::try_from_year_month(&intermediate)?;
        // 13. NOTE: The following operation is called with constrain regardless of the
        // value of overflow, in order for the calendar to store a canonical value in the
        // [[Day]] field of the [[ISODate]] internal slot of the result.
        // 14. Set isoDate to ? CalendarYearMonthFromFields(calendar, result, constrain).
        // 15. Return ! CreateTemporalYearMonth(isoDate, calendar).
        intermediate
            .calendar()
            .year_month_from_fields(fields, Overflow::Constrain)
    }

    /// Returns the calendar era of the current `PlainYearMonth`
    pub fn era(&self) -> Option<TinyAsciiStr<16>> {
        self.calendar().era(&self.iso)
    }

    /// Returns the calendar era year of the current `PlainYearMonth`
    pub fn era_year(&self) -> Option<i32> {
        self.calendar().era_year(&self.iso)
    }

    /// Returns the calendar year of the current `PlainYearMonth`
    pub fn year(&self) -> i32 {
        self.calendar().year(&self.iso)
    }

    /// Returns the calendar month of the current `PlainYearMonth`
    pub fn month(&self) -> u8 {
        self.calendar().month(&self.iso)
    }

    /// Returns the calendar reference day of the current `PlainYearMonth`
    pub fn reference_day(&self) -> u8 {
        self.calendar().day(&self.iso)
    }

    /// Returns the calendar month code of the current `PlainYearMonth`
    pub fn month_code(&self) -> MonthCode {
        self.calendar().month_code(&self.iso)
    }

    /// Returns the days in the calendar year of the current `PlainYearMonth`.
    pub fn days_in_year(&self) -> u16 {
        self.calendar().days_in_year(&self.iso)
    }

    /// Returns the days in the calendar month of the current `PlainYearMonth`.
    pub fn days_in_month(&self) -> u16 {
        self.calendar().days_in_month(&self.iso)
    }

    /// Returns the months in the calendar year of the current `PlainYearMonth`.
    pub fn months_in_year(&self) -> u16 {
        self.calendar().months_in_year(&self.iso)
    }

    #[inline]
    #[must_use]
    /// Returns a boolean representing whether the current `PlainYearMonth` is in a leap year.
    pub fn in_leap_year(&self) -> bool {
        self.calendar().in_leap_year(&self.iso)
    }
}

impl PlainYearMonth {
    /// Returns the Calendar value.
    #[inline]
    #[must_use]
    pub fn calendar(&self) -> &Calendar {
        &self.calendar
    }

    /// Returns the string identifier for the current calendar used.
    #[inline]
    #[must_use]
    pub fn calendar_id(&self) -> &'static str {
        self.calendar.identifier()
    }

    /// Creates a `PlainYearMonth` using the fields provided from a [`PartialYearMonth`]
    pub fn with(
        &self,
        fields: YearMonthCalendarFields,
        overflow: Option<Overflow>,
    ) -> TemporalResult<Self> {
        // 1. Let yearMonth be the this value.
        // 2. Perform ? RequireInternalSlot(yearMonth, [[InitializedTemporalYearMonth]]).
        // 3. If ? IsPartialTemporalObject(temporalYearMonthLike) is false, throw a TypeError exception.
        // 4. Let calendar be yearMonth.[[Calendar]].
        // 5. Let fields be ISODateToFields(calendar, yearMonth.[[ISODate]], year-month).
        // 6. Let partialYearMonth be ? PrepareCalendarFields(calendar, temporalYearMonthLike, « year, month, month-code », « », partial).
        if fields.is_empty() {
            return Err(TemporalError::r#type().with_enum(ErrorMessage::EmptyFieldsIsInvalid));
        }
        // 7. Set fields to CalendarMergeFields(calendar, fields, partialYearMonth).
        // 8. Let resolvedOptions be ? GetOptionsObject(options).
        // 9. Let overflow be ? GetTemporalOverflowOption(resolvedOptions).
        // 10. Let isoDate be ? CalendarYearMonthFromFields(calendar, fields, overflow).
        // 11. Return ! CreateTemporalYearMonth(isoDate, calendar).
        let overflow = overflow.unwrap_or(Overflow::Constrain);
        self.calendar.year_month_from_fields(
            fields.with_fallback_year_month(self, self.calendar.kind())?,
            overflow,
        )
    }

    /// Compares one `PlainYearMonth` to another `PlainYearMonth` using their
    /// `IsoDate` representation.
    ///
    /// # Note on Ordering.
    ///
    /// `temporal_rs` does not implement `PartialOrd`/`Ord` as `PlainYearMonth` does
    /// not fulfill all the conditions required to implement the traits. However,
    /// it is possible to compare `PlainDate`'s as their `IsoDate` representation.
    #[inline]
    #[must_use]
    pub fn compare_iso(&self, other: &Self) -> Ordering {
        self.iso.cmp(&other.iso)
    }

    /// Adds a [`Duration`] from the current `PlainYearMonth`.
    #[inline]
    pub fn add(&self, duration: &Duration, overflow: Overflow) -> TemporalResult<Self> {
        self.add_duration(duration, overflow)
    }

    /// Subtracts a [`Duration`] from the current `PlainYearMonth`.
    #[inline]
    pub fn subtract(&self, duration: &Duration, overflow: Overflow) -> TemporalResult<Self> {
        self.add_duration(&duration.negated(), overflow)
    }

    /// Returns a `Duration` representing the period of time from this `PlainYearMonth` until the other `PlainYearMonth`.
    #[inline]
    pub fn until(&self, other: &Self, settings: DifferenceSettings) -> TemporalResult<Duration> {
        self.diff(DifferenceOperation::Until, other, settings)
    }

    /// Returns a `Duration` representing the period of time from this `PlainYearMonth` since the other `PlainYearMonth`.
    #[inline]
    pub fn since(&self, other: &Self, settings: DifferenceSettings) -> TemporalResult<Duration> {
        self.diff(DifferenceOperation::Since, other, settings)
    }

    pub fn to_plain_date(&self, day: Option<CalendarFields>) -> TemporalResult<PlainDate> {
        let day_value = match &day {
            Some(fields) => fields.day.ok_or_else(|| {
                TemporalError::r#type().with_message("CalendarFields must contain a day field")
            })?,
            None => return Err(TemporalError::r#type().with_message("Day must be provided")),
        };

        let fields = CalendarFields::new()
            .with_year(self.year())
            .with_month_code(self.month_code())
            .with_day(day_value);

        // 8. Let isoDate be ? CalendarDateFromFields(calendar, mergedFields, constrain).
        self.calendar.date_from_fields(fields, Overflow::Constrain)
    }

    /// Gets the epochMilliseconds represented by this YearMonth in the given timezone
    /// (using the reference day, and noon time)
    pub fn epoch_ns_for_with_provider(
        &self,
        time_zone: TimeZone,
        provider: &(impl TimeZoneProvider + ?Sized),
    ) -> TemporalResult<EpochNanoseconds> {
        // 2. Let isoDateTime be CombineISODateAndTimeRecord(temporalYearMonth.[[ISODate]], NoonTimeRecord()).
        let iso = IsoDateTime::new(self.iso, IsoTime::noon())?;
        // 3. Let epochNs be ? GetEpochNanosecondsFor(dateTimeFormat.[[TimeZone]], isoDateTime, compatible).
        Ok(time_zone
            .get_epoch_nanoseconds_for(iso, Disambiguation::Compatible, provider)?
            .ns)
    }

    /// Gets the EpochNanoseconds represented by this YearMonth
    /// (using the reference day, noon time, and UTC timezone)
    ///
    // Useful for implementing HandleDateTimeTemporalYearMonth
    pub fn epoch_ns_for_utc(&self) -> EpochNanoseconds {
        // 2. Let isoDateTime be CombineISODateAndTimeRecord(temporalYearMonth.[[ISODate]], NoonTimeRecord()).
        // new_unchecked: PYM is supposed to support year-months outside of the ISO range as well as long
        // as the year is in range
        let iso = IsoDateTime::new_unchecked(self.iso, IsoTime::noon());
        // 3. Let epochNs be ? GetUTCEpochNanoseconds(isoDateTime).
        iso.as_nanoseconds()
    }

    /// Returns a RFC9557 IXDTF string for the current `PlainYearMonth`
    #[inline]
    pub fn to_ixdtf_string(&self, display_calendar: DisplayCalendar) -> String {
        self.to_ixdtf_writeable(display_calendar)
            .write_to_string()
            .into()
    }

    /// Returns a RFC9557 IXDTF string for the current `PlainYearMonth` as a Writeable
    #[inline]
    pub fn to_ixdtf_writeable(&self, display_calendar: DisplayCalendar) -> impl Writeable + '_ {
        let ixdtf = FormattableYearMonth {
            date: FormattableDate(self.iso_year(), self.iso_month(), self.iso.day),
            calendar: FormattableCalendar {
                show: display_calendar,
                calendar: self.calendar().identifier(),
            },
        };
        ixdtf
    }
}

impl FromStr for PlainYearMonth {
    type Err = TemporalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_utf8(s.as_bytes())
    }
}
