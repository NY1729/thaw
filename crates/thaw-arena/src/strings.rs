//! Length metadata preserves embedded NULs without changing the pointer ABI.
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, CStr, CString};
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Multiplicative hasher for pointer keys (no DoS exposure: keys are addresses).
#[derive(Default)]
pub(crate) struct PtrHasher(u64);

impl Hasher for PtrHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    fn write_usize(&mut self, n: usize) {
        self.0 = (self.0.rotate_left(5) ^ n as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type PtrMap<V> = HashMap<usize, V, BuildHasherDefault<PtrHasher>>;

/// Set once any owned NUL-embedded string exists; until then reads skip the global lock.
static OWNED_USED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static LENGTHS: RefCell<PtrMap<(usize, bool)>> = RefCell::new(PtrMap::default());
    static OWNED_EXCEPTIONS: RefCell<HashMap<usize, Rc<crate::exception::ExceptionPacket>>> = RefCell::new(HashMap::new());
    static NATIVE_ERROR_ALIASES: RefCell<HashMap<usize, usize>> = RefCell::new(HashMap::new());
}

/// Records that the owned string `copy` is a text copy of the framed Error at `identity`. The copy
/// keeps that Error alive, and stays its alias, for as long as the arena mark reaches the copy.
pub fn register_native_error_alias(copy: *const c_char, identity: usize) {
    if copy.is_null() || identity == 0 {
        return;
    }
    crate::register_reset_hook(prune_native_error_aliases);
    let previous =
        NATIVE_ERROR_ALIASES.with(|table| table.borrow_mut().insert(copy as usize, identity));
    crate::replace_reference(copy as usize, previous.unwrap_or(0), identity);
}

/// The framed identity recorded for a caught-Error text copy, if any.
pub fn native_error_alias(pointer: usize) -> Option<usize> {
    NATIVE_ERROR_ALIASES.with(|table| table.borrow().get(&pointer).copied())
}

fn prune_native_error_aliases(tracing: bool) {
    NATIVE_ERROR_ALIASES.with(|table| {
        table
            .borrow_mut()
            .retain(|&copy, _| tracing && crate::has_references(copy))
    });
}

/// Binds a private exception packet to one trusted owned result string.
/// The address is the authority; its bytes are never parsed for a token.
pub fn bind_owned_exception(
    pointer: *const c_char,
    packet: Rc<crate::exception::ExceptionPacket>,
) -> bool {
    if pointer.is_null() {
        return false;
    }
    OWNED_EXCEPTIONS.with(|entries| {
        let mut entries = entries.borrow_mut();
        if entries.contains_key(&(pointer as usize)) {
            return false;
        }
        entries.insert(pointer as usize, packet);
        true
    })
}

/// Transfers the packet bound to the exact owned callback result pointer.
pub fn take_owned_exception(
    pointer: *const c_char,
) -> Option<Rc<crate::exception::ExceptionPacket>> {
    if pointer.is_null() {
        return None;
    }
    OWNED_EXCEPTIONS.with(|entries| entries.borrow_mut().remove(&(pointer as usize)))
}

/// Borrows the authenticated packet associated with an owned result pointer.
pub fn owned_exception(pointer: *const c_char) -> Option<Rc<crate::exception::ExceptionPacket>> {
    if pointer.is_null() {
        return None;
    }
    OWNED_EXCEPTIONS.with(|entries| entries.borrow().get(&(pointer as usize)).cloned())
}

/// Registers bytes owned by a native exception packet so embedded NULs remain data.
pub fn register_exception_bytes(pointer: *const c_char, length: usize) {
    if !pointer.is_null() {
        LENGTHS.with(|lengths| {
            // Exception packet bytes live in a Rust-owned Box, not the resettable arena.
            // Keep their embedded-NUL length metadata until the packet releases them.
            lengths
                .borrow_mut()
                .insert(pointer as usize, (length, true));
        });
    }
}

pub fn unregister_exception_bytes(pointer: *const c_char) {
    if !pointer.is_null() {
        LENGTHS.with(|lengths| {
            lengths.borrow_mut().remove(&(pointer as usize));
        });
    }
}

fn owned_lengths() -> &'static Mutex<PtrMap<usize>> {
    // ponytail: one process-wide lock for owned lengths; shard only if allocation contention is measured.
    static OWNED: OnceLock<Mutex<PtrMap<usize>>> = OnceLock::new();
    OWNED.get_or_init(|| Mutex::new(PtrMap::default()))
}

