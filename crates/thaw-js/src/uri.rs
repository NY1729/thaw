//! `encodeURI`, `encodeURIComponent`, `decodeURI`, `decodeURIComponent`, `escape` and `unescape` over UTF-16 units
//! (spec Encode / Decode / B.2.1): a lone surrogate is a `URIError` to encode, and `escape` splits an astral char
//! into its two surrogate units.

fn alnum(u: u16) -> bool {
    u < 128 && (u as u8).is_ascii_alphanumeric()
}

fn hex(u: u16) -> Option<u8> {
    char::from_u32(u32::from(u))
        .and_then(|c| c.to_digit(16))
        .map(|d| d as u8)
}

fn push_hex(out: &mut Vec<u16>, b: u8) {
    out.push(u16::from(b'%'));
    for d in [b >> 4, b & 15] {
        out.push(u16::from(b"0123456789ABCDEF"[d as usize]));
    }
}

/// Encode: `None` is a `URIError` (a lone surrogate).
pub(crate) fn encode(units: &[u16], keep: &str) -> Option<Vec<u16>> {
    let mut out = Vec::with_capacity(units.len());
    for r in char::decode_utf16(units.iter().copied()) {
        let c = r.ok()?;
        if c.is_ascii() && (alnum(c as u16) || keep.contains(c)) {
            out.push(c as u16);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                push_hex(&mut out, b);
            }
        }
    }
    Some(out)
}

/// `%XX` at `k` as a byte.
fn byte_at(units: &[u16], k: usize) -> Option<u8> {
    if units.get(k) != Some(&u16::from(b'%')) {
        return None;
    }
    Some(hex(*units.get(k + 1)?)? << 4 | hex(*units.get(k + 2)?)?)
}

/// Decode: `None` is a `URIError`; an ASCII char in `preserve` stays escaped.
pub(crate) fn decode(units: &[u16], preserve: &str) -> Option<Vec<u16>> {
    let mut out = Vec::with_capacity(units.len());
    let mut k = 0;
    while k < units.len() {
        if units[k] != u16::from(b'%') {
            out.push(units[k]);
            k += 1;
            continue;
        }
        let b = byte_at(units, k)?;
        if b & 0x80 == 0 {
            if preserve.contains(b as char) {
                out.extend_from_slice(&units[k..k + 3]);
            } else {
                out.push(u16::from(b));
            }
            k += 3;
            continue;
        }
        let n = b.leading_ones() as usize;
        if !(2..=4).contains(&n) {
            return None;
        }
        let mut bytes = vec![b];
        for i in 1..n {
            let c = byte_at(units, k + 3 * i)?;
            if c & 0xC0 != 0x80 {
                return None;
            }
            bytes.push(c);
        }
        let ch = std::str::from_utf8(&bytes).ok()?.chars().next()?;
        let mut buf = [0u16; 2];
        out.extend_from_slice(ch.encode_utf16(&mut buf));
        k += 3 * n;
    }
    Some(out)
}

pub(crate) fn escape(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    for &u in units {
        if alnum(u) || (u < 128 && "@*_+-./".contains(u as u8 as char)) {
            out.push(u);
        } else if u < 256 {
            push_hex(&mut out, u as u8);
        } else {
            out.extend("%u".encode_utf16());
            for s in [12, 8, 4, 0] {
                out.push(u16::from(b"0123456789ABCDEF"[(u >> s & 15) as usize]));
            }
        }
    }
    out
}

pub(crate) fn unescape(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    let mut k = 0;
    while k < units.len() {
        let u = units[k];
        if u == u16::from(b'%') {
            if units.get(k + 1) == Some(&u16::from(b'u')) {
                let d: Option<Vec<u8>> = (2..6)
                    .map(|i| units.get(k + i).and_then(|&x| hex(x)))
                    .collect();
                if let Some(d) = d {
                    out.push(d.iter().fold(0u16, |a, &x| a << 4 | u16::from(x)));
                    k += 6;
                    continue;
                }
            }
            if let Some(b) = byte_at(units, k) {
                out.push(u16::from(b));
                k += 3;
                continue;
            }
        }
        out.push(u);
        k += 1;
    }
    out
}
