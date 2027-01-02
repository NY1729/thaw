use thaw_arena::{wtf8_decode_utf16, wtf8_encode_utf16, wtf8_push_code_point};

/// `true` when the UTF-16 code units contain no lone surrogate.
fn wtf8_is_well_formed(bytes: &[u8]) -> bool {
    let units = wtf8_decode_utf16(bytes);
    units.iter().enumerate().all(|(index, &unit)| {
        !(0xD800..=0xDFFF).contains(&unit)
            || ((0xD800..=0xDBFF).contains(&unit)
                && units.get(index + 1).is_some_and(|next| (0xDC00..=0xDFFF).contains(next)))
            || ((0xDC00..=0xDFFF).contains(&unit)
                && index > 0 && (0xD800..=0xDBFF).contains(&units[index - 1]))
    })
}

/// Replaces every *lone* surrogate with U+FFFD (the `toWellFormed` result),
/// leaving valid surrogate pairs untouched.
fn wtf8_to_well_formed(bytes: &[u8]) -> Vec<u8> {
    let units = wtf8_decode_utf16(bytes);
    let mut out = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit)
            && index + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[index + 1])
        {
            out.push(unit);
            out.push(units[index + 1]);
            index += 2;
        } else if (0xD800..=0xDFFF).contains(&unit) {
            out.push(0xFFFD);
            index += 1;
        } else {
            out.push(unit);
            index += 1;
        }
    }
    wtf8_encode_utf16(&out)
}

/// Reads a native string pointer as its raw WTF-8 bytes.
///
/// # Safety
/// `value` must be non-null and reference a NUL-terminated byte string.
unsafe fn wtf8_bytes<'a>(value: *const c_char) -> &'a [u8] {
    unsafe { thaw_arena::NativeStr::from_ptr(value) }.to_bytes()
}

/// Case-maps a WTF-8 string, preserving lone surrogates (which have no
/// case mapping).
///
/// # Safety
/// `value` must be non-null and reference a NUL-terminated WTF-8 string.
unsafe fn wtf8_case_map(value: *const c_char, upper: bool, language: &icu_locale_core::LanguageIdentifier) -> *const c_char {
    let bytes = unsafe { wtf8_bytes(value) };
    // ASCII text under the root mapping (not a locale's, e.g. Turkish `i`) only flips its letters
    if *language == icu_locale_core::LanguageIdentifier::UNKNOWN {
        if let Some(mapped) = crate::simd_case::ascii_case(bytes, upper) {
            return arena_wtf8(&mapped).map_or(std::ptr::null(), |value| value.cast());
        }
    }
    let units = wtf8_decode_utf16(bytes);
    let mapper = icu_casemap::CaseMapperBorrowed::new();
    let out = thaw_arena::utf16_map_segments(&units, |segment, output| {
        let mapped = if upper {
            mapper.uppercase_to_string(segment, language)
        } else {
            mapper.lowercase_to_string(segment, language)
        };
        output.extend(mapped.encode_utf16());
    });
    arena_wtf8(&wtf8_encode_utf16(&out)).map_or(std::ptr::null(), |value| value.cast())
}

/// The substring of `value` selected by `range(utf16_length) -> (start, end)` in UTF-16 units.
/// ASCII text slices its bytes directly; anything else goes through a UTF-16 decode.
///
/// # Safety
/// `value` must be non-null and reference a valid NUL-terminated WTF-8 string.
unsafe fn utf16_range_string(value: *const c_char, range: impl Fn(usize) -> (usize, usize)) -> *const c_char {
    // a string the cache knows (`thaw_arena::cached_string`): the cost is the size of the result, not of the string
    match unsafe { thaw_arena::cached_string(value) } {
        Some(thaw_arena::Cached::Ascii(length)) => {
            let bytes = unsafe { std::slice::from_raw_parts(value.cast::<u8>(), length) };
            let (start, end) = range(length);
            return arena_wtf8(&bytes[start..end]).map_or(std::ptr::null(), |value| value.cast());
        }
        Some(thaw_arena::Cached::Utf16(units)) => {
            let (start, end) = range(units.len());
            return arena_wtf8(&wtf8_encode_utf16(&units[start..end]))
                .map_or(std::ptr::null(), |value| value.cast());
        }
        None => {}
    }
    let bytes = unsafe { wtf8_bytes(value) };
    if bytes.is_ascii() {
        let (start, end) = range(bytes.len());
        return arena_wtf8(&bytes[start..end]).map_or(std::ptr::null(), |value| value.cast());
    }
    let units = wtf8_decode_utf16(bytes);
    let (start, end) = range(units.len());
    arena_wtf8(&wtf8_encode_utf16(&units[start..end])).map_or(std::ptr::null(), |value| value.cast())
}

/// Allocates a NUL-terminated copy of raw WTF-8 bytes in the arena,
/// preserving both embedded NULs and lone surrogates.
fn arena_wtf8(bytes: &[u8]) -> Option<*const u8> {
    let pointer = thaw_arena::arena_string(bytes);
    (!pointer.is_null()).then_some(pointer.cast())
}

/// `console.group` nesting (in spaces) and whether the next console fragment starts a line.
static CONSOLE_INDENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CONSOLE_AT_LINE_START: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

fn console_write_all(descriptor: i32, bytes: &[u8]) {
    let mut remaining = bytes;
    while !remaining.is_empty() {
        let count = unsafe { libc::write(descriptor, remaining.as_ptr().cast(), remaining.len() as _) };
        if count > 0 {
            remaining = &remaining[count as usize..];
        } else {
            match std::io::Error::last_os_error().kind() {
                std::io::ErrorKind::Interrupted => {}
                // A parent may hand down a non-blocking pipe: wait for room instead of dropping the rest.
                #[cfg(unix)]
                std::io::ErrorKind::WouldBlock => {
                    let mut ready = libc::pollfd { fd: descriptor, events: libc::POLLOUT, revents: 0 };
                    unsafe { libc::poll(&mut ready, 1, -1) };
                }
                _ => return,
            }
        }
    }
}

/// Writes console text, indenting every line by the current `console.group` depth.
fn console_emit(descriptor: i32, bytes: &[u8], newline: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    unsafe { libc::fflush(std::ptr::null_mut()) };
    let indent = CONSOLE_INDENT.load(Relaxed);
    if indent == 0 {
        if newline {
            // one write for the whole line: two writes let another thread's line (a worker's console.log) land
            // between the text and its newline
            let mut line = Vec::with_capacity(bytes.len() + 1);
            line.extend_from_slice(bytes);
            line.push(b'\n');
            console_write_all(descriptor, &line);
        } else {
            console_write_all(descriptor, bytes);
        }
        CONSOLE_AT_LINE_START.store(newline, Relaxed);
        return;
    }
    let pad = vec![b' '; indent];
    let mut out = Vec::with_capacity(bytes.len() + indent + 1);
    if CONSOLE_AT_LINE_START.load(Relaxed) {
        out.extend_from_slice(&pad);
    }
    for &byte in bytes {
        out.push(byte);
        if byte == b'\n' {
            out.extend_from_slice(&pad);
        }
    }
    if newline {
        out.push(b'\n');
    }
    console_write_all(descriptor, &out);
    CONSOLE_AT_LINE_START.store(newline, Relaxed);
}

/// Writes native text without treating embedded NULs as terminators.
/// # Safety
/// `value` must reference a live native or C string.
#[no_mangle]
pub unsafe extern "C" fn thaw_console_write(value: *const c_char, descriptor: i32, newline: bool) {
    console_emit(descriptor, unsafe { wtf8_bytes(value) }, newline);
}

