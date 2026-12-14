//! Hex text <-> bytes, shared by the zlib, crypto, net, udp, tls and sqlite hosts (kept out of `zlib` so that
//! module can be compiled out).

const DIGITS: &[u8; 16] = b"0123456789abcdef";

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)]);
        out.push(DIGITS[usize::from(byte & 15)]);
    }
    // SAFETY: every pushed byte is an ASCII hex digit.
    unsafe { String::from_utf8_unchecked(out) }
}

/// The value of one hex digit, or 255.
const fn nibble(digit: u8) -> u8 {
    match digit {
        b'0'..=b'9' => digit - b'0',
        b'a'..=b'f' => digit - b'a' + 10,
        b'A'..=b'F' => digit - b'A' + 10,
        _ => 255,
    }
}

/// Decodes complete pairs; a pair with a non-hex digit is skipped and a trailing odd digit is ignored.
pub(crate) fn hex_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in s.as_bytes().as_chunks::<2>().0 {
        let (high, low) = (nibble(pair[0]), nibble(pair[1]));
        if high != 255 && low != 255 {
            out.push(high << 4 | low);
        }
    }
    out
}

/// All-or-nothing decode: None for odd length or any non-hex digit.
pub(crate) fn hex_decode_strict(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in s.as_bytes().as_chunks::<2>().0 {
        let (high, low) = (nibble(pair[0]), nibble(pair[1]));
        if high == 255 || low == 255 {
            return None;
        }
        out.push(high << 4 | low);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_matches_the_old_edge_cases() {
        assert_eq!(hex_encode(&[0, 1, 0xab, 0xff]), "0001abff");
        assert_eq!(hex_decode("0001ABff"), vec![0, 1, 0xab, 0xff]);
        // old behaviour: a bad pair is skipped, an odd tail ignored (u8::from_str_radix also accepted a leading `+`)
        assert_eq!(hex_decode("00zz01f"), vec![0, 1]);
        assert_eq!(hex_decode_strict("0g"), None);
        assert_eq!(hex_decode_strict("abc"), None);
        assert_eq!(hex_decode_strict(""), Some(vec![]));
    }
}