fn graph_transfers() -> &'static Mutex<HashMap<usize, Vec<u8>>> {
    static TRANSFERS: OnceLock<Mutex<HashMap<usize, Vec<u8>>>> = OnceLock::new();
    TRANSFERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Grants one decoder invocation authority over an owned graph string.
/// The exact pointer and bytes bind the transfer; embedded lease IDs alone
/// never authorize retaining a host handle.
/// # Safety
/// `pointer` must be a live owned string from a trusted graph producer.
pub unsafe fn register_owned_graph_wire(pointer: *const c_char) -> bool {
    if pointer.is_null() {
        return false;
    }
    let bytes = unsafe { NativeStr::from_ptr(pointer) }.to_bytes().to_vec();
    let mut transfers = graph_transfers().lock().unwrap();
    if transfers.contains_key(&(pointer as usize)) {
        return false;
    }
    transfers.insert(pointer as usize, bytes);
    true
}

/// Consumes a grant only when both the pointer identity and bytes match.
/// # Safety
/// `pointer` must be a live native string for this call.
pub unsafe fn take_owned_graph_wire(pointer: *const c_char) -> bool {
    unsafe { take_owned_graph_wire_snapshot(pointer) }.is_some_and(|(_, bytes_match)| bytes_match)
}

/// Consumes a grant and returns its trusted producer snapshot together with
/// whether the live bytes still match. Consumers can reject mutations while
/// retiring only leases from the original snapshot.
/// # Safety
/// `pointer` must be a live native string for this call.
pub unsafe fn take_owned_graph_wire_snapshot(pointer: *const c_char) -> Option<(Vec<u8>, bool)> {
    if pointer.is_null() {
        return None;
    }
    let expected = graph_transfers()
        .lock()
        .unwrap()
        .remove(&(pointer as usize));
    expected.map(|bytes| {
        let bytes_match = bytes == unsafe { NativeStr::from_ptr(pointer) }.to_bytes();
        (bytes, bytes_match)
    })
}

/// A borrowed native string; unregistered pointers retain ordinary C semantics.
pub struct NativeStr<'a>(&'a [u8]);

impl<'a> NativeStr<'a> {
    /// # Safety
    /// `pointer` must reference a live registered string or a NUL-terminated C string.
    pub unsafe fn from_ptr(pointer: *const c_char) -> Self {
        // A null `string` is JavaScript `undefined` (a tagged template's
        // invalid-escape cooked entry); it stringifies as such.
        if pointer.is_null() {
            return Self(b"undefined");
        }
        let length = LENGTHS
            .with(|lengths| {
                lengths
                    .borrow()
                    .get(&(pointer as usize))
                    .map(|&(length, _)| length)
            })
            .or_else(|| {
                if !OWNED_USED.load(Ordering::Relaxed) {
                    return None;
                }
                owned_lengths()
                    .lock()
                    .unwrap()
                    .get(&(pointer as usize))
                    .copied()
            });
        Self(match length {
            Some(length) => unsafe { std::slice::from_raw_parts(pointer.cast(), length) },
            None => unsafe { CStr::from_ptr(pointer) }.to_bytes(),
        })
    }
    pub fn to_bytes(&self) -> &'a [u8] {
        self.0
    }
    pub fn to_str(&self) -> Result<&'a str, std::str::Utf8Error> {
        std::str::from_utf8(self.0)
    }
    pub fn to_string_lossy(&self) -> Cow<'a, str> {
        String::from_utf8_lossy(self.0)
    }
    pub fn as_ptr(&self) -> *const c_char {
        self.0.as_ptr().cast()
    }
}

/// # Safety
/// `pointer` must reference `length` initialized bytes followed by a NUL, in a buffer just allocated with
/// `thaw_arena_alloc` (every caller: generated concatenation and FFI string copies, `arena_string`,
/// `thaw_string_append_owned`, and the JIT builders, which register only real arena allocations): the string cache
/// (`string_cache.rs`) takes the registration as "a fresh arena string".
#[no_mangle]
pub unsafe extern "C" fn thaw_string_register(
    pointer: *const c_char,
    length: usize,
) -> *const c_char {
    super::string_cache::note(pointer, length);
    let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), length) };
    if bytes.contains(&0) {
        LENGTHS.with(|lengths| {
            lengths
                .borrow_mut()
                .insert(pointer as usize, (length, false));
        });
    }
    pointer
}

