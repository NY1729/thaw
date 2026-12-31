//! Json values for the native `node:http` surface (`req.headers`, `res.getHeader`, `res.writeHead(code, headers)`).
//! Kept next to `json.rs` because `Value` and its constructors are private to that module tree.

use super::{leak, napi_undefined_value, utf8_or_wtf8, Slot, Value};

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone().into_string()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn text_value(text: &str) -> Value {
    utf8_or_wtf8(text.as_bytes().to_vec())
}

fn object_of(fields: Vec<(String, Value)>) -> Value {
    let mut map = super::Fields::new();
    for (name, value) in fields {
        map.insert(name.into_bytes(), (value).into());
    }
    Value::shared_object(map)
}

/// A header value as Json: absent -> `undefined`, one value -> string, several -> array (`set-cookie`).
pub(crate) fn header_values_json(values: &[String], numeric: bool) -> *mut Value {
    leak(match values {
        [] => napi_undefined_value(),
        [one] if numeric => one
            .parse::<serde_json::Number>()
            .map_or_else(|_| text_value(one), Value::Number),
        [one] => text_value(one),
        many => Value::shared_array(many.iter().map(|text| text_value(text)).collect()),
    })
}

#[cfg(test)]
pub(crate) fn undefined_json() -> *mut Value {
    leak(napi_undefined_value())
}

/// One shared `undefined` per thread, for record fields that are always `undefined` (`socket.encrypted`).
pub(crate) fn shared_undefined_json() -> *mut Value {
    // A plain heap box owned by this cache for the thread's lifetime: `leak` hands out arena-owned boxes once resets
    // run, which a reset would free under the cached pointer.
    thread_local!(static UNDEFINED: *mut Value = std::rc::Rc::into_raw(std::rc::Rc::<Value>::new(napi_undefined_value())).cast_mut());
    UNDEFINED.with(|pointer| *pointer)
}

pub(crate) fn string_array_json(items: &[String]) -> *mut Value {
    leak(Value::shared_array(
        items.iter().map(|text| text_value(text)).collect(),
    ))
}

pub(crate) fn empty_object_json() -> *mut Value {
    leak(object_of(Vec::new()))
}

/// `name -> value` object (`req.headers`): one entry per name, `set-cookie` always an array.
pub(crate) fn merged_headers_json(entries: &[(String, String)]) -> *mut Value {
    leak(object_of(
        entries
            .iter()
            .map(|(name, value)| {
                let json = if name == "set-cookie" {
                    Value::shared_array(value.split('\n').map(text_value).collect())
                } else {
                    text_value(value)
                };
                (name.clone(), json)
            })
            .collect(),
    ))
}

/// `name -> string[]` object (`req.headersDistinct`, `res.getHeaders()` style with arrays).
pub(crate) fn distinct_headers_json(entries: &[(String, Vec<String>)]) -> *mut Value {
    leak(object_of(
        entries
            .iter()
            .map(|(name, values)| {
                (
                    name.clone(),
                    Value::shared_array(values.iter().map(|text| text_value(text)).collect()),
                )
            })
            .collect(),
    ))
}

/// `name -> string | number | string[]` (`res.getHeaders()`); `numeric` lists the names last set from a number.
pub(crate) fn response_headers_json(
    entries: &[(String, Vec<String>)],
    numeric: &[String],
) -> *mut Value {
    leak(object_of(
        entries
            .iter()
            .map(|(name, values)| {
                let json = match values.as_slice() {
                    [one] if numeric.contains(name) => one
                        .parse::<serde_json::Number>()
                        .map_or_else(|_| text_value(one), Value::Number),
                    [one] => text_value(one),
                    many => Value::shared_array(many.iter().map(|text| text_value(text)).collect()),
                };
                (name.clone(), json)
            })
            .collect(),
    ))
}

