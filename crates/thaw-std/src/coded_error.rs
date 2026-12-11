//! Node-shaped errors raised from native code: `TypeError [ERR_X]`-style errors with a `.code`.
//!
//! A native closure calls `throw_coded_error` and returns anything; the compiled caller sees the pending
//! exception right after the call and unwinds like for a thrown user error (see
//! `thaw_runtime_set_pending_exception`).

use std::ffi::{c_char, CString};

unsafe extern "C" {
    fn thaw_error_frame(name: *const c_char, message: *const c_char) -> *const c_char;
    fn thaw_error_set_prop(error: *const c_char, key: *const c_char, json: *const c_char) -> bool;
    fn thaw_runtime_set_pending_exception(text: *const c_char);
}

/// A framed `new <kind>(message)` with `err.code = code`, or null.
pub(crate) fn coded_error_frame(kind: &str, code: &str, message: &str) -> *const c_char {
    let (Ok(kind), Ok(message)) = (CString::new(kind), CString::new(message.replace('\0', "")))
    else {
        return std::ptr::null();
    };
    let json = format!("\"{code}\"");
    let (Ok(key), Ok(json)) = (CString::new("code"), CString::new(json)) else {
        return std::ptr::null();
    };
    unsafe {
        let frame = thaw_error_frame(kind.as_ptr(), message.as_ptr());
        thaw_error_set_prop(frame, key.as_ptr(), json.as_ptr());
        frame
    }
}

/// Raises `new <kind>(message)` with `err.code = code` in the calling compiled code.
pub(crate) fn throw_coded_error(kind: &str, code: &str, message: &str) {
    let frame = coded_error_frame(kind, code, message);
    if !frame.is_null() {
        unsafe { thaw_runtime_set_pending_exception(frame) };
    }
}

/// `ERR_INVALID_HTTP_TOKEN`: `<what> must be a valid HTTP token ["<name>"]`.
pub(crate) fn invalid_http_token(what: &str, name: &str) -> bool {
    throw_coded_error(
        "TypeError",
        "ERR_INVALID_HTTP_TOKEN",
        &format!("{what} must be a valid HTTP token [{}]", json_quote(name)),
    );
    false
}

fn json_quote(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Node's `checkIsHttpToken`: a non-empty run of RFC 7230 token characters.
pub(crate) fn is_http_token(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// `ERR_HTTP_INVALID_HEADER_VALUE`: `Invalid value "<value>" for header "<name>"`.
pub(crate) fn invalid_header_value(name: &str, value: &str) {
    throw_coded_error(
        "TypeError",
        "ERR_HTTP_INVALID_HEADER_VALUE",
        &format!("Invalid value \"{value}\" for header \"{name}\""),
    );
}

/// `ERR_HTTP_HEADERS_SENT`: `Cannot <action> headers after they are sent to the client`.
pub(crate) fn headers_sent(action: &str) {
    throw_coded_error(
        "Error",
        "ERR_HTTP_HEADERS_SENT",
        &format!("Cannot {action} headers after they are sent to the client"),
    );
}

/// Node's `checkInvalidHeaderChar`: anything but tab, printable ASCII and Latin-1 (`/[^\t\x20-\x7e\x80-\xff]/`).
pub(crate) fn has_invalid_header_char(text: &str) -> bool {
    text.chars()
        .any(|ch| ch == '\u{7f}' || (ch < ' ' && ch != '\t') || ch as u32 > 0xff)
}

/// `ERR_INVALID_CHAR`: `Invalid character in header content ["<name>"]`.
pub(crate) fn invalid_header_content(name: &str) {
    throw_coded_error(
        "TypeError",
        "ERR_INVALID_CHAR",
        &format!("Invalid character in header content [\"{name}\"]"),
    );
}

/// `ERR_INVALID_CHAR`: `Invalid character in statusMessage`.
pub(crate) fn invalid_status_message() {
    throw_coded_error(
        "TypeError",
        "ERR_INVALID_CHAR",
        "Invalid character in statusMessage",
    );
}

/// `ERR_HTTP_TRAILER_INVALID`: a `Trailer` header on a message that is not chunked.
pub(crate) fn trailer_invalid() {
    throw_coded_error(
        "Error",
        "ERR_HTTP_TRAILER_INVALID",
        "Trailers are invalid with this transfer encoding",
    );
}

/// Node's `ERR_INVALID_ARG_TYPE` suffix for a value that is not an object: ` Received <what>`.
pub(crate) fn invalid_arg_type(name: &str, expected: &str, received: &str) {
    throw_coded_error(
        "TypeError",
        "ERR_INVALID_ARG_TYPE",
        &format!("The \"{name}\" argument must be {expected}. Received {received}"),
    );
}

/// `ERR_INVALID_ARG_VALUE` for an argument: `The argument '<name>' <reason>. Received <received>`.
pub(crate) fn invalid_arg_value(name: &str, reason: &str, received: &str) {
    throw_coded_error(
        "TypeError",
        "ERR_INVALID_ARG_VALUE",
        &format!("The argument '{name}' {reason}. Received {received}"),
    );
}

/// Node's `validateLinkHeaderFormat` regexp, `^(?:<[^>]*>)(?:\s*;\s*[^;"\s]+(?:=(")?[^;"\s]*\1)?)*$`.
pub(crate) fn is_link_header_value(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('<') else {
        return false;
    };
    let Some(close) = rest.find('>') else {
        return false;
    };
    let mut segments = rest[close + 1..].split(';');
    if !segments.next().is_some_and(|lead| lead.trim().is_empty()) {
        return false;
    }
    let segments: Vec<&str> = segments.collect();
    let last = segments.len().wrapping_sub(1);
    segments.iter().enumerate().all(|(index, segment)| {
        let segment = segment.trim_start();
        let segment = if index == last {
            segment
        } else {
            segment.trim_end()
        };
        let plain = |text: &str| {
            !text.is_empty() && !text.contains(['"', ';']) && !text.contains(char::is_whitespace)
        };
        plain(segment)
            || segment.split_once("=\"").is_some_and(|(name, value)| {
                plain(name)
                    && value
                        .strip_suffix('"')
                        .is_some_and(|value| value.is_empty() || plain(value))
            })
    })
}