/// # Safety
/// As for `thaw_string_register`, with process-lifetime storage.
#[no_mangle]
pub unsafe extern "C" fn thaw_string_register_literal(
    pointer: *const c_char,
    length: usize,
) -> *const c_char {
    LENGTHS.with(|lengths| {
        lengths
            .borrow_mut()
            .insert(pointer as usize, (length, true));
    });
    pointer
}

/// Appends `right` to `left` for a loop-local `s += right`, growing in place
/// when `left` is the buffer this call previously produced for the same
/// variable. `state` is `[owned, length, capacity]`; codegen zeroes `owned`
/// at loop entry and again on every read of the variable, so an owned buffer
/// is never reachable from anywhere but the variable and in-place growth
/// cannot change a string some alias still holds.
/// # Safety
/// `left`/`right` must be live native strings; `state` three writable words.
#[no_mangle]
pub unsafe extern "C" fn thaw_string_append_owned(
    left: *const c_char,
    right: *const c_char,
    state: *mut usize,
) -> *const c_char {
    let right_bytes = unsafe { NativeStr::from_ptr(right) }.to_bytes();
    let [owned, length, capacity] = (unsafe { std::slice::from_raw_parts_mut(state, 3) }) else {
        unreachable!()
    };
    let right_clean = !right_bytes.contains(&0);
    if *owned != 0 && *owned == left as usize && right_clean {
        let total = *length + right_bytes.len();
        if total < *capacity {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    right_bytes.as_ptr(),
                    left.cast_mut().cast::<u8>().add(*length),
                    right_bytes.len(),
                );
                left.cast_mut().cast::<u8>().add(total).write(0);
            }
            *length = total;
            // the one in-place rewrite of a published string: its cached length and ASCII-ness are stale now
            super::string_cache::note(left, total);
            return left;
        }
    }
    let left_bytes = unsafe { NativeStr::from_ptr(left) }.to_bytes();
    let total = left_bytes.len() + right_bytes.len();
    let was_owned = *owned != 0 && *owned == left as usize;
    let clean = right_clean && !left_bytes.contains(&0);
    // Spare room only for NUL-free results; doubling once the buffer proved
    // to be growing, a small margin on the first append.
    let spare = if !clean {
        0
    } else if was_owned {
        total
    } else {
        total / 8 + 16
    };
    let output = super::thaw_arena_alloc(total + spare + 1, 1);
    if output.is_null() {
        return std::ptr::null();
    }
    unsafe {
        std::ptr::copy_nonoverlapping(left_bytes.as_ptr(), output, left_bytes.len());
        std::ptr::copy_nonoverlapping(
            right_bytes.as_ptr(),
            output.add(left_bytes.len()),
            right_bytes.len(),
        );
        output.add(total).write(0);
        thaw_string_register(output.cast(), total);
    }
    super::string_cache::note(output.cast(), total);
    if clean {
        *owned = output as usize;
        *length = total;
        *capacity = total + spare + 1;
    } else {
        *owned = 0;
    }
    output.cast()
}

/// # Safety
/// `pointer` must reference a live native or C string.
#[no_mangle]
pub unsafe extern "C" fn thaw_string_byte_length(pointer: *const c_char) -> usize {
    unsafe { NativeStr::from_ptr(pointer) }.to_bytes().len()
}

/// Copies bytes into invocation-managed native string storage.
pub fn arena_string(bytes: &[u8]) -> *mut c_char {
    let Some(size) = bytes.len().checked_add(1) else {
        return std::ptr::null_mut();
    };
    let pointer = super::thaw_arena_alloc(size, 1);
    if !pointer.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len());
            pointer.add(bytes.len()).write(0);
            thaw_string_register(pointer.cast(), bytes.len());
        }
        super::string_cache::note(pointer.cast(), bytes.len());
    }
    pointer.cast()
}

/// Creates an owned native string, paired with `destroy_string`.
pub fn owned_string(bytes: impl AsRef<[u8]>) -> *mut c_char {
    let bytes = bytes.as_ref();
    if !bytes.contains(&0) {
        return CString::new(bytes).unwrap().into_raw();
    }
    let mut buffer = bytes.to_vec();
    buffer.push(0);
    let pointer = Box::into_raw(buffer.into_boxed_slice()) as *mut u8;
    OWNED_USED.store(true, Ordering::Relaxed);
    owned_lengths()
        .lock()
        .unwrap()
        .insert(pointer as usize, bytes.len());
    pointer.cast()
}

