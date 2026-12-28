//! Conversions and operators that need no interpreter: everything here is defined on primitives.

use crate::heap::Heap;
use crate::string::{is_string, units};
use crate::value::Value;

/// Number::toString (ECMA-262 6.1.6.1.20), radix 10.
pub fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n < 0.0 {
        return format!("-{}", number_to_string(-n));
    }
    if n.is_infinite() {
        return "Infinity".into();
    }
    // every integer below 2^53 is exact, and most numbers that become strings are such
    if n.fract() == 0.0 && n < 9_007_199_254_740_992.0 {
        return (n as u64).to_string();
    }
    // Rust's `{:e}` gives the shortest digits that read back
    let e = format!("{n:e}");
    let (mantissa, exponent) = e.split_once('e').expect("scientific notation");
    let digits: String = mantissa.chars().filter(|&c| c != '.').collect();
    let k = digits.len() as i32;
    let point = exponent.parse::<i32>().expect("an exponent") + 1;
    if k <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - k) as usize))
    } else if 0 < point && point <= 21 {
        format!(
            "{}.{}",
            &digits[..point as usize],
            &digits[point as usize..]
        )
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat((-point) as usize))
    } else {
        let sign = if point > 0 { '+' } else { '-' };
        let rest = if k > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        format!("{}{rest}e{sign}{}", &digits[..1], (point - 1).abs())
    }
}

/// StringToNumber.
pub fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = t.strip_prefix(prefix) {
            if digits.is_empty() {
                return f64::NAN;
            }
            return digits
                .chars()
                .try_fold(0.0, |n, c| {
                    c.to_digit(radix).map(|d| n * radix as f64 + d as f64)
                })
                .unwrap_or(f64::NAN);
        }
    }
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    if body == "Infinity" {
        return if t.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // Rust also reads "inf" and "nan", which JavaScript does not
    if body
        .chars()
        .any(|c| !(c.is_ascii_digit() || "+-.eE".contains(c)))
    {
        return f64::NAN;
    }
    t.parse().unwrap_or(f64::NAN)
}

/// The text of a string value.
pub fn text(s: Value) -> String {
    // SAFETY: callers pass live strings, and the units are copied out at once.
    String::from_utf16_lossy(unsafe { units(s) })
}

pub fn truthy(v: Value) -> bool {
    if let Some(n) = v.as_number() {
        return n != 0.0 && !n.is_nan();
    }
    if is_string(v) {
        // SAFETY: a live string.
        return !unsafe { units(v) }.is_empty();
    }
    !(v == Value::FALSE || v == Value::NULL || v == Value::UNDEFINED)
}

pub fn nullish(v: Value) -> bool {
    v == Value::NULL || v == Value::UNDEFINED
}

/// `===`
pub fn strict_equals(a: Value, b: Value) -> bool {
    if let (Some(x), Some(y)) = (a.as_number(), b.as_number()) {
        return x == y;
    }
    // SAFETY: live strings.
    // two atoms with different addresses differ
    let atom = |v: Value| unsafe { Heap::flag(v.as_cell().expect("a string is a cell")) };
    a == b
        || (is_string(a)
            && is_string(b)
            && !(atom(a) && atom(b))
            && unsafe { units(a) == units(b) })
}

pub fn to_int32(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    (n.trunc().rem_euclid(4294967296.0) as u64) as u32 as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_and_parse_as_javascript_does() {
        for (n, s) in [
            (0.1, "0.1"),
            (-0.0, "0"),
            (100.0, "100"),
            (1e21, "1e+21"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (123456.789, "123456.789"),
            (-1.5e300, "-1.5e+300"),
            (1.0 / 3.0, "0.3333333333333333"),
        ] {
            assert_eq!(number_to_string(n), s);
        }
        assert_eq!(string_to_number(" 0x1f "), 31.0);
        assert_eq!(string_to_number("-2.5e1"), -25.0);
        assert!(string_to_number("inf").is_nan() && string_to_number("1px").is_nan());
        assert_eq!(to_int32(4294967297.0), 1);
        assert_eq!(to_int32(-1.5), -1);
    }
}
