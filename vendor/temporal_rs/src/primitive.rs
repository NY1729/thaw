//! Implementation of the FiniteF64 primitive

use core::cmp::Ordering;

use crate::{error::ErrorMessage, TemporalError, TemporalResult};
use num_traits::float::FloatCore;
use num_traits::{AsPrimitive, FromPrimitive, PrimInt};

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct FiniteF64(pub(crate) f64);

impl core::fmt::Display for FiniteF64 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_fmt(format_args!("{}", self.0))
    }
}

impl FiniteF64 {
    #[inline]
    pub fn as_inner(&self) -> f64 {
        self.0
    }

    #[inline]
    pub fn is_zero(&self) -> bool {
        self.0 == 0.0
    }

    #[inline]
    pub fn negate(&self) -> Self {
        if !self.is_zero() {
            Self(-self.0)
        } else {
            *self
        }
    }

    #[inline]
    pub fn abs(&self) -> Self {
        Self(self.0.abs())
    }

    #[inline]
    pub fn checked_add(&self, other: &Self) -> TemporalResult<Self> {
        let result = Self(self.0 + other.0);
        if !result.0.is_finite() {
            return Err(TemporalError::range().with_enum(ErrorMessage::NumberNotFinite));
        }
        Ok(result)
    }

    #[inline]
    pub fn checked_mul_add(&self, a: FiniteF64, b: FiniteF64) -> TemporalResult<Self> {
        let result = Self(core_maths::CoreFloat::mul_add(self.0, a.0, b.0));
        if !result.0.is_finite() {
            return Err(TemporalError::range().with_enum(ErrorMessage::NumberNotFinite));
        }
        Ok(result)
    }

    #[inline]
    pub fn checked_div(&self, other: &Self) -> TemporalResult<Self> {
        let result = Self(self.0 / other.0);
        if !result.0.is_finite() {
            return Err(TemporalError::range().with_enum(ErrorMessage::NumberNotFinite));
        }
        Ok(result)
    }

    pub fn copysign(&self, other: f64) -> Self {
        if !self.is_zero() {
            Self(self.0.copysign(other))
        } else {
            *self
        }
    }

    /// Returns an integer of type `T` if if value is integral
    pub fn as_integer_if_integral<T: PrimInt + AsPrimitive<f64>>(&self) -> TemporalResult<T>
    where
        f64: AsPrimitive<T>,
    {
        if self.0 != FloatCore::trunc(self.0) {
            return Err(TemporalError::range().with_enum(ErrorMessage::NumberNotIntegral));
        }
        Ok(self.0.as_())
    }

    /// Truncate the current `FiniteF64` to an integer `T`
    pub fn as_integer_with_truncation<T: PrimInt + AsPrimitive<f64>>(&self) -> T
    where
        f64: AsPrimitive<T>,
    {
        let clamped =
            num_traits::clamp(self.as_inner(), T::min_value().as_(), T::max_value().as_());
        clamped.as_()
    }

    /// Truncate the current `FiniteF64` to an integer `T`, throwing an error if the value is not positive.
    pub fn as_positive_integer_with_truncation<T: PrimInt + AsPrimitive<f64>>(
        &self,
    ) -> TemporalResult<T>
    where
        f64: AsPrimitive<T>,
        i8: AsPrimitive<T>,
    {
        let truncated_value = self.as_integer_with_truncation::<T>();
        if truncated_value <= 0i8.as_() {
            return Err(TemporalError::range().with_enum(ErrorMessage::NumberNotPositive));
        }
        Ok(truncated_value)
    }
}

impl AsPrimitive<i64> for FiniteF64 {
    fn as_(self) -> i64 {
        self.0 as i64
    }
}

impl AsPrimitive<i128> for FiniteF64 {
    fn as_(self) -> i128 {
        self.0 as i128
    }
}

impl TryFrom<f64> for FiniteF64 {
    type Error = TemporalError;
    fn try_from(value: f64) -> Result<Self, Self::Error> {
        if !value.is_finite() {
            return Err(TemporalError::range().with_enum(ErrorMessage::NumberNotFinite));
        }
        Ok(Self(value))
    }
}

