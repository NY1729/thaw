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
