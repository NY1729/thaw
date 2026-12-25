//! ASCII case mapping for `toUpperCase`/`toLowerCase`: when every byte is ASCII the result is the input with only
//! `a-z` (or `A-Z`) flipped by 0x20, which is what the Unicode root case mapping does to ASCII. `ascii_case_scalar`
//! is the reference `ascii_case` must agree with; both give `None` as soon as a non-ASCII byte is seen.
//!
//! x86-64 uses SSE2 (baseline), aarch64 NEON (baseline): 16 bytes per step, the tail scalar.

/// `bytes` with ASCII letters mapped to upper (`upper`) or lower case, or `None` when a byte is not ASCII.
#[cfg(test)]
fn ascii_case_scalar(bytes: &[u8], upper: bool) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    for &byte in bytes {
        if !byte.is_ascii() {
            return None;
        }
        out.push(if upper {
            byte.to_ascii_uppercase()
        } else {
            byte.to_ascii_lowercase()
        });
    }
    Some(out)
}

/// As `ascii_case_scalar`, 16 bytes per step.
pub(crate) fn ascii_case(bytes: &[u8], upper: bool) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    // the letters that change: `a..=z` for upper case, `A..=Z` for lower case
    let low = if upper { b'a' } else { b'A' };
    let mut i = 0;
    while i + 16 <= bytes.len() {
        // SAFETY: `bytes[i..i + 16]` is in bounds and `out` has capacity for `bytes.len()` bytes, of which `i` are
        // initialized; `block` writes exactly `out[i..i + 16]`.
        let ascii = unsafe { arch::block(bytes.as_ptr().add(i), out.as_mut_ptr().add(i), low) };
        if !ascii {
            return None;
        }
        i += 16;
        // SAFETY: the first `i` bytes are written.
        unsafe { out.set_len(i) };
    }
    for &byte in &bytes[i..] {
        if !byte.is_ascii() {
            return None;
        }
        out.push(if byte.wrapping_sub(low) < 26 {
            byte ^ 0x20
        } else {
            byte
        });
    }
    Some(out)
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use std::arch::x86_64::*;

    /// Maps 16 bytes from `src` to `dst`; `false` (with `dst` written but meaningless) when one is not ASCII.
    ///
    /// # Safety
    /// `src` must be readable and `dst` writable for 16 bytes.
    #[inline]
    pub(super) unsafe fn block(src: *const u8, dst: *mut u8, low: u8) -> bool {
        // SAFETY: the caller guarantees 16 bytes at each pointer; unaligned load/store; SSE2 is baseline.
        unsafe {
            let x = _mm_loadu_si128(src.cast());
            // with the high bit clear (checked by the movemask) the signed byte compares order like unsigned ones
            let letter = _mm_and_si128(
                _mm_cmpgt_epi8(x, _mm_set1_epi8(low as i8 - 1)),
                _mm_cmplt_epi8(x, _mm_set1_epi8(low as i8 + 26)),
            );
            _mm_storeu_si128(
                dst.cast(),
                _mm_xor_si128(x, _mm_and_si128(letter, _mm_set1_epi8(0x20))),
            );
            _mm_movemask_epi8(x) == 0
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod arch {
    use std::arch::aarch64::*;

    /// As the x86-64 `block`.
    ///
    /// # Safety
    /// `src` must be readable and `dst` writable for 16 bytes.
    #[inline]
    pub(super) unsafe fn block(src: *const u8, dst: *mut u8, low: u8) -> bool {
        // SAFETY: the caller guarantees 16 bytes at each pointer; NEON is baseline.
        unsafe {
            let x = vld1q_u8(src);
            // unsigned: x - low < 26 exactly for the 26 letters
            let letter = vcltq_u8(vsubq_u8(x, vdupq_n_u8(low)), vdupq_n_u8(26));
            vst1q_u8(dst, veorq_u8(x, vandq_u8(letter, vdupq_n_u8(0x20))));
            vmaxvq_u8(x) < 0x80
        }
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod arch {
    /// # Safety
    /// `src` must be readable and `dst` writable for 16 bytes.
    pub(super) unsafe fn block(src: *const u8, dst: *mut u8, low: u8) -> bool {
        let mut ascii = true;
        for j in 0..16 {
            // SAFETY: the caller guarantees 16 bytes at each pointer.
            unsafe {
                let byte = *src.add(j);
                ascii &= byte.is_ascii();
                *dst.add(j) = if byte.wrapping_sub(low) < 26 {
                    byte ^ 0x20
                } else {
                    byte
                };
            }
        }
        ascii
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every alignment mod 16, the input ending at the end of its own allocation (so a sanitizer sees an
    /// out-of-bounds read), both directions.
    fn check(bytes: &[u8]) {
        for offset in 0..16 {
            let mut buffer = Vec::with_capacity(offset + bytes.len());
            buffer.extend(std::iter::repeat_n(b'q', offset));
            buffer.extend_from_slice(bytes);
            assert_eq!(buffer.len(), buffer.capacity());
            let exact = &buffer[offset..];
            for upper in [false, true] {
                assert_eq!(
                    ascii_case(exact, upper),
                    ascii_case_scalar(exact, upper),
                    "{exact:?} upper={upper}"
                );
            }
        }
    }

    #[test]
    fn matches_scalar_reference() {
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545_f491_4f6c_dd1d)
        };
        for len in 0..=100 {
            for round in 0..60 {
                let bytes: Vec<u8> = (0..len)
                    .map(|_| match round % 3 {
                        // the letters' neighbours: @ A Z [ ` a z { and the high-bit edge
                        0 => b"@AZ[`az{\x00\x7f"[(next() % 10) as usize],
                        1 => (next() % 128) as u8,
                        _ => next() as u8,
                    })
                    .collect();
                check(&bytes);
            }
            // one non-ASCII byte at every position
            for at in 0..len {
                let mut bytes = vec![b'm'; len];
                bytes[at] = 0x80 | (at as u8);
                check(&bytes);
            }
        }
        let all: Vec<u8> = (0..=255u8).collect();
        check(&all);
        let ascii: Vec<u8> = (0..128u8).collect();
        check(&ascii);
    }

    #[test]
    fn root_case_mapping_of_ascii_is_the_letter_flip() {
        let ascii: Vec<u8> = (0..128u8).collect();
        let text = std::str::from_utf8(&ascii).unwrap();
        assert_eq!(
            ascii_case(&ascii, true).unwrap(),
            text.to_uppercase().as_bytes()
        );
        assert_eq!(
            ascii_case(&ascii, false).unwrap(),
            text.to_lowercase().as_bytes()
        );
    }
}
