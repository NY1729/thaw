//! Substring search over UTF-8 bytes or UTF-16 units with a SIMD candidate filter: one step compares a block of
//! haystack positions against the needle's first unit and, shifted by `needle.len() - 1`, its last unit; only the
//! positions where both agree are compared in full. `find_scalar` is the reference `find` must agree with.
//!
//! x86-64 uses SSE2 (part of the baseline, so no runtime detection); aarch64 uses NEON (also baseline). Every vector
//! load reads `LANES` units starting at a position the driver has checked to be inside the haystack.

/// The first index `i` with `hay[i..i + needle.len()] == needle` (`Some(0)` for an empty needle).
pub fn find_scalar<T: Eq>(hay: &[T], needle: &[T]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len())
        .position(|window| window == needle)
}

/// A unit type with a block kernel: `candidates(first_at, last_at, first, last)` has bit `j` set (and only such
/// bits) exactly when `*first_at.add(j) == first && *last_at.add(j) == last`, for `j < LANES`.
pub trait Unit: Copy + Eq {
    const LANES: usize;
    /// # Safety
    /// `first_at` and `last_at` must both be valid for reading `LANES` units.
    unsafe fn candidates(
        first_at: *const Self,
        last_at: *const Self,
        first: Self,
        last: Self,
    ) -> u32;
}