/// Whether a `setHeader` argument was a JSON number (`getHeader` hands such a value back as a number, like Node).
///
/// # Safety
/// `value` must be null or a live Json value.
pub(crate) unsafe fn header_is_number(value: *const Value) -> bool {
    matches!(unsafe { value.as_ref() }, Some(Value::Number(_)))
}

/// Node's `validateObject` for a Json argument: `None` for an object, otherwise the `Received ...` text of the
/// value (`type string ('x')`, `undefined`, `an instance of Array`, ...).
///
/// # Safety
/// `value` must be null or a live Json value.
pub(crate) unsafe fn non_object_received(value: *const Value) -> Option<String> {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return Some("undefined".into());
    };
    if super::is_json_undefined(value) {
        return Some("undefined".into());
    }
    match value {
        Value::Object(_) | Value::Host(_) => None,
        Value::Null => Some("null".into()),
        Value::Array(_) => Some("an instance of Array".into()),
        Value::String(text) => Some(format!("type string ('{text}')")),
        Value::Number(number) => Some(format!("type number ({number})")),
        Value::Bool(flag) => Some(format!("type boolean ({flag})")),
        _ => Some("an instance of Object".into()),
    }
}

/// One header value (scalar) or several (an array, or an engine-side array-like).
fn header_texts(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => super::shared_array_ref(items)
            .iter()
            .filter_map(|item| scalar_text(item))
            .collect(),
        Value::Host(lease) => super::host_enumerable_entries(lease)
            .into_iter()
            .filter_map(|(_, item)| scalar_text(&item))
            .collect(),
        other => scalar_text(other).into_iter().collect(),
    }
}

/// A header argument (`setHeader(name, value)`): a scalar is one value, an array is several; anything else is none.
///
/// # Safety
/// `value` must be null or a live Json value.
pub(crate) unsafe fn header_values_of(value: *const Value) -> Vec<String> {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return Vec::new();
    };
    if super::is_json_undefined(value) {
        return Vec::new();
    }
    header_texts(value)
}

/// A flat `[name, value, ...]` headers array of odd length (Node: `ERR_INVALID_ARG_VALUE`): its inspected form.
///
/// # Safety
/// `value` must be null or a live Json value.
pub(crate) unsafe fn odd_header_array(value: *const Value) -> Option<String> {
    let items: Vec<Slot> = match (unsafe { value.as_ref() })? {
        Value::Array(items) => super::shared_array_ref(items).to_vec(),
        // A JS array from the engine arrives as an object keyed `0`, `1`, ...
        Value::Host(lease) => {
            let entries = super::host_enumerable_entries(lease);
            if entries.is_empty()
                || !entries
                    .iter()
                    .enumerate()
                    .all(|(position, (name, _))| name.as_slice() == position.to_string().as_bytes())
            {
                return None;
            }
            entries.into_iter().map(|(_, value)| value).collect()
        }
        _ => return None,
    };
    if items.len().is_multiple_of(2)
        || matches!(items.first().map(|slot| &**slot), Some(Value::Array(_)))
    {
        return None;
    }
    let shown: Vec<String> = items
        .iter()
        .map(|item| match &**item {
            Value::String(text) => format!("'{text}'"),
            other => scalar_text(other).unwrap_or_else(|| "undefined".into()),
        })
        .collect();
    Some(format!("[ {} ]", shown.join(", ")))
}

/// `undefined` / `null` where `writeHead` expects its status message or headers.
pub(crate) fn is_absent_header_argument(value: *const Value) -> bool {
    match unsafe { value.as_ref() } {
        None => true,
        Some(value) => super::is_json_undefined(value) || matches!(value, Value::Null),
    }
}

