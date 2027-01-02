//! A small cache of recently built arena strings, so that `s.length`, `s.charCodeAt(i)` and friends on a long string
//! do not rescan (and, for non-ASCII text, re-decode) it on every call (they were O(length) per call).
//!
//! An entry knows the byte length, whether the string is pure ASCII (checked once, lazily), and for non-ASCII text the
//! decoded UTF-16 units (decoded once, lazily).
//!
//! Soundness rests on three facts, each enforced here or at the one place it can change:
//!  * Only the three producers in `strings.rs` that allocate with `thaw_arena_alloc` note a string
//!    (`arena_string`, the concat inside `thaw_string_append_owned`, and its in-place growth). Strings that come
//!    from anywhere else (owned `CString`s, literals, foreign pointers, JIT builders) are never in the cache, so an
//!    address reused by one of those can never hit.
//!  * Arena memory is handed out by a bump allocator and is reused only after a reset. Every reset bumps
//!    `GENERATION` (`bump_generation`, called first thing in `reset_inner`), which invalidates every entry.
//!  * The only in-place rewrite of a published string is `thaw_string_append_owned` growing its owned buffer; it
//!    re-notes the string (new length, everything else forgotten) in the same call.
//!
//! The oracle (`THAW_CHECK_STRCACHE=1`, `set_oracle`, or `cfg(test)`) recomputes everything from the bytes on every
//! hit and asserts it equals what the cache answered.

use std::cell::{Cell, RefCell};
use std::ffi::c_char;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};

const SLOTS: usize = 1024;
/// Only strings at least this long are worth decoding and keeping a UTF-16 copy of.
const MIN_UTF16_BYTES: usize = 64;
/// Strings shorter than this are not cached at all (scanning them costs about as much as the lookup).
const MIN_NOTED_BYTES: usize = 64;

#[derive(Clone, Default)]
struct Slot {
    pointer: usize,
    length: usize,
    /// `None` until checked.
    ascii: Option<bool>,
    utf16: Option<Rc<[u16]>>,
    /// A shared copy of the bytes, made once for callers that keep them.
    bytes: Option<Rc<[u8]>>,
}

thread_local! {
    static TABLE: RefCell<Vec<Slot>> = const { RefCell::new(Vec::new()) };
    /// `TABLE`'s pointers again: nearly every string is short and in no slot, and finding that out here costs one
    /// load instead of borrowing the table.
    static KEYS: [Cell<(usize, usize)>; SLOTS] = const { [const { Cell::new((0, 0)) }; SLOTS] };
}

fn key_at(at: usize) -> usize {
    KEYS.with(|keys| keys[at].get().0)
}

/// What the cache knows about a string.
pub enum Cached {
    /// Pure ASCII: UTF-16 units are the bytes; this is the length.
    Ascii(usize),
    /// Not ASCII: the UTF-16 units of the string.
    Utf16(Rc<[u16]>),
}

/// 0 unset, 1 off, 2 on.
static ORACLE: AtomicU8 = AtomicU8::new(0);

/// Forces the oracle on or off (tests).
pub fn set_oracle(on: bool) {
    ORACLE.store(if on { 2 } else { 1 }, Ordering::Relaxed);
}

fn oracle_on() -> bool {
    match ORACLE.load(Ordering::Relaxed) {
        0 => {
            let on = cfg!(test)
                || std::env::var_os("THAW_CHECK_STRCACHE").is_some_and(|value| value == "1");
            ORACLE.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
        state => state == 2,
    }
}

fn index(pointer: usize) -> usize {
    ((pointer >> 3).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) & (SLOTS - 1)
}

/// After an arena reset (a metadata reset hook, which runs before any release callback can read a string): a bulk
/// reset forgets everything; a tracing reset keeps the entries of the strings it did not reclaim (their memory is
/// not reused), so a long-lived string stays cached across the resets that happen inside a loop.
fn prune(tracing: bool) {
    TABLE.with(|table| {
        for (at, slot) in table.borrow_mut().iter_mut().enumerate() {
            if !tracing || slot.pointer == 0 || crate::was_reclaimed(slot.pointer) {
                *slot = Slot::default();
                KEYS.with(|keys| keys[at].set((0, 0)));
            }
        }
    });
}

thread_local! {
    static HOOKED: Cell<bool> = const { Cell::new(false) };
}

/// Records a string just built (or just grown in place) in the arena: `length` bytes at `pointer`.
pub(crate) fn note(pointer: *const c_char, length: usize) {
    let at = index(pointer as usize);
    if length < MIN_NOTED_BYTES && key_at(at) != pointer as usize {
        return;
    }
    if !HOOKED.with(|hooked| hooked.replace(true)) {
        crate::register_metadata_reset_hook(prune);
    }
    TABLE.with(|table| {
        let mut table = table.borrow_mut();
        if table.is_empty() {
            table.resize(SLOTS, Slot::default());
        }
        let slot = &mut table[at];
        if length < MIN_NOTED_BYTES {
            // a short string is cheap to scan: do not let a stream of them (the pieces of a `slice` loop) evict the
            // long strings the cache is for; an older entry for this very address would be stale, drop it
            *slot = Slot::default();
            KEYS.with(|keys| keys[at].set((0, 0)));
            return;
        }
        *slot = Slot {
            pointer: pointer as usize,
            length,
            ascii: None,
            utf16: None,
            bytes: None,
        };
        KEYS.with(|keys| keys[at].set((pointer as usize, 0)));
    });
}

/// The UTF-16 units of `pointer`, decoded once and kept while the string is in the cache (`None` when it is not).
/// For callers that need the units of an ASCII string too, such as a regular expression run over it repeatedly.
///
/// # Safety
/// As for `lookup`.
pub unsafe fn units(pointer: *const c_char) -> Option<Rc<[u16]>> {
    let at = index(pointer as usize);
    if pointer.is_null() || key_at(at) != pointer as usize {
        return None;
    }
    TABLE.with(|table| {
        let mut table = table.borrow_mut();
        let slot = table.get_mut(at)?;
        if slot.pointer != pointer as usize {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), slot.length) };
        Some(
            slot.utf16
                .get_or_insert_with(|| crate::wtf8_decode_utf16(bytes).into())
                .clone(),
        )
    })
}