/// # Safety
/// `pointer` must be null or an owned native/C string, destroyed exactly once.
pub unsafe fn destroy_string(pointer: *const c_char) {
    // Takes ownership, so callers holding a `*const` (e.g. FFI result structs) need no cast.
    let pointer = pointer.cast_mut();
    if pointer.is_null() {
        return;
    }
    let exception =
        OWNED_EXCEPTIONS.with(|entries| entries.borrow_mut().remove(&(pointer as usize)));
    drop(exception);
    if NATIVE_ERROR_ALIASES
        .with(|table| table.borrow_mut().remove(&(pointer as usize)))
        .is_some()
    {
        crate::forget_references(pointer as usize);
    }
    graph_transfers()
        .lock()
        .unwrap()
        .remove(&(pointer as usize));
    let length = if OWNED_USED.load(Ordering::Relaxed) {
        owned_lengths().lock().unwrap().remove(&(pointer as usize))
    } else {
        None
    };
    if let Some(length) = length {
        unsafe {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                pointer.cast::<u8>(),
                length + 1,
            )))
        };
    } else {
        unsafe { drop(CString::from_raw(pointer)) };
    }
}

pub(crate) fn reset_lengths(tracing: bool) {
    LENGTHS.with(|lengths| {
        lengths.borrow_mut().retain(|&pointer, &mut (_, literal)| {
            literal || (tracing && !super::was_reclaimed(pointer))
        })
    });
}

// ---- WTF-8 <-> UTF-16 codec -------------------------------------------------
//
// Thaw native strings are WTF-8 with length metadata for embedded NULs:
// ordinary UTF-8, extended so
// a lone UTF-16 surrogate (which valid UTF-8 cannot represent) is encoded as
// its 3-byte WTF-8 sequence. `wtf8_decode_utf16` preserves lone surrogates
// where `std::str::from_utf8_lossy` would replace one with 3 U+FFFD (one per
// invalid byte of the 3-byte surrogate sequence).

fn wtf8_continuation(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}

/// Decodes WTF-8 bytes to UTF-16 code units, preserving lone surrogates.
/// Malformed bytes decode as U+FFFD (one per stray byte).
pub fn wtf8_decode_utf16(bytes: &[u8]) -> Vec<u16> {
    // all-ASCII input (the common case) widens byte for byte
    if bytes.is_ascii() {
        return bytes.iter().map(|&b| u16::from(b)).collect();
    }
    let mut units = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let first = bytes[index];
        if first < 0x80 {
            units.push(u16::from(first));
            index += 1;
        } else if (0xC2..=0xDF).contains(&first) {
            if index + 1 < bytes.len() && wtf8_continuation(bytes[index + 1]) {
                let code = ((u32::from(first) & 0x1F) << 6) | (u32::from(bytes[index + 1]) & 0x3F);
                units.push(code as u16);
                index += 2;
            } else {
                units.push(0xFFFD);
                index += 1;
            }
        } else if (0xE0..=0xEF).contains(&first) {
            if index + 2 < bytes.len()
                && wtf8_continuation(bytes[index + 1])
                && wtf8_continuation(bytes[index + 2])
            {
                let code = ((u32::from(first) & 0x0F) << 12)
                    | ((u32::from(bytes[index + 1]) & 0x3F) << 6)
                    | (u32::from(bytes[index + 2]) & 0x3F);
                // 0xD800-0xDFFF is allowed here: a lone surrogate.
                units.push(code as u16);
                index += 3;
            } else {
                units.push(0xFFFD);
                index += 1;
            }
        } else if (0xF0..=0xF4).contains(&first) {
            if index + 3 < bytes.len()
                && wtf8_continuation(bytes[index + 1])
                && wtf8_continuation(bytes[index + 2])
                && wtf8_continuation(bytes[index + 3])
            {
                let code = ((u32::from(first) & 0x07) << 18)
                    | ((u32::from(bytes[index + 1]) & 0x3F) << 12)
                    | ((u32::from(bytes[index + 2]) & 0x3F) << 6)
                    | (u32::from(bytes[index + 3]) & 0x3F);
                if (0x10000..=0x10FFFF).contains(&code) {
                    let code = code - 0x10000;
                    units.push(0xD800 + (code >> 10) as u16);
                    units.push(0xDC00 + (code & 0x3FF) as u16);
                    index += 4;
                } else {
                    units.push(0xFFFD);
                    index += 1;
                }
            } else {
                units.push(0xFFFD);
                index += 1;
            }
        } else {
            units.push(0xFFFD);
            index += 1;
        }
    }
    units
}