impl TryFrom<i64> for FiniteF64 {
    type Error = TemporalError;
    fn try_from(value: i64) -> Result<Self, Self::Error> {
        let result = f64::from_i64(value)
            .ok_or(TemporalError::range().with_enum(ErrorMessage::NumberOutOfRange))?;
        Ok(Self(result))
    }
}

impl TryFrom<u64> for FiniteF64 {
    type Error = TemporalError;
    fn try_from(value: u64) -> Result<Self, Self::Error> {
        let result = f64::from_u64(value)
            .ok_or(TemporalError::range().with_enum(ErrorMessage::NumberOutOfRange))?;
        Ok(Self(result))
    }
}

impl TryFrom<i128> for FiniteF64 {
    type Error = TemporalError;
    fn try_from(value: i128) -> Result<Self, Self::Error> {
        let result = f64::from_i128(value)
            .ok_or(TemporalError::range().with_enum(ErrorMessage::NumberOutOfRange))?;
        debug_assert!(result.is_finite());
        Ok(Self(result))
    }
}

impl TryFrom<u128> for FiniteF64 {
    type Error = TemporalError;
    fn try_from(value: u128) -> Result<Self, Self::Error> {
        let result = f64::from_u128(value)
            .ok_or(TemporalError::range().with_enum(ErrorMessage::NumberOutOfRange))?;
        debug_assert!(result.is_finite());
        Ok(Self(result))
    }
}

impl From<i8> for FiniteF64 {
    fn from(value: i8) -> Self {
        Self(f64::from(value))
    }
}

impl From<i16> for FiniteF64 {
    fn from(value: i16) -> Self {
        Self(f64::from(value))
    }
}

impl From<i32> for FiniteF64 {
    fn from(value: i32) -> Self {
        Self(f64::from(value))
    }
}

impl From<u8> for FiniteF64 {
    fn from(value: u8) -> Self {
        Self(f64::from(value))
    }
}

impl From<u16> for FiniteF64 {
    fn from(value: u16) -> Self {
        Self(f64::from(value))
    }
}

impl From<u32> for FiniteF64 {
    fn from(value: u32) -> Self {
        Self(f64::from(value))
    }
}

impl PartialEq<f64> for FiniteF64 {
    fn eq(&self, other: &f64) -> bool {
        self.0 == *other
    }
}

impl PartialOrd<f64> for FiniteF64 {
    fn partial_cmp(&self, other: &f64) -> Option<core::cmp::Ordering> {
        self.0.partial_cmp(other)
    }
}

impl Eq for FiniteF64 {}

impl Ord for FiniteF64 {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.0.partial_cmp(&other.0) {
            Some(ordering) => ordering,
            None => {
                debug_assert!(false, "could not compare finite f64: {self} {other}");
                Ordering::Equal
            }
        }
    }
}

impl PartialOrd for FiniteF64 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// An intermediate primitive type for calculating
/// double64 results.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DoubleDouble {
    pub(crate) hi: f64,
    pub(crate) lo: f64,
}

impl DoubleDouble {
    /// Creates a `DoubleDouble` from the product of two `f64` values.
    pub(crate) fn mul(a: f64, b: f64) -> Self {
        // Mul
        let product = a * b;
        let error = core_maths::CoreFloat::mul_add(a, b, -product);
        Self {
            hi: product,
            lo: error,
        }
    }

    /// Creates a `DoubleDouble` from the sum of two `f64` values.
    pub(crate) fn sum(one: f64, two: f64) -> Self {
        // Sum
        let sum = one + two;

        // Calculate error
        let calc_one = sum - one;
        let calc_two = sum - two;
        let two_roundoff = two - calc_one;
        let one_roundoff = one - calc_two;
        let error = one_roundoff + two_roundoff;

        Self { hi: sum, lo: error }
    }
}

impl From<i128> for DoubleDouble {
    fn from(value: i128) -> Self {
        let hi = value as f64;
        let lo = (value - hi as i128) as f64;
        Self { hi, lo }
    }
}
