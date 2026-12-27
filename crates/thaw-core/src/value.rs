//! A JavaScript value in one 64-bit word (NaN boxing in JavaScriptCore's arrangement).
//!
//! | word | meaning |
//! |---|---|
//! | `0` | empty: "an exception is pending" as a return value, a hole in storage |
//! | top 16 bits zero, low 3 bits zero | pointer to a heap cell, used without masking |
//! | `0x02`, `0x06`, `0x07`, `0x0a` | null, false, true, undefined |
//! | top 15 bits set | int32 in the low half |
//! | anything else | a double, stored as its bits plus 2^49 |

const INT_TAG: u64 = 0xfffe_0000_0000_0000;
pub(crate) const DOUBLE_OFFSET: u64 = 1 << 49;
/// Bits that no cell pointer has.
pub(crate) const NOT_CELL: u64 = INT_TAG | 0b111;
/// The one NaN that is stored; other payloads could land in the int32 range.
pub(crate) const NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(transparent)]
pub struct Value(u64);

impl Value {
    pub const EMPTY: Value = Value(0);
    pub const NULL: Value = Value(0x02);
    pub const FALSE: Value = Value(0x06);
    pub const TRUE: Value = Value(0x07);
    pub const UNDEFINED: Value = Value(0x0a);

    #[inline]
    pub fn bits(self) -> u64 {
        self.0
    }

    #[inline]
    pub fn bool(b: bool) -> Value {
        Value(0x06 | b as u64)
    }

    #[inline]
    pub fn int(i: i32) -> Value {
        Value(INT_TAG | i as u32 as u64)
    }

    /// A number, as an int32 word when that loses nothing (`-0` stays a double).
    #[inline]
    pub fn number(n: f64) -> Value {
        let i = n as i32;
        if i as f64 == n && (i != 0 || n.is_sign_positive()) {
            return Value::int(i);
        }
        let bits = if n.is_nan() { NAN_BITS } else { n.to_bits() };
        Value(bits + DOUBLE_OFFSET)
    }

    /// A pointer to a heap cell (non-null, 8-byte aligned, as the heap hands them out).
    #[inline]
    pub fn cell(p: *mut u8) -> Value {
        debug_assert!(!p.is_null() && (p as u64) & NOT_CELL == 0);
        Value(p as u64)
    }

    #[inline]
    pub fn is_int(self) -> bool {
        self.0 >= INT_TAG
    }

    #[inline]
    pub fn is_number(self) -> bool {
        self.0 >= DOUBLE_OFFSET
    }

    #[inline]
    pub fn as_int(self) -> Option<i32> {
        self.is_int().then_some(self.0 as i32)
    }

    #[inline]
    pub fn as_number(self) -> Option<f64> {
        if self.is_int() {
            Some(self.0 as i32 as f64)
        } else if self.is_number() {
            Some(f64::from_bits(self.0 - DOUBLE_OFFSET))
        } else {
            None
        }
    }

    #[inline]
    pub fn as_bool(self) -> Option<bool> {
        (self.0 | 1 == 0x07).then_some(self.0 == 0x07)
    }

    #[inline]
    pub fn as_cell(self) -> Option<*mut u8> {
        (self.0 != 0 && self.0 & NOT_CELL == 0).then_some(self.0 as *mut u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_word_reads_back_as_itself() {
        for n in [
            0.0,
            1.0,
            -1.0,
            0.5,
            -0.0,
            2147483647.0,
            2147483648.0,
            -2147483648.0,
            f64::MAX,
            f64::MIN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
        ] {
            let v = Value::number(n);
            assert_eq!(v.as_number().map(f64::to_bits), Some(n.to_bits()), "{n}");
            assert!(v.as_cell().is_none() && v.as_bool().is_none(), "{n}");
        }
        // NaNs with any payload become the one stored NaN, not an int32
        for bits in [u64::MAX, 0xfffe_0000_0000_0001, 0x7ff0_0000_0000_0001] {
            let v = Value::number(f64::from_bits(bits));
            assert!(v.as_number().is_some_and(f64::is_nan) && !v.is_int());
        }
        assert_eq!(Value::number(7.0).as_int(), Some(7));
        assert_eq!(Value::number(-0.0).as_int(), None);
        for v in [
            Value::EMPTY,
            Value::NULL,
            Value::UNDEFINED,
            Value::TRUE,
            Value::FALSE,
        ] {
            assert!(v.as_cell().is_none() && v.as_number().is_none());
        }
        assert_eq!(Value::bool(true).as_bool(), Some(true));
        assert_eq!(Value::bool(false).as_bool(), Some(false));
        assert_eq!(Value::UNDEFINED.as_bool(), None);
        let mut word = 0u64;
        let p = (&mut word as *mut u64).cast::<u8>();
        assert_eq!(Value::cell(p).as_cell(), Some(p));
    }
}