/// `console.group()` (`delta` 1) / `console.groupEnd()` (`delta` -1).
#[no_mangle]
pub extern "C" fn thaw_console_group(delta: i32) {
    use std::sync::atomic::Ordering::Relaxed;
    let indent = CONSOLE_INDENT.load(Relaxed);
    CONSOLE_INDENT.store(if delta > 0 { indent + 2 } else { indent.saturating_sub(2) }, Relaxed);
}

static CONSOLE_COUNTS: std::sync::Mutex<Vec<(Vec<u8>, u64)>> = std::sync::Mutex::new(Vec::new());
static CONSOLE_TIMERS: std::sync::Mutex<Vec<(Vec<u8>, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

/// Node's `formatTime` for `console.timeEnd` / `console.timeLog`.
fn console_format_time(mut ms: f64) -> String {
    let (mut hours, mut minutes, mut seconds) = (0.0_f64, 0.0_f64, 0.0_f64);
    if ms >= 1000.0 {
        if ms >= 60_000.0 {
            if ms >= 3_600_000.0 {
                hours = (ms / 3_600_000.0).floor();
                ms %= 3_600_000.0;
            }
            minutes = (ms / 60_000.0).floor();
            ms %= 60_000.0;
        }
        seconds = ms / 1000.0;
    }
    if hours != 0.0 || minutes != 0.0 {
        let text = format!("{seconds:.3}");
        let (whole, fraction) = text.split_once('.').unwrap_or((&text, "000"));
        let head = if hours != 0.0 { format!("{hours}:{minutes:02}") } else { format!("{minutes}") };
        return format!(
            "{head}:{whole:0>2}.{fraction} ({}m:ss.mmm)",
            if hours != 0.0 { "h:m" } else { "" }
        );
    }
    if seconds != 0.0 {
        return format!("{seconds:.3}s");
    }
    format!("{}ms", (ms * 1000.0).round() / 1000.0)
}

/// `console.count` (0) / `countReset` (1) / `time` (2) / `timeEnd` (3) / `timeLog` (4) on `label`.
/// # Safety
/// `label` must reference a live native string.
#[no_mangle]
pub unsafe extern "C" fn thaw_console_label(kind: i32, label: *const c_char) {
    let label = unsafe { wtf8_bytes(label) }.to_vec();
    let mut line = label.clone();
    line.extend_from_slice(b": ");
    match kind {
        0 | 1 => {
            let mut counts = CONSOLE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
            let slot = counts.iter().position(|(name, _)| *name == label);
            if kind == 1 {
                if let Some(slot) = slot {
                    counts.remove(slot);
                }
                return;
            }
            let slot = slot.unwrap_or_else(|| {
                counts.push((label.clone(), 0));
                counts.len() - 1
            });
            counts[slot].1 += 1;
            line.extend_from_slice(counts[slot].1.to_string().as_bytes());
            drop(counts);
            console_emit(1, &line, true);
        }
        2 => {
            let mut timers = CONSOLE_TIMERS.lock().unwrap_or_else(|e| e.into_inner());
            if !timers.iter().any(|(name, _)| *name == label) {
                timers.push((label, std::time::Instant::now()));
            }
        }
        _ => {
            let mut timers = CONSOLE_TIMERS.lock().unwrap_or_else(|e| e.into_inner());
            let Some(slot) = timers.iter().position(|(name, _)| *name == label) else { return };
            let elapsed = timers[slot].1.elapsed().as_secs_f64() * 1000.0;
            if kind == 3 {
                timers.remove(slot);
            }
            drop(timers);
            line.extend_from_slice(console_format_time(elapsed).as_bytes());
            console_emit(1, &line, true);
        }
    }
}

#[no_mangle]
/// Compares UTF-8 native strings using JavaScript's UTF-16 code-unit order.
///
/// # Safety
///
/// Both pointers must reference valid NUL-terminated C strings.
pub unsafe extern "C" fn thaw_string_compare(left: *const c_char, right: *const c_char) -> i32 {
    if left.is_null() || right.is_null() {
        return 0;
    }
    let (left, right) = unsafe { (wtf8_bytes(left), wtf8_bytes(right)) };
    // Identical bytes are equal; ASCII bytes order like their UTF-16 units. Both skip the decode.
    let (left, right) = if left == right {
        (Vec::new(), Vec::new())
    } else if left.is_ascii() && right.is_ascii() {
        return match left.cmp(right) {
            std::cmp::Ordering::Less => -1,
            _ => 1,
        };
    } else {
        (wtf8_decode_utf16(left), wtf8_decode_utf16(right))
    };
    match left.cmp(&right) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// `===`/`==` on two strings: 0 when equal. Two Error values (framed strings) with equal text are
/// equal only when they are the same Error (the same canonical identity pointer), like Node.
///
/// # Safety
///
/// Both pointers must reference valid NUL-terminated C strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_string_strict_equal(left: *const c_char, right: *const c_char) -> i32 {
    let order = unsafe { thaw_string_compare(left, right) };
    if order != 0 || left.is_null() || right.is_null() {
        return order;
    }
    let (left_first, right_first) = unsafe { (*left, *right) };
    if left_first == ERROR_TAG_MARKER as c_char && right_first == ERROR_TAG_MARKER as c_char {
        let (left, right) = unsafe {
            (thaw_error_canonical_pointer(left.cast()), thaw_error_canonical_pointer(right.cast()))
        };
        return i32::from(left != right);
    }
    0
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_string_to_lower_case(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    unsafe { wtf8_case_map(value, false, &icu_locale_core::LanguageIdentifier::UNKNOWN) }
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_string_to_upper_case(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    unsafe { wtf8_case_map(value, true, &icu_locale_core::LanguageIdentifier::UNKNOWN) }
}

unsafe fn thaw_string_to_locale_case(
    value: *const c_char,
    locale: *const c_char,
    upper: bool,
) -> *const c_char {
    if value.is_null() || locale.is_null() {
        return std::ptr::null();
    }
    let locale = unsafe { CStr::from_ptr(locale) }.to_string_lossy();
    let language = locale
        .split('-')
        .next()
        .unwrap_or("")
        .parse::<icu_locale_core::LanguageIdentifier>()
        .unwrap_or(icu_locale_core::LanguageIdentifier::UNKNOWN);
    unsafe { wtf8_case_map(value, upper, &language) }
}

#[no_mangle]
/// `String.prototype.toLocaleLowerCase(locale)`.
///
/// # Safety
/// `value` / `locale` must be null or valid NUL-terminated C strings.
pub unsafe extern "C" fn thaw_string_to_locale_lower_case(
    value: *const c_char,
    locale: *const c_char,
) -> *const c_char {
    unsafe { thaw_string_to_locale_case(value, locale, false) }
}

#[no_mangle]
/// `String.prototype.toLocaleUpperCase(locale)`.
///
/// # Safety
/// `value` / `locale` must be null or valid NUL-terminated C strings.
pub unsafe extern "C" fn thaw_string_to_locale_upper_case(
    value: *const c_char,
    locale: *const c_char,
) -> *const c_char {
    unsafe { thaw_string_to_locale_case(value, locale, true) }
}

#[no_mangle]
/// Percent-encodes every byte of `value`'s UTF-8 representation other than
/// the ASCII letters, digits and `- _ . ! ~ * ' ( )`, matching
/// `encodeURIComponent`.
///
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_encode_uri_component(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let bytes = unsafe { wtf8_bytes(value) };
    if !wtf8_is_well_formed(bytes) { return std::ptr::null(); }
    let value = wtf8_encode_utf16(&wtf8_decode_utf16(bytes));
    let mut output = String::with_capacity(value.len());
    for byte in value {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*'
            | b'\'' | b'(' | b')' => output.push(byte as char),
            _ => output.push_str(&format!("%{byte:02X}")),
        }
    }
    arena_c_string(&output).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// Percent-encodes every byte of `value`'s UTF-8 representation other than
/// the `encodeURIComponent` unreserved set plus the URI reserved characters
/// `; / ? : @ & = + $ , #`, matching `encodeURI`.
///
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_encode_uri(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let bytes = unsafe { wtf8_bytes(value) };
    if !wtf8_is_well_formed(bytes) { return std::ptr::null(); }
    let value = wtf8_encode_utf16(&wtf8_decode_utf16(bytes));
    let mut output = String::with_capacity(value.len());
    for byte in value {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*'
            | b'\'' | b'(' | b')' | b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+'
            | b'$' | b',' | b'#' => output.push(byte as char),
            _ => output.push_str(&format!("%{byte:02X}")),
        }
    }
    arena_c_string(&output).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// Percent-decodes `value`, matching `decodeURIComponent`. Returns a null
/// pointer for a malformed percent-escape (missing/non-hex digits, or a
/// decoded byte sequence that is not valid UTF-8), letting the caller detect
/// the failure with `thaw_string_is_null` and throw a `URIError` as the
/// specification requires.
///
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_decode_uri_component(value: *const c_char) -> *const c_char {
    unsafe { decode_uri(value, false) }
}

#[no_mangle]
/// Percent-decodes `value` like `thaw_decode_uri_component`, except an
/// escape that would decode to one of the URI reserved characters
/// `; / ? : @ & = + $ , #` is left as the original three-character escape,
/// matching `decodeURI`. Returns a null pointer for a malformed
/// percent-escape or a decoded byte sequence that is not valid UTF-8.
///
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_decode_uri(value: *const c_char) -> *const c_char {
    unsafe { decode_uri(value, true) }
}

fn percent_byte(bytes: &[u8], index: usize) -> Option<u8> {
    let hex = bytes.get(index + 1..index + 3)?;
    if bytes.get(index) != Some(&b'%') || !hex.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
}

unsafe fn decode_uri(value: *const c_char, preserve_reserved: bool) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let bytes = unsafe { wtf8_bytes(value) };
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let Some(byte) = percent_byte(bytes, index) else {
                return std::ptr::null();
            };
            if preserve_reserved && matches!(
                byte,
                b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
            ) {
                output.extend_from_slice(&bytes[index..index + 3]);
            } else if byte < 0x80 {
                output.push(byte);
            } else {
                let width = match byte {
                    0xC2..=0xDF => 2,
                    0xE0..=0xEF => 3,
                    0xF0..=0xF4 => 4,
                    _ => return std::ptr::null(),
                };
                let mut sequence = vec![byte];
                for offset in 1..width {
                    let Some(next) = percent_byte(bytes, index + offset * 3) else {
                        return std::ptr::null();
                    };
                    sequence.push(next);
                }
                if std::str::from_utf8(&sequence).is_err() {
                    return std::ptr::null();
                }
                output.extend(sequence);
                index += (width - 1) * 3;
            }
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    arena_wtf8(&output).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
/// `value` must point to a valid NUL-terminated UTF-8 string. `count` must be
/// finite, non-negative and already normalized to an integer.
pub unsafe extern "C" fn thaw_string_repeat(value: *const c_char, count: f64) -> *const c_char {
    if value.is_null() || !count.is_finite() || count < 0.0 {
        return std::ptr::null();
    }
    // Repeat the raw WTF-8 bytes so a lone surrogate survives.
    let bytes = unsafe { wtf8_bytes(value) };
    let count = count as usize;
    let Some(capacity) = bytes.len().checked_mul(count) else {
        return std::ptr::null();
    };
    let mut output = Vec::with_capacity(capacity + 1);
    for _ in 0..count {
        output.extend_from_slice(bytes);
    }
    arena_wtf8(&output).map_or(std::ptr::null(), |value| value.cast())
}

#[allow(dead_code)]
fn expand_replacement(
    replacement: &str,
    matched: &str,
    prefix: &str,
    suffix: &str,
    captures: &[Option<String>],
    named_captures: &[(String, Option<String>)],
) -> String {
    let mut output = String::new();
    let mut chars = replacement.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        if character != '$' {
            output.push(character);
            continue;
        }
        let Some(&(next_index, next)) = chars.peek() else {
            output.push('$');
            break;
        };
        match next {
            '$' => {
                chars.next();
                output.push('$');
            }
            '&' => {
                chars.next();
                output.push_str(matched);
            }
            '`' => {
                chars.next();
                output.push_str(prefix);
            }
            '\'' => {
                chars.next();
                output.push_str(suffix);
            }
            '0'..='9' if !captures.is_empty() => {
                chars.next();
                let first = next.to_digit(10).unwrap() as usize;
                let mut capture = first;
                if let Some(&(_, second @ '0'..='9')) = chars.peek() {
                    let two_digits = first * 10 + second.to_digit(10).unwrap() as usize;
                    if (1..=captures.len()).contains(&two_digits) {
                        chars.next();
                        capture = two_digits;
                    }
                }
                if (1..=captures.len()).contains(&capture) {
                    if let Some(value) = captures[capture - 1].as_deref() {
                        output.push_str(value);
                    }
                } else {
                    output.push_str(&replacement[index..next_index + next.len_utf8()]);
                }
            }
            '<' if !named_captures.is_empty() => {
                let name_start = next_index + 1;
                if let Some(relative_end) = replacement[name_start..].find('>') {
                    chars.next();
                    let name_end = name_start + relative_end;
                    while chars.peek().is_some_and(|(index, _)| *index <= name_end) {
                        chars.next();
                    }
                    if let Some((_, Some(value))) = named_captures
                        .iter()
                        .find(|(name, _)| name == &replacement[name_start..name_end])
                    {
                        output.push_str(value);
                    }
                } else {
                    output.push('$');
                }
            }
            _ => output.push('$'),
        }
    }
    output
}

/// # Safety
/// `value`, `search` and `replacement` must point to valid NUL-terminated
/// UTF-8 strings.
unsafe fn thaw_string_replace_impl(
    value: *const c_char,
    search: *const c_char,
    replacement: *const c_char,
    all: bool,
) -> *const c_char {
    if value.is_null() || search.is_null() || replacement.is_null() {
        return std::ptr::null();
    }
    let value = wtf8_decode_utf16(unsafe { wtf8_bytes(value) });
    let search = wtf8_decode_utf16(unsafe { wtf8_bytes(search) });
    let replacement = wtf8_decode_utf16(unsafe { wtf8_bytes(replacement) });
    let output = thaw_arena::utf16_replace(&value, &search, &replacement, all);
    arena_wtf8(&wtf8_encode_utf16(&output)).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// Replaces the first occurrence of `search` in `value` with `replacement`,
/// matching `String.prototype.replace` for a string search value (`RegExp`
/// search values are not supported).
///
/// # Safety
/// `value`, `search` and `replacement` must point to valid NUL-terminated
/// UTF-8 strings.
pub unsafe extern "C" fn thaw_string_replace(
    value: *const c_char,
    search: *const c_char,
    replacement: *const c_char,
) -> *const c_char {
    unsafe { thaw_string_replace_impl(value, search, replacement, false) }
}

#[no_mangle]
/// Replaces every occurrence of `search` in `value` with `replacement`,
/// matching `String.prototype.replaceAll` for a string search value
/// (`RegExp` search values are not supported).
///
/// # Safety
/// `value`, `search` and `replacement` must point to valid NUL-terminated
/// UTF-8 strings.
pub unsafe extern "C" fn thaw_string_replace_all(
    value: *const c_char,
    search: *const c_char,
    replacement: *const c_char,
) -> *const c_char {
    unsafe { thaw_string_replace_impl(value, search, replacement, true) }
}

/// # Safety
/// `value` and `pad` must point to valid NUL-terminated UTF-8 strings.
unsafe fn thaw_string_pad(
    value: *const c_char,
    pad: *const c_char,
    target_length: f64,
    at_start: bool,
) -> *const c_char {
    if value.is_null() || pad.is_null() {
        return std::ptr::null();
    }
    let units = wtf8_decode_utf16(unsafe { wtf8_bytes(value) });
    let pad_units = wtf8_decode_utf16(unsafe { wtf8_bytes(pad) });
    let target_length = if target_length.is_finite() && target_length > 0.0 {
        target_length as usize
    } else {
        0
    };
    if target_length <= units.len() || pad_units.is_empty() {
        return arena_wtf8(&wtf8_encode_utf16(&units))
            .map_or(std::ptr::null(), |value| value.cast());
    }
    let needed = target_length - units.len();
    let mut filler = Vec::with_capacity(needed);
    while filler.len() < needed {
        filler.extend_from_slice(&pad_units);
    }
    filler.truncate(needed);
    let combined: Vec<u16> = if at_start {
        filler.into_iter().chain(units).collect()
    } else {
        units.into_iter().chain(filler).collect()
    };
    arena_wtf8(&wtf8_encode_utf16(&combined)).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// Left-pads `value` with `pad` to `target_length` UTF-16 code units,
/// matching `String.prototype.padStart`.
///
/// # Safety
/// `value` and `pad` must point to valid NUL-terminated UTF-8 strings.
/// `target_length` must already be normalized to a number.
pub unsafe extern "C" fn thaw_string_pad_start(
    value: *const c_char,
    pad: *const c_char,
    target_length: f64,
) -> *const c_char {
    unsafe { thaw_string_pad(value, pad, target_length, true) }
}

#[no_mangle]
/// Right-pads `value` with `pad` to `target_length` UTF-16 code units,
/// matching `String.prototype.padEnd`.
///
/// # Safety
/// `value` and `pad` must point to valid NUL-terminated UTF-8 strings.
/// `target_length` must already be normalized to a number.
pub unsafe extern "C" fn thaw_string_pad_end(
    value: *const c_char,
    pad: *const c_char,
    target_length: f64,
) -> *const c_char {
    unsafe { thaw_string_pad(value, pad, target_length, false) }
}

unsafe fn native_array_length(array: *const u8) -> Option<usize> {
    (!array.is_null()).then(|| unsafe { array.cast::<u64>().read() as usize })
}

#[no_mangle]
fn clamped_string_position(position: f64, length: usize) -> usize {
    if position.is_nan() || position == f64::NEG_INFINITY {
        0
    } else if position == f64::INFINITY {
        length
    } else {
        position.trunc().max(0.0).min(length as f64) as usize
    }
}

/// The UTF-16 code unit at `index` of `value`, in O(1) for a string the cache knows (and for an ASCII one without
/// decoding anything); other strings are decoded for the call.
///
/// # Safety
/// `value` must be non-null and reference a valid NUL-terminated WTF-8 string.
unsafe fn unit_at(value: *const c_char, index: usize) -> Option<u16> {
    match unsafe { thaw_arena::cached_string(value) } {
        Some(thaw_arena::Cached::Ascii(length)) => {
            (index < length).then(|| u16::from(unsafe { value.cast::<u8>().add(index).read() }))
        }
        Some(thaw_arena::Cached::Utf16(units)) => units.get(index).copied(),
        None => wtf8_decode_utf16(unsafe { wtf8_bytes(value) }).get(index).copied(),
    }
}

/// The UTF-16 units of a string: shared with the string cache, or decoded for this call.
enum Units {
    Shared(std::rc::Rc<[u16]>),
    Owned(Vec<u16>),
}

impl std::ops::Deref for Units {
    type Target = [u16];
    fn deref(&self) -> &[u16] {
        match self {
            Units::Shared(units) => units,
            Units::Owned(units) => units,
        }
    }
}

/// # Safety
/// `value` must be non-null and reference a valid NUL-terminated WTF-8 string.
unsafe fn units_of(value: *const c_char) -> Units {
    match unsafe { thaw_arena::cached_string(value) } {
        Some(thaw_arena::Cached::Utf16(units)) => Units::Shared(units),
        _ => Units::Owned(wtf8_decode_utf16(unsafe { wtf8_bytes(value) })),
    }
}

unsafe fn utf16_strings(
    value: *const c_char,
    search: *const c_char,
) -> Option<(Units, Units)> {
    if value.is_null() || search.is_null() {
        return None;
    }
    Some((unsafe { units_of(value) }, unsafe { units_of(search) }))
}

#[no_mangle]
/// Searches strings by JavaScript UTF-16 code-unit position.
///
/// # Safety
///
/// Both pointers must reference valid NUL-terminated C strings.
pub unsafe extern "C" fn thaw_string_index_of(
    value: *const c_char,
    search: *const c_char,
    position: f64,
) -> f64 {
    if let Some((value, search)) = unsafe { ascii_pair(value, search) } {
        return index_of_units(value, search, position);
    }
    let Some((value, search)) = (unsafe { utf16_strings(value, search) }) else {
        return -1.0;
    };
    index_of_units(&value, &search, position)
}

fn index_of_units<T: thaw_arena::simd_find::Unit>(value: &[T], search: &[T], position: f64) -> f64 {
    let start = clamped_string_position(position, value.len());
    thaw_arena::simd_find::find(&value[start..], search).map_or(-1.0, |index| (start + index) as f64)
}

fn last_index_of_units<T: PartialEq>(value: &[T], search: &[T], position: f64) -> f64 {
    let position = clamped_string_position(if position.is_nan() { f64::INFINITY } else { position }, value.len());
    if search.is_empty() {
        return position as f64;
    }
    if search.len() > value.len() {
        return -1.0;
    }
    let start = position.min(value.len() - search.len());
    (0..=start)
        .rev()
        .find(|&index| value.get(index..index + search.len()) == Some(search))
        .map_or(-1.0, |index| index as f64)
}

fn starts_with_units<T: PartialEq>(value: &[T], search: &[T], position: f64) -> u8 {
    let start = clamped_string_position(position, value.len());
    (value.get(start..start.saturating_add(search.len())) == Some(search)).into()
}

fn ends_with_units<T: PartialEq>(value: &[T], search: &[T], end_position: f64) -> u8 {
    let end = clamped_string_position(end_position, value.len());
    if search.len() > end {
        return 0;
    }
    (value.get(end - search.len()..end) == Some(search)).into()
}

/// `value` and `search` as byte slices when both are pure ASCII: the UTF-16 units are the bytes, so a
/// position-based search needs no decode. A string the cache knows is not scanned either.
///
/// # Safety
/// Both pointers must be null or reference valid NUL-terminated strings.
unsafe fn ascii_pair<'a>(value: *const c_char, search: *const c_char) -> Option<(&'a [u8], &'a [u8])> {
    if value.is_null() || search.is_null() {
        return None;
    }
    let value = match unsafe { thaw_arena::cached_string(value) } {
        Some(thaw_arena::Cached::Ascii(length)) => unsafe {
            std::slice::from_raw_parts(value.cast::<u8>(), length)
        },
        Some(thaw_arena::Cached::Utf16(_)) => return None,
        None => Some(unsafe { wtf8_bytes(value) }).filter(|bytes| bytes.is_ascii())?,
    };
    let search = unsafe { wtf8_bytes(search) };
    search.is_ascii().then_some((value, search))
}

#[no_mangle]
/// Searches backward using JavaScript UTF-16 code-unit positions.
///
/// # Safety
/// Both pointers must reference valid NUL-terminated C strings.
pub unsafe extern "C" fn thaw_string_last_index_of(
    value: *const c_char,
    search: *const c_char,
    position: f64,
) -> f64 {
    if let Some((value, search)) = unsafe { ascii_pair(value, search) } {
        return last_index_of_units(value, search, position);
    }
    let Some((value, search)) = (unsafe { utf16_strings(value, search) }) else {
        return -1.0;
    };
    last_index_of_units(&value, &search, position)
}

#[no_mangle]
/// # Safety
///
/// Both pointers must reference valid NUL-terminated C strings.
pub unsafe extern "C" fn thaw_string_includes(
    value: *const c_char,
    search: *const c_char,
    position: f64,
) -> u8 {
    (unsafe { thaw_string_index_of(value, search, position) } >= 0.0).into()
}

#[no_mangle]
/// # Safety
///
/// Both pointers must reference valid NUL-terminated C strings.
pub unsafe extern "C" fn thaw_string_starts_with(
    value: *const c_char,
    search: *const c_char,
    position: f64,
) -> u8 {
    if let Some((value, search)) = unsafe { ascii_pair(value, search) } {
        return starts_with_units(value, search, position);
    }
    let Some((value, search)) = (unsafe { utf16_strings(value, search) }) else {
        return 0;
    };
    starts_with_units(&value, &search, position)
}

#[no_mangle]
/// # Safety
///
/// Both pointers must reference valid NUL-terminated C strings.
pub unsafe extern "C" fn thaw_string_ends_with(
    value: *const c_char,
    search: *const c_char,
    end_position: f64,
) -> u8 {
    if let Some((value, search)) = unsafe { ascii_pair(value, search) } {
        return ends_with_units(value, search, end_position);
    }
    let Some((value, search)) = (unsafe { utf16_strings(value, search) }) else {
        return 0;
    };
    ends_with_units(&value, &search, end_position)
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_string_slice(
    value: *const c_char,
    start: f64,
    end: f64,
) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let range = |length: usize| {
        let index = |position: f64| {
            if position.is_nan() {
                0
            } else if position < 0.0 {
                (length as f64 + position.trunc()).max(0.0) as usize
            } else {
                position.trunc().min(length as f64) as usize
            }
        };
        let start = index(start);
        (start, index(end).max(start))
    };
    unsafe { utf16_range_string(value, range) }
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
///
/// `String.prototype.substring`: each bound is clamped to `[0, length]`
/// (a negative or `NaN` bound becomes `0`), then the two are swapped if
/// `start > end` -- unlike `slice`, negative indices never count from the
/// end.
pub unsafe extern "C" fn thaw_string_substring(
    value: *const c_char,
    start: f64,
    end: f64,
) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let range = |units: usize| {
        let length = units as f64;
        let clamp = |position: f64| {
            if position.is_nan() {
                0.0
            } else {
                position.trunc().clamp(0.0, length)
            }
        };
        let (start, end) = (clamp(start), clamp(end));
        let (start, end) = if start <= end { (start, end) } else { (end, start) };
        (start as usize, end as usize)
    };
    unsafe { utf16_range_string(value, range) }
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
///
/// `String.prototype.substr(start, length)` (Annex B): a negative `start`
/// counts from the end (clamped to 0), and `length` is a count (an omitted
/// argument arrives as `Infinity`, and a negative count is 0).
pub unsafe extern "C" fn thaw_string_substr(
    value: *const c_char,
    start: f64,
    length: f64,
) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let range = |units: usize| {
        let count = units as f64;
        let start = if start.is_nan() { 0.0 } else { start.trunc() };
        let start = if start < 0.0 {
            (count + start).max(0.0)
        } else {
            start.min(count)
        } as usize;
        let length = if length.is_nan() { 0.0 } else { length.trunc() };
        let length = if length < 0.0 {
            0.0
        } else {
            length.min(count - start as f64)
        } as usize;
        (start, start + length)
    };
    unsafe { utf16_range_string(value, range) }
}

fn is_javascript_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}' | '\u{000b}' | '\u{000c}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
                | '\u{000a}'
                | '\u{000d}'
                | '\u{2028}'
                | '\u{2029}'
    )
}

