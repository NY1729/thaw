//! Hex text <-> bytes, shared by the zlib, crypto, net, udp, tls and sqlite hosts (kept out of `zlib` so that
//! module can be compiled out).

const DIGITS: &[u8; 16] = b"0123456789abcdef";
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `btoa`: `None` when a character is above U+00FF.
pub(crate) fn btoa(s: &str) -> Option<String> {
    if s.chars().any(|c| c as u32 > 255) {
        return None;
    }
    let bytes: Vec<u8> = s.chars().map(|c| c as u8).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(*c.get(1).unwrap_or(&0)) << 8
            | u32::from(*c.get(2).unwrap_or(&0));
        let ch = |sh: u32| B64[(n >> sh & 63) as usize] as char;
        out.push(ch(18));
        out.push(ch(12));
        out.push(if c.len() > 1 { ch(6) } else { '=' });
        out.push(if c.len() > 2 { ch(0) } else { '=' });
    }
    Some(out)
}

/// `atob` (forgiving-base64 decode): `None` when the text is not correctly encoded.
pub(crate) fn atob(s: &str) -> Option<String> {
    let mut t: Vec<char> = s.chars().filter(|c| !"\t\n\x0c\r ".contains(*c)).collect();
    if t.len().is_multiple_of(4) {
        for _ in 0..2 {
            if t.last() == Some(&'=') {
                t.pop();
            }
        }
    }
    if t.len() % 4 == 1
        || t.iter()
            .any(|c| !(c.is_ascii_alphanumeric() || *c == '+' || *c == '/'))
    {
        return None;
    }
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut out = String::with_capacity(t.len() * 3 / 4);
    for c in t {
        let v = B64.iter().position(|&b| b as char == c).unwrap_or(0) as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(char::from((acc >> bits & 255) as u8));
        }
    }
    Some(out)
}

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