/// Appends the WTF-8 encoding of a single code point (allowing a lone
/// surrogate in 0xD800-0xDFFF as its 3-byte sequence).
pub fn wtf8_push_code_point(bytes: &mut Vec<u8>, code: u32) {
    if code < 0x80 {
        bytes.push(code as u8);
    } else if code < 0x800 {
        bytes.push(0xC0 | (code >> 6) as u8);
        bytes.push(0x80 | (code & 0x3F) as u8);
    } else if code < 0x10000 {
        bytes.push(0xE0 | (code >> 12) as u8);
        bytes.push(0x80 | ((code >> 6) & 0x3F) as u8);
        bytes.push(0x80 | (code & 0x3F) as u8);
    } else {
        bytes.push(0xF0 | (code >> 18) as u8);
        bytes.push(0x80 | ((code >> 12) & 0x3F) as u8);
        bytes.push(0x80 | ((code >> 6) & 0x3F) as u8);
        bytes.push(0x80 | (code & 0x3F) as u8);
    }
}

/// Encodes UTF-16 code units to WTF-8, combining a valid surrogate pair
/// into one astral code point and leaving a lone surrogate as a 3-byte
/// sequence.
pub fn wtf8_encode_utf16(units: &[u16]) -> Vec<u8> {
    // all-ASCII input narrows byte for byte, without a push per code point
    if units.iter().all(|&u| u < 0x80) {
        return units.iter().map(|&u| u as u8).collect();
    }
    let mut bytes = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit)
            && index + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[index + 1])
        {
            let code = 0x10000
                + ((u32::from(unit) - 0xD800) << 10)
                + (u32::from(units[index + 1]) - 0xDC00);
            wtf8_push_code_point(&mut bytes, code);
            index += 2;
        } else {
            wtf8_push_code_point(&mut bytes, u32::from(unit));
            index += 1;
        }
    }
    bytes
}

/// Replaces UTF-16 string matches with ECMAScript string substitution patterns.
pub fn utf16_replace(value: &[u16], search: &[u16], replacement: &[u16], all: bool) -> Vec<u16> {
    let mut output = Vec::new();
    let mut cursor = 0;
    while cursor <= value.len() {
        let found = if search.is_empty() {
            Some(cursor)
        } else {
            value[cursor..]
                .windows(search.len())
                .position(|part| part == search)
                .map(|offset| cursor + offset)
        };
        let Some(start) = found else { break };
        let end = start + search.len();
        output.extend_from_slice(&value[cursor..start]);
        let mut index = 0;
        while index < replacement.len() {
            if replacement[index] == b'$' as u16 && index + 1 < replacement.len() {
                let fragment = match replacement[index + 1] {
                    x if x == b'$' as u16 => Some(&replacement[index..index + 1]),
                    x if x == b'&' as u16 => Some(&value[start..end]),
                    x if x == b'`' as u16 => Some(&value[..start]),
                    x if x == b'\'' as u16 => Some(&value[end..]),
                    _ => None,
                };
                if let Some(fragment) = fragment {
                    output.extend_from_slice(fragment);
                    index += 2;
                    continue;
                }
            }
            output.push(replacement[index]);
            index += 1;
        }
        cursor = end;
        if !all {
            break;
        }
        if search.is_empty() {
            if cursor == value.len() {
                break;
            }
            output.push(value[cursor]);
            cursor += 1;
        }
    }
    output.extend_from_slice(&value[cursor..]);
    output
}