#[no_mangle]
/// `console.log`/`%s` rendering of a native WTF-8 string: a lone surrogate
/// becomes one U+FFFD so the printed bytes are valid UTF-8 -- matching
/// Node's own lossy terminal output (a raw WTF-8 lone surrogate would print
/// as its 3 component bytes, i.e. 3 replacement characters).
///
/// # Safety
/// `value` must be null or point to a NUL-terminated WTF-8 string.
pub unsafe extern "C" fn thaw_string_to_display(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let bytes = unsafe { wtf8_bytes(value) };
    if wtf8_is_well_formed(bytes) {
        return value;
    }
    let fixed = wtf8_to_well_formed(bytes);
    arena_wtf8(&fixed).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// `String.prototype.isWellFormed`: `false` when the string contains a
/// lone UTF-16 surrogate.
///
/// # Safety
/// `value` must be null or point to a NUL-terminated WTF-8 string.
pub unsafe extern "C" fn thaw_string_is_well_formed(value: *const c_char) -> bool {
    value.is_null() || wtf8_is_well_formed(unsafe { wtf8_bytes(value) })
}

#[no_mangle]
/// `String.prototype.toWellFormed`: replaces every lone surrogate with
/// U+FFFD, leaving valid surrogate pairs (astral code points) untouched.
///
/// # Safety
/// `value` must be null or point to a NUL-terminated WTF-8 string.
pub unsafe extern "C" fn thaw_string_to_well_formed(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let bytes = unsafe { wtf8_bytes(value) };
    arena_wtf8(&wtf8_to_well_formed(bytes)).map_or(std::ptr::null(), |value| value.cast())
}

unsafe fn trim_javascript_string(value: *const c_char, start: bool, end: bool) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let units = wtf8_decode_utf16(unsafe { wtf8_bytes(value) });
    let first = if start { units.iter().position(|&unit| !char::from_u32(unit as u32).is_some_and(is_javascript_whitespace)).unwrap_or(units.len()) } else { 0 };
    let last = if end { units.iter().rposition(|&unit| !char::from_u32(unit as u32).is_some_and(is_javascript_whitespace)).map_or(0, |index| index + 1) } else { units.len() };
    arena_wtf8(&wtf8_encode_utf16(&units[first..last.max(first)]))
        .map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
///
/// `value` must reference a valid NUL-terminated C string.
pub unsafe extern "C" fn thaw_string_trim(value: *const c_char) -> *const c_char {
    unsafe { trim_javascript_string(value, true, true) }
}

#[no_mangle]
/// # Safety
///
/// `value` must reference a valid NUL-terminated C string.
pub unsafe extern "C" fn thaw_string_trim_start(value: *const c_char) -> *const c_char {
    unsafe { trim_javascript_string(value, true, false) }
}

#[no_mangle]
/// # Safety
///
/// `value` must reference a valid NUL-terminated C string.
pub unsafe extern "C" fn thaw_string_trim_end(value: *const c_char) -> *const c_char {
    unsafe { trim_javascript_string(value, false, true) }
}

#[no_mangle]
/// Returns the JavaScript UTF-16 code-unit length of a native string.
///
/// # Safety
///
/// `value` must reference a valid NUL-terminated C string.
pub unsafe extern "C" fn thaw_string_length(value: *const c_char) -> f64 {
    if value.is_null() {
        return 0.0;
    }
    if let Some(length) = thaw_arena::known_ascii_length(value) {
        return length as f64;
    }
    // a recently built arena string: its length is cached (the string cache, `thaw_arena::cached_string`)
    match unsafe { thaw_arena::cached_string(value) } {
        Some(thaw_arena::Cached::Ascii(length)) => return length as f64,
        Some(thaw_arena::Cached::Utf16(units)) => return units.len() as f64,
        None => {}
    }
    let bytes = unsafe { wtf8_bytes(value) };
    // ASCII: one UTF-16 unit per byte, no decode (the common case in hot loops).
    if bytes.is_ascii() {
        return bytes.len() as f64;
    }
    wtf8_decode_utf16(bytes).len() as f64
}

#[no_mangle]
/// Implements `String.prototype.charCodeAt` using UTF-16 code units.
///
/// # Safety
///
/// `value` must reference a valid NUL-terminated C string.
pub unsafe extern "C" fn thaw_string_char_code_at(value: *const c_char, index: f64) -> f64 {
    if value.is_null() || index.is_infinite() {
        return f64::NAN;
    }
    let index = if index.is_nan() { 0.0 } else { index.trunc() };
    if index < 0.0 || index > usize::MAX as f64 {
        return f64::NAN;
    }
    let index = index as usize;
    if let Some(length) = thaw_arena::known_ascii_length(value) {
        return if index < length { f64::from(unsafe { value.cast::<u8>().add(index).read() }) } else { f64::NAN };
    }
    // a recently built arena string: the unit at `index` in O(1) (the string cache)
    match unsafe { thaw_arena::cached_string(value) } {
        Some(thaw_arena::Cached::Ascii(length)) => {
            return if index < length {
                f64::from(unsafe { value.cast::<u8>().add(index).read() })
            } else {
                f64::NAN
            };
        }
        Some(thaw_arena::Cached::Utf16(units)) => {
            return units.get(index).map_or(f64::NAN, |unit| f64::from(*unit));
        }
        None => {}
    }
    let bytes = unsafe { wtf8_bytes(value) };
    // ASCII prefix: the unit at `index` is the byte itself, no whole-string decode.
    // ponytail: still O(index) per call for strings the cache does not know (non-arena or non-ASCII ones).
    if let Some(prefix) = bytes.get(..=index).filter(|prefix| prefix.is_ascii()) {
        return f64::from(prefix[index]);
    }
    wtf8_decode_utf16(bytes).get(index).map_or(f64::NAN, |unit| f64::from(*unit))
}

#[no_mangle]
/// `String.prototype.at`: the single UTF-16 code unit at `index` (already
/// normalized by the generated code to an in-bounds, non-negative integer,
/// mirroring `Array.prototype.at`'s own negative-index wraparound),
/// returned as a one-code-unit string. A lone surrogate (half of a
/// surrogate pair split by `index`) becomes U+FFFD, the same lossy
/// fallback `String::from_utf16_lossy` uses elsewhere in this codebase --
/// full WTF-16 fidelity for an isolated surrogate isn't supported. Returns
/// a null pointer for a null argument or an index at or past the string's
/// length; the generated code wraps this as `undefined`, the same
/// convention `codePointAt` already uses.
///
/// # Safety
/// `value` must be null or point to a valid NUL-terminated UTF-8 string.
pub unsafe extern "C" fn thaw_string_at(value: *const c_char, index: f64) -> *const c_char {
    if value.is_null() || index < 0.0 {
        return std::ptr::null();
    }
    let Some(unit) = (unsafe { unit_at(value, index as usize) }) else {
        return std::ptr::null();
    };
    unit_string(unit)
}

/// The one-code-unit string. An ASCII one is a static, so reading `text[i]` in a loop allocates nothing.
fn unit_string(unit: u16) -> *const c_char {
    static ASCII: [[u8; 2]; 128] = {
        let mut table = [[0; 2]; 128];
        let mut byte = 0;
        while byte < 128 {
            table[byte][0] = byte as u8;
            byte += 1;
        }
        table
    };
    // NUL stays an arena string: its length has to be registered.
    if (1..128).contains(&unit) {
        return ASCII[usize::from(unit)].as_ptr().cast();
    }
    // WTF-8-encode the single unit so a lone surrogate is preserved.
    let text = wtf8_encode_utf16(&[unit]);
    arena_wtf8(&text).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// Returns the Unicode code point at `index` (measured in UTF-16 code
/// units), combining a leading surrogate with a following trailing
/// surrogate into one astral code point. Returns `-1.0` when `index` is out
/// of bounds, letting the caller report `undefined` as
/// `String.prototype.codePointAt` requires; code points are otherwise never
/// negative.
///
/// # Safety
/// `value` must point to a valid NUL-terminated UTF-8 string. `index` must
/// already be normalized to an integer.
pub unsafe extern "C" fn thaw_string_code_point_at(value: *const c_char, index: f64) -> f64 {
    if value.is_null() || !index.is_finite() || index < 0.0 || index > usize::MAX as f64 {
        return -1.0;
    }
    let index = index as usize;
    let Some(unit) = (unsafe { unit_at(value, index) }) else {
        return -1.0;
    };
    if (0xD800..=0xDBFF).contains(&unit) {
        if let Some(low) = unsafe { unit_at(value, index + 1) } {
            if (0xDC00..=0xDFFF).contains(&low) {
                let code_point =
                    (unit as u32 - 0xD800) * 0x400 + (low as u32 - 0xDC00) + 0x10000;
                return code_point as f64;
            }
        }
    }
    unit as f64
}

#[no_mangle]
/// Converts a JS char code (per `ToUint16`: truncated toward zero, non-finite
/// treated as zero, then reduced modulo 65536) into the UTF-16 code unit it
/// names, including an unpaired surrogate in WTF-8. Matches
/// one code-unit position of `String.fromCharCode`.
pub extern "C" fn thaw_string_from_char_code(code: f64) -> *const c_char {
    let unit = if code.is_finite() { code.trunc().rem_euclid(65536.0) as u16 } else { 0 };
    unit_string(unit)
}

#[no_mangle]
/// Converts a full Unicode code point into its one-character string,
/// matching one argument of `String.fromCodePoint`. Returns a null pointer
/// for a non-integer, negative, or out-of-range code point,
/// letting the caller detect the failure with `thaw_string_is_null` and
/// throw a `RangeError` as the specification requires.
pub extern "C" fn thaw_string_from_code_point(point: f64) -> *const c_char {
    if !point.is_finite() || point.fract() != 0.0 || !(0.0..=0x10FFFF as f64).contains(&point) {
        return std::ptr::null();
    }
    let mut text = Vec::with_capacity(4);
    wtf8_push_code_point(&mut text, point as u32);
    arena_wtf8(&text).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// Normalizes `value` to the Unicode form named by `form` (`"NFC"`,
/// `"NFD"`, `"NFKC"` or `"NFKD"`), matching `String.prototype.normalize`.
/// Returns a null pointer for any other form name, letting the caller
/// detect the failure with `thaw_string_is_null` and throw a `RangeError`
/// as the specification requires.
///
/// # Safety
/// `value` and `form` must reference valid NUL-terminated UTF-8 strings.
pub unsafe extern "C" fn thaw_string_normalize(
    value: *const c_char,
    form: *const c_char,
) -> *const c_char {
    if value.is_null() || form.is_null() {
        return std::ptr::null();
    }
    let form = unsafe { CStr::from_ptr(form) }.to_string_lossy();
    if !matches!(form.as_ref(), "NFC" | "NFD" | "NFKC" | "NFKD") {
        return std::ptr::null();
    }
    let units = wtf8_decode_utf16(unsafe { wtf8_bytes(value) });
    let mut output = Vec::with_capacity(units.len());
    let mut segment = String::new();
    let flush = |segment: &mut String, output: &mut Vec<u16>| {
        let normalized = match form.as_ref() {
            "NFC" => icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(segment),
            "NFD" => icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(segment),
            "NFKC" => icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(segment),
            _ => icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd().normalize(segment),
        };
        output.extend(normalized.encode_utf16());
        segment.clear();
    };
    for character in char::decode_utf16(units) {
        match character {
            Ok(character) => segment.push(character),
            Err(error) => {
                flush(&mut segment, &mut output);
                output.push(error.unpaired_surrogate());
            }
        }
    }
    flush(&mut segment, &mut output);
    arena_wtf8(&wtf8_encode_utf16(&output)).map_or(std::ptr::null(), |value| value.cast())
}
static NEXT_SYMBOL_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[no_mangle]
/// # Safety
/// `description` is null for absent, otherwise a live native WTF-8 string.
pub unsafe extern "C" fn thaw_symbol_new(description: *const c_char) -> *const c_char {
    let id = NEXT_SYMBOL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut symbol = format!("\u{3}{id}").into_bytes();
    if !description.is_null() {
        symbol.push(b':');
        symbol.extend_from_slice(unsafe { wtf8_bytes(description) });
    }
    arena_wtf8(&symbol).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
/// `symbol` must point to a value returned by `thaw_symbol_new`.
pub unsafe extern "C" fn thaw_symbol_to_string(symbol: *const c_char) -> *const c_char {
    if symbol.is_null() {
        return std::ptr::null();
    }
    let symbol = unsafe { wtf8_bytes(symbol) };
    let description = match symbol.strip_prefix(b"\x1f@@") {
        Some(name) => [b"Symbol.".as_slice(), name].concat(),
        None => symbol.splitn(2, |&byte| byte == b':').nth(1).unwrap_or_default().to_vec(),
    };
    let mut output = b"Symbol(".to_vec();
    output.extend_from_slice(&description);
    output.push(b')');
    arena_wtf8(&output).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
pub extern "C" fn thaw_symbol_key(symbol: *const c_char) -> *const c_char {
    symbol
}

/// The process-wide `Symbol.for` registry: description -> registered symbol
/// text, so `Symbol.for("x")` returns the *same* symbol every time.
fn symbol_registry() -> &'static std::sync::Mutex<std::collections::HashMap<Vec<u8>, Vec<u8>>> {
    static REGISTRY: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<Vec<u8>, Vec<u8>>>,
    > = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[no_mangle]
/// # Safety
/// `description` must point to a valid NUL-terminated UTF-8 string.
///
/// `Symbol.for(description)` -- the global symbol registry, keyed by
/// description, so repeated calls with the same description share one
/// symbol.
pub unsafe extern "C" fn thaw_symbol_for(description: *const c_char) -> *const c_char {
    if description.is_null() {
        return std::ptr::null();
    }
    let description = unsafe { wtf8_bytes(description) }.to_vec();
    let mut registry = symbol_registry().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(symbol) = registry.get(&description) {
        return arena_wtf8(symbol).map_or(std::ptr::null(), |value| value.cast());
    }
    let id = NEXT_SYMBOL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // The `R` distinguishes a registered Symbol from the otherwise identical
    // unique-symbol wire before any retired-engine property-key decode.
    let mut symbol = format!("\u{3}R{id}:").into_bytes();
    symbol.extend_from_slice(&description);
    registry.insert(description, symbol.clone());
    arena_wtf8(&symbol).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
/// `symbol` must point to a valid NUL-terminated UTF-8 string.
///
/// `Symbol.keyFor(symbol)`: the registered key, or null for an unregistered symbol.
pub unsafe extern "C" fn thaw_symbol_key_for(symbol: *const c_char) -> *const c_char {
    if symbol.is_null() {
        return std::ptr::null();
    }
    let symbol = unsafe { wtf8_bytes(symbol) };
    let registry = symbol_registry().lock().unwrap_or_else(|error| error.into_inner());
    let key = registry
        .iter()
        .find(|(_, value)| value.as_slice() == symbol)
        .map(|(key, _)| key.clone());
    key.and_then(|key| arena_wtf8(&key))
        .map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
/// `symbol` must point to a value returned by `thaw_symbol_new`/
/// `thaw_symbol_for`.
///
/// The description part of any symbol (`Symbol("x").description`), or the
/// null pointer for a symbol with no description.
pub unsafe extern "C" fn thaw_symbol_description(symbol: *const c_char) -> *const c_char {
    if symbol.is_null() {
        return std::ptr::null();
    }
    let symbol = unsafe { wtf8_bytes(symbol) };
    if let Some(name) = symbol.strip_prefix(b"\x1f@@") {
        return arena_wtf8(&[b"Symbol.".as_slice(), name].concat())
            .map_or(std::ptr::null(), |value| value.cast());
    }
    let Some(description) = symbol.splitn(2, |&byte| byte == b':').nth(1) else {
        return std::ptr::null();
    };
    arena_wtf8(description).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
///
/// `btoa(value)`: base64-encode a "binary string" (each UTF-16 code unit is
/// one byte; JS throws for a code unit above 255, thaw takes the low byte).
pub unsafe extern "C" fn thaw_btoa(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let value = unsafe { CStr::from_ptr(value) }.to_string_lossy();
    if value.encode_utf16().any(|unit| unit > 0xFF) {
        return std::ptr::null();
    }
    let bytes = value
        .encode_utf16()
        .map(|unit| unit as u8)
        .collect::<Vec<_>>();
    arena_c_string(&encode_bytes(&bytes, "base64")).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
///
/// `atob(value)`: base64-decode into a "binary string" (each byte becomes
/// one Latin-1 character). ASCII whitespace and up to two trailing `=` are
/// skipped; anything else outside the alphabet, or a length of 1 mod 4,
/// yields null so the caller throws `InvalidCharacterError`.
pub unsafe extern "C" fn thaw_atob(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let value = unsafe { CStr::from_ptr(value) }.to_string_lossy();
    let mut data: Vec<u8> = value
        .bytes()
        .filter(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | 0x0c | b'\r'))
        .collect();
    if data.len().is_multiple_of(4) {
        for _ in 0..2 {
            if data.last() == Some(&b'=') {
                data.pop();
            }
        }
    }
    if data.len() % 4 == 1 || data.iter().any(|&byte| base64_decode_value(byte).is_none()) {
        return std::ptr::null();
    }
    let mut bytes = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in data {
        let Some(sextet) = base64_decode_value(byte) else {
            continue;
        };
        buffer = (buffer << 6) | u32::from(sextet);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
        }
    }
    let text: String = bytes.iter().map(|&byte| byte as char).collect();
    arena_c_string(&text).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
///
/// Annex B `escape(value)`: every UTF-16 code unit outside
/// `A-Za-z0-9@*_+-./` becomes `%XX` (unit <= 0xFF) or `%uXXXX`.
pub unsafe extern "C" fn thaw_escape(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let units = wtf8_decode_utf16(unsafe { wtf8_bytes(value) });
    let mut out = String::new();
    for unit in units {
        let keep = unit < 0x80
            && ((unit as u8).is_ascii_alphanumeric()
                || matches!(unit as u8, b'@' | b'*' | b'_' | b'+' | b'-' | b'.' | b'/'));
        if keep {
            out.push(unit as u8 as char);
        } else if unit <= 0xFF {
            out.push_str(&format!("%{unit:02X}"));
        } else {
            out.push_str(&format!("%u{unit:04X}"));
        }
    }
    arena_c_string(&out).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// # Safety
/// `value` must reference a valid NUL-terminated UTF-8 string.
///
/// Annex B `unescape(value)`: decodes `%uXXXX` and `%XX` escapes back into
/// UTF-16 code units (invalid escapes are passed through literally).
pub unsafe extern "C" fn thaw_unescape(value: *const c_char) -> *const c_char {
    if value.is_null() {
        return std::ptr::null();
    }
    let hex2 = |bytes: &[u16]| -> Option<u16> {
        let mut result = 0u16;
        for byte in bytes {
            let digit = char::from_u32(u32::from(*byte))?.to_digit(16)? as u16;
            result = result * 16 + digit;
        }
        Some(result)
    };
    let units = wtf8_decode_utf16(unsafe { wtf8_bytes(value) });
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        if units[index] == u16::from(b'%') {
            if index + 5 < units.len() && units[index + 1] == u16::from(b'u') {
                if let Some(code) = hex2(&units[index + 2..index + 6]) {
                    out.push(code);
                    index += 6;
                    continue;
                }
            }
            if index + 2 < units.len() {
                if let Some(code) = hex2(&units[index + 1..index + 3]) {
                    out.push(code);
                    index += 3;
                    continue;
                }
            }
        }
        out.push(units[index]);
        index += 1;
    }
    arena_wtf8(&wtf8_encode_utf16(&out)).map_or(std::ptr::null(), |value| value.cast())
}

#[cfg(test)]
mod string_cache_tests {
    use super::*;
    use std::ffi::CString;

    /// The string cache (oracle on: every hit recomputes and asserts) agrees with the UTF-16 model for strings built
    /// by `arena_string`, grown in place by `thaw_string_append_owned`, and after an arena reset.
    #[test]
    fn cached_length_and_char_code_at_match_the_model() {
        thaw_arena::set_string_cache_oracle(true);
        let check = |pointer: *const c_char, expected: &str| {
            let units: Vec<u16> = expected.encode_utf16().collect();
            assert_eq!(unsafe { thaw_string_length(pointer) }, units.len() as f64, "{expected:?}");
            for index in (0..units.len() + 3).step_by(1 + units.len() / 40) {
                let want = units.get(index).map_or(f64::NAN, |unit| f64::from(*unit));
                let got = unsafe { thaw_string_char_code_at(pointer, index as f64) };
                assert!(got == want || (got.is_nan() && want.is_nan()), "{expected:?}[{index}]");
            }
        };
        for text in ["", "a", "hello world", "h\u{e9}llo", "tail\u{1F600}", "with\0nul"] {
            let pointer = thaw_arena::arena_string(text.as_bytes());
            check(pointer, text);
            check(pointer, text);
        }
        let right = CString::new("ab").unwrap();
        let mut state = [0usize; 3];
        let mut current = thaw_arena::arena_string(b"");
        let mut model = String::new();
        for round in 0..400 {
            current = unsafe { thaw_arena::thaw_string_append_owned(current, right.as_ptr(), state.as_mut_ptr()) }.cast_mut();
            model.push_str("ab");
            if round % 37 == 0 {
                check(current, &model);
            }
        }
        check(current, &model);
        thaw_arena::thaw_arena_reset();
        let fresh = thaw_arena::arena_string(b"after the reset");
        check(fresh, "after the reset");
        // a non-arena string is never cached: same answers, ordinary path
        let owned = CString::new("plain owned string").unwrap();
        check(owned.as_ptr(), "plain owned string");
    }

    /// The position-based operations on cached strings (the oracle checks every cache hit) agree with a UTF-16 model.
    #[test]
    fn cached_index_operations_match_the_model() {
        thaw_arena::set_string_cache_oracle(true);
        let long_ascii = "the quick brown fox jumps over the lazy dog; ".repeat(6);
        let long_wide = "h\u{e9}llo w\u{f6}rld \u{1F600} fin; ".repeat(6);
        for text in [long_ascii.as_str(), long_wide.as_str(), "short", "sh\u{e9}rt"] {
            let value = thaw_arena::arena_string(text.as_bytes());
            let units: Vec<u16> = text.encode_utf16().collect();
            let text_of = |pointer: *const c_char| -> Vec<u16> {
                if pointer.is_null() {
                    return vec![0xDEAD];
                }
                wtf8_decode_utf16(unsafe { wtf8_bytes(pointer) })
            };
            let searches = ["o", "fox", "w\u{f6}r", "", "zzz", "; ", "\u{1F600}"];
            let positions = [-1.0, 0.0, 1.0, 5.0, 17.0, units.len() as f64 - 1.0, units.len() as f64, 1e9];
            for &position in &positions {
                for search in searches {
                    let s = thaw_arena::arena_string(search.as_bytes());
                    let needle: Vec<u16> = search.encode_utf16().collect();
                    unsafe {
                        assert_eq!(
                            thaw_string_index_of(value, s, position),
                            index_of_units(&units, &needle, position),
                            "{text:?}.indexOf({search:?}, {position})"
                        );
                        assert_eq!(
                            thaw_string_last_index_of(value, s, position),
                            last_index_of_units(&units, &needle, position)
                        );
                        assert_eq!(thaw_string_starts_with(value, s, position), starts_with_units(&units, &needle, position));
                        assert_eq!(thaw_string_ends_with(value, s, position), ends_with_units(&units, &needle, position));
                    }
                }
                for end in positions {
                    let clamp = |p: f64| -> usize {
                        if p.is_nan() { 0 } else { p.trunc().clamp(0.0, units.len() as f64) as usize }
                    };
                    let (a, b) = (clamp(position), clamp(end));
                    let (a, b) = if a <= b { (a, b) } else { (b, a) };
                    assert_eq!(text_of(unsafe { thaw_string_substring(value, position, end) }), units[a..b].to_vec());
                }
                let at = unsafe { thaw_string_at(value, position) };
                let want = if position >= 0.0 { units.get(position as usize).copied() } else { None };
                match want {
                    Some(unit) => assert_eq!(text_of(at), vec![unit]),
                    None => assert!(at.is_null()),
                }
                let cp = unsafe { thaw_string_code_point_at(value, position) };
                let want_cp = if position >= 0.0 {
                    char::decode_utf16(units.iter().skip(position as usize).copied())
                        .next()
                        .map(|c| c.map_or(units[position as usize] as f64, |c| c as u32 as f64))
                } else {
                    None
                };
                assert_eq!(cp, want_cp.unwrap_or(-1.0), "{text:?}.codePointAt({position})");
            }
        }
    }
}

#[cfg(test)]
mod console_line_atomicity_tests {
    use super::*;

    #[cfg(unix)]
    /// Two threads writing whole lines to one pipe must never split a line (Node writes a console.log line in one go).
    #[test]
    fn concurrent_console_lines_are_never_split() {
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (read_fd, write_fd) = (fds[0], fds[1]);
        const LINES: usize = 3000;
        let reader = std::thread::spawn(move || {
            let mut data = Vec::new();
            let mut buf = [0u8; 65536];
            loop {
                let n = unsafe { libc::read(read_fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n as usize]);
            }
            data
        });
        let writers: Vec<_> = [b"aaaaaaaaaaaaaaaaaaaaaaaa".as_slice(), b"bbbbbbbbbbbbbbbbbbbbbbbb".as_slice()]
            .into_iter()
            .map(|text| {
                std::thread::spawn(move || {
                    for _ in 0..LINES {
                        console_emit(write_fd, text, true);
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        unsafe { libc::close(write_fd) };
        let data = reader.join().unwrap();
        unsafe { libc::close(read_fd) };
        let text = String::from_utf8(data).unwrap();
        let lines: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 2 * LINES);
        for line in lines {
            assert!(
                line == "aaaaaaaaaaaaaaaaaaaaaaaa" || line == "bbbbbbbbbbbbbbbbbbbbbbbb",
                "split or merged line: {line:?}"
            );
        }
    }
}