/// `[k, v, k, v]` or `[[k, v], [k, v]]`; a repeated name keeps every value (Node removes the earlier headers of
/// that name, then appends each one).
fn header_entries_of_list(items: &[Slot]) -> Vec<(String, Vec<String>)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if matches!(items.first().map(|slot| &**slot), Some(Value::Array(_))) {
        for item in items.iter() {
            if let Value::Array(pair) = &**item {
                if let [name, value] = super::shared_array_ref(pair).as_slice() {
                    if let (Some(name), Some(value)) = (scalar_text(name), scalar_text(value)) {
                        pairs.push((name, value));
                    }
                }
            }
        }
    } else {
        for pair in items.chunks(2) {
            if let [name, value] = pair {
                if let (Some(name), Some(value)) = (scalar_text(name), scalar_text(value)) {
                    pairs.push((name, value));
                }
            }
        }
    }
    let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
    for (name, value) in pairs {
        match grouped
            .iter_mut()
            .find(|(known, _)| known.eq_ignore_ascii_case(&name))
        {
            Some((_, values)) => values.push(value),
            None => grouped.push((name, vec![value])),
        }
    }
    grouped
}

/// `writeHead`'s headers argument: an object (`{name: value | value[]}`) or a flat `[name, value, ...]` array.
///
/// # Safety
/// `value` must be null or a live Json value.
pub(crate) unsafe fn header_entries_of(value: *const Value) -> Vec<(String, Vec<String>)> {
    let Some(value) = (unsafe { value.as_ref() }) else {
        return Vec::new();
    };
    // `writeHead(code)` / `writeHead(code, undefined)`: the absent headers arrive as the `undefined` sentinel object.
    if super::is_json_undefined(value) || matches!(value, Value::Null) {
        return Vec::new();
    }
    match value {
        Value::Object(fields) => super::shared_object_ref(fields)
            .iter()
            .filter(|(_, value)| !super::is_json_undefined(value))
            .map(|(name, value)| {
                (
                    String::from_utf8_lossy(name).into_owned(),
                    header_texts(value),
                )
            })
            .collect(),
        // An object built by the JS engine (`Object.fromEntries(response.headers)`): its own enumerable entries.
        Value::Host(lease) => {
            let entries = super::host_enumerable_entries(lease);
            // A JS array arrives as an object keyed `0`, `1`, ...: read it as the `[k, v, ...]` list it is.
            if !entries.is_empty()
                && entries
                    .iter()
                    .enumerate()
                    .all(|(position, (name, _))| name.as_slice() == position.to_string().as_bytes())
            {
                let items: Vec<Slot> = entries.into_iter().map(|(_, value)| value).collect();
                return header_entries_of_list(&items);
            }
            entries
                .into_iter()
                .filter(|(_, value)| !super::is_json_undefined(value))
                .map(|(name, value)| {
                    (
                        String::from_utf8_lossy(&name).into_owned(),
                        header_texts(&value),
                    )
                })
                .collect()
        }
        Value::Array(items) => header_entries_of_list(super::shared_array_ref(items)),
        _ => Vec::new(),
    }
}

/// A real Error (non-enumerable `message`, `err.code`) as Json: an error frame string, as a thrown error crosses.
/// Also returns the frame's address: the Error lives only while that arena allocation does, so a caller that hands
/// the value out on a later turn must root it.
pub(crate) fn coded_error_json(kind: &str, code: &str, message: &str) -> (*mut Value, usize) {
    let frame = crate::coded_error::coded_error_frame(kind, code, message);
    if frame.is_null() {
        return (leak(napi_undefined_value()), 0);
    }
    // The text copy that carries the Error's identity (props and `===`), as `error_ref` reads it back.
    let text = unsafe { std::ffi::CStr::from_ptr(super::thaw_error_json_text(frame)) }
        .to_string_lossy()
        .into_owned();
    (leak(Value::String(text.into())), frame as usize)
}

/// A plain object of boolean and string fields, as Json.
pub(crate) fn receiver_json(flags: &[(&str, bool)], texts: &[(&str, &str)]) -> *mut Value {
    let mut fields: Vec<(String, Value)> = Vec::new();
    for (name, flag) in flags {
        fields.push(((*name).to_string(), Value::Bool(*flag)));
    }
    for (name, text) in texts {
        fields.push(((*name).to_string(), text_value(text)));
    }
    leak(object_of(fields))
}
