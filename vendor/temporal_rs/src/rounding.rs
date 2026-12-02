//! Implementation of increment rounding functionality

use crate::{
    options::{RoundingMode, UnsignedRoundingMode},
    TemporalResult, TemporalUnwrap,
};

use core::{
    cmp::Ordering,
    num::NonZeroU128,
    ops::{Div, Neg},
};

use num_traits::float::FloatCore;
use num_traits::{ConstZero, Euclid, FromPrimitive, NumCast, Signed, ToPrimitive};

pub(crate) trait Roundable:
    Euclid + Div + PartialOrd + Signed + FromPrimitive + ToPrimitive + NumCast + ConstZero + Copy
{
    /// Is dividend an exact multiple of divisor?
    fn is_exact(dividend: Self, divisor: Self) -> bool;
    /// Compare dividend/divisor with the midpoint of result_floor/result_ceil.
    fn compare_remainder(dividend: Self, divisor: Self) -> Ordering;
    fn is_even_cardinal(dividend: Self, divisor: Self) -> bool;
    /// Return dividend/divisor rounded down (floor)
    fn result_floor(dividend: Self, divisor: Self) -> i128;
    /// Return dividend/divisor rounded up (ceil)
    fn result_ceil(dividend: Self, divisor: Self) -> i128 {
        Self::result_floor(dividend, divisor) + 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub(crate) struct IncrementRounder<T: Roundable> {
    sign: bool,
    dividend: T,
    divisor: T,
}

impl<T: Roundable> IncrementRounder<T> {
    #[inline]
    pub(crate) fn from_signed_num(number: T, increment: NonZeroU128) -> TemporalResult<Self> {
        let increment = <T as NumCast>::from(increment.get()).temporal_unwrap()?;
        Ok(Self {
            sign: number >= T::ZERO,
            dividend: number,
            divisor: increment,
        })
    }
}

impl<T: Roundable> IncrementRounder<T> {
    #[inline]
    /// https://tc39.es/proposal-temporal/#sec-temporal-roundnumbertoincrement
    pub fn round(&self, mode: RoundingMode) -> i128 {
        let unsigned_rounding_mode = mode.get_unsigned_round_mode(self.sign);

        let dividend = if self.sign {
            self.dividend
        } else {
            -self.dividend
        };

        let mut rounded =
            apply_unsigned_rounding_mode(dividend, self.divisor, unsigned_rounding_mode);
        if !self.sign {
            rounded = rounded.neg();
        }
        // TODO: Add unit tests for the below
        let divisor = <i128 as NumCast>::from(self.divisor);
        debug_assert!(divisor.is_some(), "increment is representable by a u64");
        rounded.saturating_mul(divisor.unwrap_or_default())
    }
    #[inline]
    /// https://tc39.es/proposal-temporal/#sec-temporal-roundnumbertoincrementasifpositive
    pub fn round_as_if_positive(&self, mode: RoundingMode) -> i128 {
        // 2. Let unsignedRoundingMode be GetUnsignedRoundingMode(roundingMode, positive).
        let unsigned_rounding_mode = mode.get_unsigned_round_mode(true);

        // 5. Let rounded be ApplyUnsignedRoundingMode(quotient, r1, r2, unsignedRoundingMode).
        let rounded =
            apply_unsigned_rounding_mode(self.dividend, self.divisor, unsigned_rounding_mode);

        // TODO: Add unit tests for the below
        let divisor = <i128 as NumCast>::from(self.divisor);
        debug_assert!(divisor.is_some(), "increment is representable by a u64");
        rounded.saturating_mul(divisor.unwrap_or_default())
    }
}

impl Roundable for i128 {
    fn is_exact(dividend: Self, divisor: Self) -> bool {
        dividend.rem_euclid(divisor) == 0
    }

    fn compare_remainder(dividend: Self, divisor: Self) -> Ordering {
        let midway = divisor.div_euclid(2);
        let cmp = dividend.rem_euclid(divisor).cmp(&midway);
        if cmp == Ordering::Equal && divisor.rem_euclid(2) != 0 {
            Ordering::Less
        } else {
            cmp
        }
    }

    fn is_even_cardinal(dividend: Self, divisor: Self) -> bool {
        Roundable::result_floor(dividend, divisor).rem_euclid(2) == 0
    }

    fn result_floor(dividend: Self, divisor: Self) -> i128 {
        dividend.div_euclid(divisor)
    }
}

impl Roundable for f64 {
    fn is_exact(dividend: Self, divisor: Self) -> bool {
        let quotient_abs = (dividend / divisor).abs();
        quotient_abs == quotient_abs.floor()
    }

    fn compare_remainder(dividend: Self, divisor: Self) -> Ordering {
        let quotient = dividend / divisor;
        let d1 = quotient - FloatCore::floor(quotient);
        let d2 = FloatCore::ceil(quotient) - quotient;
        let result = d1.partial_cmp(&d2);
        debug_assert!(
            result.is_some(),
            "Should never have non-finite floats in rounding code"
        );
        result.unwrap_or(Ordering::Equal)
    }

    fn is_even_cardinal(dividend: Self, divisor: Self) -> bool {
        let quotient = dividend / divisor;
        (FloatCore::floor(quotient) / (FloatCore::ceil(quotient) - FloatCore::floor(quotient))
            % 2.0)
            == 0.0
    }

    fn result_floor(dividend: Self, divisor: Self) -> i128 {
        Euclid::div_euclid(&dividend, &divisor) as i128
    }
}

impl Roundable for i64 {
    fn is_exact(dividend: Self, divisor: Self) -> bool {
        dividend.rem_euclid(divisor) == 0
    }

    fn compare_remainder(dividend: Self, divisor: Self) -> Ordering {
        let midway = divisor.div_euclid(2);
        let cmp = dividend.rem_euclid(divisor).cmp(&midway);
        if cmp == Ordering::Equal && divisor.rem_euclid(2) != 0 {
            Ordering::Less
        } else {
            cmp
        }
    }

    fn is_even_cardinal(dividend: Self, divisor: Self) -> bool {
        Roundable::result_floor(dividend, divisor).rem_euclid(2) == 0
    }

    fn result_floor(dividend: Self, divisor: Self) -> i128 {
        dividend.div_euclid(divisor).into()
    }
}

/// Applies the unsigned rounding mode.
fn apply_unsigned_rounding_mode<T: Roundable>(
    dividend: T,
    divisor: T,
    unsigned_rounding_mode: UnsignedRoundingMode,
) -> i128 {
    // (x is dividend / divisor)

    // (from RoundNumberToIncrement, RoundNumberToIncrementAsIfPositive)
    // 5. Let r1 be the largest integer such that r1 ≤ quotient.
    // 6. Let r2 be the smallest integer such that r2 > quotient.
    let r1 = Roundable::result_floor(dividend, divisor);
    let r2 = Roundable::result_ceil(dividend, divisor);

    // is_floor
    // 1. If x is equal to r1, return r1.
    if Roundable::is_exact(dividend, divisor) {
        return r1;
    }
    // 2. Assert: r1 < x < r2.
    // 3. Assert: unsignedRoundingMode is not undefined.

    // 4. If unsignedRoundingMode is zero, return r1.
    if unsigned_rounding_mode == UnsignedRoundingMode::Zero {
        return r1;
    };
    // 5. If unsignedRoundingMode is infinity, return r2.
    if unsigned_rounding_mode == UnsignedRoundingMode::Infinity {
        return r2;
    };

    // 6. Let d1 be x – r1.
    // 7. Let d2 be r2 – x.
    // 8. If d1 < d2, return r1.
    // 9. If d2 < d1, return r2.
    match Roundable::compare_remainder(dividend, divisor) {
        Ordering::Less => r1,
        Ordering::Greater => r2,
        Ordering::Equal => {
            // 10. Assert: d1 is equal to d2.
            // 11. If unsignedRoundingMode is half-zero, return r1.
            if unsigned_rounding_mode == UnsignedRoundingMode::HalfZero {
                return r1;
            };
            // 12. If unsignedRoundingMode is half-infinity, return r2.
            if unsigned_rounding_mode == UnsignedRoundingMode::HalfInfinity {
                return r2;
            };
            // 13. Assert: unsignedRoundingMode is half-even.
            debug_assert!(unsigned_rounding_mode == UnsignedRoundingMode::HalfEven);
            // 14. Let cardinality be (r1 / (r2 – r1)) modulo 2.
            // 15. If cardinality is 0, return r1.
            if Roundable::is_even_cardinal(dividend, divisor) {
                return r1;
            }
            // 16. Return r2.
            r2
        }
    }
}