/// As `find_scalar`, filtering `T::LANES` start positions per step.
pub fn find<T: Unit>(hay: &[T], needle: &[T]) -> Option<usize> {
    let m = needle.len();
    if m == 0 {
        return Some(0);
    }
    if m > hay.len() {
        return None;
    }
    let (first, last) = (needle[0], needle[m - 1]);
    let base = hay.as_ptr();
    let mut i = 0;
    // a block reads hay[i..i + LANES] and hay[i + m - 1..i + m - 1 + LANES]; every start in it has its window inside
    while i + m - 1 + T::LANES <= hay.len() {
        // SAFETY: both ranges end at or before `hay.len()` (loop condition, `m >= 1`).
        let mut mask = unsafe { T::candidates(base.add(i), base.add(i + m - 1), first, last) };
        while mask != 0 {
            let start = i + mask.trailing_zeros() as usize;
            if hay[start..start + m] == *needle {
                return Some(start);
            }
            mask &= mask - 1;
        }
        i += T::LANES;
    }
    find_scalar(&hay[i..], needle).map(|offset| i + offset)
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use std::arch::x86_64::*;

    impl super::Unit for u8 {
        const LANES: usize = 16;
        #[inline]
        unsafe fn candidates(first_at: *const u8, last_at: *const u8, first: u8, last: u8) -> u32 {
            // SAFETY: the caller guarantees 16 readable bytes at each pointer; unaligned loads; SSE2 is baseline.
            unsafe {
                let a =
                    _mm_cmpeq_epi8(_mm_loadu_si128(first_at.cast()), _mm_set1_epi8(first as i8));
                let b = _mm_cmpeq_epi8(_mm_loadu_si128(last_at.cast()), _mm_set1_epi8(last as i8));
                _mm_movemask_epi8(_mm_and_si128(a, b)) as u32
            }
        }
    }

    impl super::Unit for u16 {
        const LANES: usize = 8;
        #[inline]
        unsafe fn candidates(
            first_at: *const u16,
            last_at: *const u16,
            first: u16,
            last: u16,
        ) -> u32 {
            // SAFETY: as for `u8`, 8 units = 16 bytes at each pointer.
            unsafe {
                let a = _mm_cmpeq_epi16(
                    _mm_loadu_si128(first_at.cast()),
                    _mm_set1_epi16(first as i16),
                );
                let b =
                    _mm_cmpeq_epi16(_mm_loadu_si128(last_at.cast()), _mm_set1_epi16(last as i16));
                // each lane is 0 or -1; signed saturation keeps that per lane in one byte, then one bit per lane
                let lanes = _mm_packs_epi16(_mm_and_si128(a, b), _mm_setzero_si128());
                _mm_movemask_epi8(lanes) as u32
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod arch {
    use std::arch::aarch64::*;

    /// One bit per lane from a vector of 0x00/0xFF bytes (NEON has no movemask): gather bit `j` from byte `j`.
    #[inline]
    unsafe fn byte_mask(m: uint8x16_t) -> u32 {
        const WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
        // SAFETY: NEON is baseline on aarch64; WEIGHTS is 16 readable bytes.
        unsafe {
            let bits = vandq_u8(m, vld1q_u8(WEIGHTS.as_ptr()));
            u32::from(vaddv_u8(vget_low_u8(bits))) | (u32::from(vaddv_u8(vget_high_u8(bits))) << 8)
        }
    }

    impl super::Unit for u8 {
        const LANES: usize = 16;
        #[inline]
        unsafe fn candidates(first_at: *const u8, last_at: *const u8, first: u8, last: u8) -> u32 {
            // SAFETY: the caller guarantees 16 readable bytes at each pointer.
            unsafe {
                let a = vceqq_u8(vld1q_u8(first_at), vdupq_n_u8(first));
                let b = vceqq_u8(vld1q_u8(last_at), vdupq_n_u8(last));
                byte_mask(vandq_u8(a, b))
            }
        }
    }

    impl super::Unit for u16 {
        const LANES: usize = 8;
        #[inline]
        unsafe fn candidates(
            first_at: *const u16,
            last_at: *const u16,
            first: u16,
            last: u16,
        ) -> u32 {
            // SAFETY: the caller guarantees 8 readable units at each pointer.
            unsafe {
                let a = vceqq_u16(vld1q_u16(first_at), vdupq_n_u16(first));
                let b = vceqq_u16(vld1q_u16(last_at), vdupq_n_u16(last));
                // 0x0000/0xFFFF lanes narrow to 0x00/0xFF bytes; the high half is zero
                byte_mask(vcombine_u8(vmovn_u16(vandq_u16(a, b)), vdup_n_u8(0)))
            }
        }
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod arch {
    macro_rules! scalar_unit {
        ($t:ty) => {
            impl super::Unit for $t {
                const LANES: usize = 8;
                unsafe fn candidates(
                    first_at: *const $t,
                    last_at: *const $t,
                    first: $t,
                    last: $t,
                ) -> u32 {
                    let mut mask = 0;
                    for j in 0..8 {
                        // SAFETY: the caller guarantees 8 readable units at each pointer.
                        if unsafe { *first_at.add(j) == first && *last_at.add(j) == last } {
                            mask |= 1 << j;
                        }
                    }
                    mask
                }
            }
        };
    }
    scalar_unit!(u8);
    scalar_unit!(u16);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift64*: deterministic random inputs without a dependency
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Checks `find` against `find_scalar` with the haystack ending exactly at the end of its own allocation (so a
    /// read past it is an out-of-bounds read a sanitizer reports) and starting at every alignment mod 16 bytes.
    fn check<T: Unit + Default + std::fmt::Debug>(hay: &[T], needle: &[T]) {
        let exact_needle: Vec<T> = needle.to_vec();
        for offset in 0..16 / std::mem::size_of::<T>() {
            let mut buffer: Vec<T> = Vec::with_capacity(offset + hay.len());
            buffer.extend(std::iter::repeat_n(T::default(), offset));
            buffer.extend_from_slice(hay);
            assert_eq!(buffer.len(), buffer.capacity());
            let exact = &buffer[offset..];
            assert_eq!(
                find(exact, &exact_needle),
                find_scalar(exact, &exact_needle),
                "hay {exact:?} needle {exact_needle:?}"
            );
        }
    }

    fn differential<T: Unit + Default + std::fmt::Debug>(alphabet: &[T], seed: u64) {
        let mut rng = Rng(seed);
        for hay_len in 0..=100 {
            for _ in 0..40 {
                let hay: Vec<T> = (0..hay_len)
                    .map(|_| alphabet[rng.below(alphabet.len())])
                    .collect();
                let needle_len = rng.below(hay_len.min(20) + 2);
                // half the needles are cut from the haystack, so matches (at the start, the end, everywhere) happen
                let needle: Vec<T> = if hay_len > 0 && needle_len <= hay_len && rng.below(2) == 0 {
                    let at = rng.below(hay_len - needle_len + 1);
                    hay[at..at + needle_len].to_vec()
                } else {
                    (0..needle_len)
                        .map(|_| alphabet[rng.below(alphabet.len())])
                        .collect()
                };
                check(&hay, &needle);
            }
        }
    }

    #[test]
    fn bytes_match_scalar_reference() {
        differential(b"ab", 1);
        differential(b"abc\0", 2);
        differential(&[0x00u8, 0x7f, 0x80, 0xc3, 0xa9, 0xed, 0xa0, 0xff], 3);
        let all: Vec<u8> = (0..=255u8).collect();
        differential(&all, 4);
    }

    #[test]
    fn units_match_scalar_reference() {
        // lone and paired surrogates, the sign bit, and units whose low or high byte equals another's
        differential(&[0x61u16, 0x62], 5);
        differential(
            &[
                0xd800u16, 0xdc00, 0xdbff, 0xdfff, 0x0061, 0x6100, 0xffff, 0x8000,
            ],
            6,
        );
        let wide: Vec<u16> = (0..64).map(|i| (i * 1031) as u16).collect();
        differential(&wide, 7);
    }

    #[test]
    fn edges() {
        check::<u8>(b"", b"");
        check::<u8>(b"", b"a");
        check::<u8>(b"a", b"");
        check::<u8>(b"a", b"a");
        check::<u8>(b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab", b"ab");
        let long: Vec<u8> = std::iter::repeat_n(b'x', 1000).chain(*b"needle").collect();
        check(&long, b"needle");
        check(&long, b"needles");
        check(&long, &long);
        // first and last unit match at many positions, the middle never does
        let tricky: Vec<u8> = b"a-ba-ba-ba-ba-ba-ba-ba-ba-ba-ba-ba-b".to_vec();
        check(&tricky, b"a+b");
        check(&tricky, b"a-b");
    }
}