/// Maps contiguous valid UTF-16 text while preserving lone surrogates unchanged.
pub fn utf16_map_segments(units: &[u16], mut map: impl FnMut(&str, &mut Vec<u16>)) -> Vec<u16> {
    let mut output = Vec::with_capacity(units.len());
    let mut segment = String::new();
    for character in char::decode_utf16(units.iter().copied()) {
        match character {
            Ok(character) => segment.push(character),
            Err(error) => {
                map(&segment, &mut output);
                segment.clear();
                output.push(error.unpaired_surrogate());
            }
        }
    }
    map(&segment, &mut output);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_owned_grows_in_place_only_for_the_owned_buffer() {
        let mut state = [0usize; 3];
        let x = c"x".as_ptr();
        let mut current = arena_string(b"").cast_const();
        let mut moves = 0;
        let mut alias = current;
        for step in 0..500 {
            let next = unsafe { thaw_string_append_owned(current, x, state.as_mut_ptr()) };
            moves += usize::from(next != current);
            if step == 100 {
                // A read revokes ownership: the alias must keep its length.
                state[0] = 0;
                alias = next;
            }
            current = next;
        }
        assert!(moves < 30, "{moves} copies for 500 appends");
        assert_eq!(
            unsafe { NativeStr::from_ptr(current) }.to_bytes().len(),
            500
        );
        assert_eq!(unsafe { NativeStr::from_ptr(alias) }.to_bytes().len(), 101);
        // Embedded NULs are never grown in place and keep their length.
        let mut state = [0usize; 3];
        let nul = arena_string(b"a\0b").cast_const();
        let joined = unsafe { thaw_string_append_owned(nul, nul, state.as_mut_ptr()) };
        assert_eq!(
            unsafe { NativeStr::from_ptr(joined) }.to_bytes(),
            b"a\0ba\0b"
        );
        assert_eq!(state[0], 0);
    }

    #[test]
    fn exception_byte_lengths_survive_arena_reset_until_packet_release() {
        let bytes = b"before\0after";
        let pointer = crate::owned_string(bytes);
        register_exception_bytes(pointer, bytes.len());
        crate::thaw_arena_reset();
        assert_eq!(unsafe { NativeStr::from_ptr(pointer) }.to_bytes(), bytes);
        unregister_exception_bytes(pointer);
        unsafe { crate::destroy_string(pointer) };
    }

    #[test]
    fn a_null_string_reads_as_undefined() {
        assert_eq!(
            unsafe { NativeStr::from_ptr(std::ptr::null()) }.to_bytes(),
            b"undefined"
        );
    }

    #[test]
    fn wtf8_preserves_lone_surrogates_and_embedded_nul() {
        let units = [0xd800, 0, 0xdc00, 0xd83d, 0xde00];
        assert_eq!(wtf8_decode_utf16(&wtf8_encode_utf16(&units)), units);
        assert_eq!(wtf8_encode_utf16(&[0xd800]), [0xed, 0xa0, 0x80]);
    }

    #[test]
    fn utf16_replacement_preserves_units_and_substitution_patterns() {
        let value = [0xd800, b'a' as u16, 0xdc00];
        let replacement = [b'$' as u16, b'&' as u16, b'$' as u16, b'$' as u16];
        assert_eq!(
            utf16_replace(&value, &[b'a' as u16], &replacement, false),
            [0xd800, b'a' as u16, b'$' as u16, 0xdc00]
        );
        assert_eq!(
            utf16_replace(&[0xd800, 0xdc00], &[], &[b'-' as u16], true),
            [b'-' as u16, 0xd800, b'-' as u16, 0xdc00, b'-' as u16]
        );
    }

    #[test]
    fn case_segments_keep_context_and_lone_surrogates() {
        let units = [0xd800, 0x039f, 0x03a3, 0xdc00, 0x00df];
        assert_eq!(
            utf16_map_segments(&units, |text, output| output
                .extend(text.to_lowercase().encode_utf16())),
            [0xd800, 0x03bf, 0x03c2, 0xdc00, 0x00df]
        );
        assert_eq!(
            utf16_map_segments(&units, |text, output| output
                .extend(text.to_uppercase().encode_utf16())),
            [0xd800, 0x039f, 0x03a3, 0xdc00, 0x0053, 0x0053]
        );
    }

    #[test]
    fn native_and_c_strings_keep_distinct_lengths() {
        let pointer = owned_string(b"a\0b");
        assert_eq!(unsafe { NativeStr::from_ptr(pointer) }.to_bytes(), b"a\0b");
        assert_eq!(
            unsafe { NativeStr::from_ptr(c"abc".as_ptr()) }.to_bytes(),
            b"abc"
        );
        unsafe { destroy_string(pointer) };
    }

    #[test]
    fn owned_string_keeps_embedded_nul_across_threads() {
        let pointer = owned_string(b"a\0b") as usize;
        std::thread::spawn(move || {
            let pointer = pointer as *mut c_char;
            assert_eq!(unsafe { NativeStr::from_ptr(pointer) }.to_bytes(), b"a\0b");
            unsafe { destroy_string(pointer) };
        })
        .join()
        .unwrap();
    }
}