/// A shared copy of the bytes of `pointer`, made once while the string is in the cache (`None` when it is not).
///
/// # Safety
/// As for `lookup`.
pub unsafe fn shared_bytes(pointer: *const c_char) -> Option<Rc<[u8]>> {
    let at = index(pointer as usize);
    if pointer.is_null() || key_at(at) != pointer as usize {
        return None;
    }
    TABLE.with(|table| {
        let mut table = table.borrow_mut();
        let slot = table.get_mut(at)?;
        if slot.pointer != pointer as usize {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), slot.length) };
        Some(slot.bytes.get_or_insert_with(|| bytes.into()).clone())
    })
}

/// The length of `pointer` when the cache already knows it is ASCII: one load, for `length` and `charCodeAt`.
/// `None` also under the oracle, so a checked run goes through `lookup`.
#[inline]
pub fn known_ascii_length(pointer: *const c_char) -> Option<usize> {
    let (key, length) = KEYS.with(|keys| keys[index(pointer as usize)].get());
    (key == pointer as usize && length != 0 && ORACLE.load(Ordering::Relaxed) == 1)
        .then(|| length - 1)
}

/// The cached view of `pointer`, when it is a string built by one of the noting producers in this generation.
///
/// # Safety
/// `pointer` must be null or a valid NUL-terminated string, or a registered string of its registered length.
pub unsafe fn lookup(pointer: *const c_char) -> Option<Cached> {
    let at = index(pointer as usize);
    // the second word of a key is `length + 1` once the string is known to be ASCII: the common case, answered
    // without borrowing the table
    let (key, ascii_length) = KEYS.with(|keys| keys[at].get());
    if pointer.is_null() || key != pointer as usize {
        return None;
    }
    let slow = || {
        TABLE.with(|table| {
            let mut table = table.borrow_mut();
            let slot = table.get_mut(at)?;
            if slot.pointer != pointer as usize {
                return None;
            }
            let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), slot.length) };
            let ascii = *slot.ascii.get_or_insert_with(|| bytes.is_ascii());
            if ascii {
                KEYS.with(|keys| keys[at].set((slot.pointer, slot.length + 1)));
                return Some(Cached::Ascii(slot.length));
            }
            if slot.length < MIN_UTF16_BYTES {
                return None;
            }
            let units = slot
                .utf16
                .get_or_insert_with(|| crate::wtf8_decode_utf16(bytes).into());
            Some(Cached::Utf16(units.clone()))
        })
    };
    let hit = match ascii_length {
        0 => slow(),
        length => Some(Cached::Ascii(length - 1)),
    };
    if let (true, Some(hit)) = (oracle_on(), &hit) {
        let bytes = unsafe { crate::NativeStr::from_ptr(pointer) }.to_bytes();
        match hit {
            Cached::Ascii(length) => assert!(
                bytes.len() == *length && bytes.is_ascii(),
                "string cache: cached ASCII length {length} but the string is {} bytes (ascii: {})",
                bytes.len(),
                bytes.is_ascii()
            ),
            Cached::Utf16(units) => assert!(
                **units == *crate::wtf8_decode_utf16(bytes),
                "string cache: cached UTF-16 units differ from the decoded string"
            ),
        }
    }
    hit
}
