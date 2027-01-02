//! The exported C ABI. Layouts match thaw-js (`thaw_tjs_*` in its `host.rs`); the behaviour is in `bridge.rs`
//! and `js/bridge.js`.

use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::bridge::{self, borrowed, handle_list, Arg, Settle};

#[repr(C)]
pub struct ThawResult {
    pub value: *mut c_char,
    pub error: *mut c_char,
}

#[repr(C)]
pub struct HandleResult {
    pub value: u64,
    pub error: *mut c_char,
}

#[repr(C)]
pub struct ExactResult {
    pub value: u64,
    pub exception_handle: u64,
    pub exception_object_like: u8,
    pub error: *mut c_char,
}

fn failed(error: String) -> ThawResult {
    ThawResult {
        value: ptr::null_mut(),
        error: thaw_arena::owned_string(error),
    }
}

/// A result wire, registered so compiled code may decode the leases in it.
fn graph(wire: Result<String, String>) -> ThawResult {
    match wire {
        Ok(wire) => {
            let value = thaw_arena::owned_string(wire);
            // SAFETY: `value` is a fresh arena-owned string.
            if unsafe { thaw_arena::register_owned_graph_wire(value) } {
                ThawResult {
                    value,
                    error: ptr::null_mut(),
                }
            } else {
                failed("Unable to register JavaScript graph result".into())
            }
        }
        Err(error) => failed(error),
    }
}

fn plain(text: Result<String, String>) -> ThawResult {
    match text {
        Ok(text) => ThawResult {
            value: thaw_arena::owned_string(text),
            error: ptr::null_mut(),
        },
        Err(error) => failed(error),
    }
}

pub(crate) fn handle(value: Result<f64, String>) -> HandleResult {
    match value {
        Ok(value) => HandleResult {
            value: value as u64,
            error: ptr::null_mut(),
        },
        Err(error) => HandleResult {
            value: 0,
            error: thaw_arena::owned_string(error),
        },
    }
}

fn exact(value: Result<[u64; 3], String>) -> ExactResult {
    match value {
        Ok([value, exception_handle, object]) => ExactResult {
            value,
            exception_handle,
            exception_object_like: object as u8,
            error: ptr::null_mut(),
        },
        Err(error) => ExactResult {
            value: 0,
            exception_handle: 0,
            exception_object_like: 0,
            error: thaw_arena::owned_string(error),
        },
    }
}

/// Borrows each C string argument, or fails the call.
macro_rules! texts {
    ($fail:ident, $($name:ident),+) => {
        // SAFETY: the caller passes null or NUL-terminated strings.
        $(let Some($name) = (unsafe { borrowed($name) }) else {
            return $fail(Err("invalid string argument".into()));
        };)+
    };
}

macro_rules! direct {
    ($fail:ident, $handles:ident) => {
        // SAFETY: compiled code passes null or a counted handle list.
        let Some($handles) = (unsafe { handle_list($handles) }) else {
            return $fail(Err("null JsValue array".into()));
        };
    };
}

fn id(handle: u64) -> Arg<'static> {
    Arg::Num(handle as f64)
}

// ----- scripts, packages, globals -----

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_load_script(source: *const c_char) -> u8 {
    // SAFETY: null or NUL-terminated.
    let Some(source) = (unsafe { borrowed(source) }) else {
        return 0;
    };
    match crate::load(&source) {
        Ok(()) => 1,
        Err(error) => {
            eprintln!("thaw-v8: failed to load script: {error}");
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_register(name: *const c_char, bundle: *const c_char) -> u8 {
    // SAFETY: null or NUL-terminated.
    let (Some(name), Some(bundle)) = (unsafe { (borrowed(name), borrowed(bundle)) }) else {
        return 0;
    };
    crate::bridge::keep_builtin(&name, &bundle);
    match bridge::text("register", &[Arg::Text(&name), Arg::Text(&bundle)]) {
        Ok(_) => 1,
        Err(error) => {
            eprintln!("thaw-v8: failed to load package `{name}`: {error}");
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_get_global(name: *const c_char) -> i64 {
    // SAFETY: null or NUL-terminated.
    let Some(name) = (unsafe { borrowed(name) }) else {
        return 0;
    };
    bridge::number("global", &[Arg::Text(&name)]).unwrap_or(0.0) as i64
}

// ----- handles -----

#[no_mangle]
pub extern "C" fn thaw_tjs_retain_handle(handle: i64) -> u8 {
    u8::from(crate::handles::retain(handle as u64))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_release_handle(handle: i64) -> u8 {
    u8::from(crate::handles::release(handle as u64))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_release_all_handles() -> u64 {
    if !crate::started() {
        return 0;
    }
    bridge::number("releaseAll", &[]).unwrap_or(0.0) as u64
}

/// The reference rides in the wire an async callback is about to return: dropped once the script decoded it.
#[no_mangle]
pub extern "C" fn thaw_tjs_release_after_decode(handle: i64) {
    bridge::release_after_decode(handle as u64);
}

#[no_mangle]
pub extern "C" fn thaw_tjs_defer_mark() -> i64 {
    bridge::number("deferMark", &[]).unwrap_or(0.0) as i64
}

#[no_mangle]
pub extern "C" fn thaw_tjs_defer_push(handle: i64) {
    let _ = bridge::number("deferPush", &[Arg::Num(handle as f64)]);
}

#[no_mangle]
pub extern "C" fn thaw_tjs_defer_drain(mark: i64) {
    let _ = bridge::number("deferDrain", &[Arg::Num(mark as f64)]);
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_release_native_handle_array(handles: *const u8) {
    // SAFETY: compiled code passes null or a counted handle list.
    for &handle in unsafe { handle_list(handles) }.unwrap_or(&[]) {
        thaw_tjs_release_handle(handle as i64);
    }
}

// ----- values -----

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_retain_graph_result(wire: *const c_char) -> HandleResult {
    texts!(handle, wire);
    handle(bridge::number("retainGraph", &[Arg::Text(&wire)]))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_capture_handle_graph_result(value: u64) -> ThawResult {
    graph(bridge::text("capture", &[id(value)]))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_resolve_handle_graph_result(value: u64) -> ThawResult {
    graph(bridge::text("resolveGraph", &[id(value)]))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_get_property_result(
    value: u64,
    name: *const c_char,
) -> HandleResult {
    texts!(handle, name);
    handle(bridge::number(
        "getProperty",
        &[id(value), Arg::Text(&name)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_get_property_json_key_result(
    value: u64,
    key: *const c_char,
) -> HandleResult {
    texts!(handle, key);
    handle(bridge::number(
        "getPropertyKey",
        &[id(value), Arg::Text(&key)],
    ))
}

/// `tag`: 0 an owned `handle` (or `error`), 1 number, 2 boolean (`number` is 0 or 1), 3 null, 4 undefined.
#[repr(C)]
pub struct PrimitiveResult {
    pub tag: u8,
    pub handle: u64,
    pub number: f64,
    pub error: *mut c_char,
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_get_property_primitive_result(
    value: u64,
    key: *const c_char,
) -> PrimitiveResult {
    let primitive = |tag, number| PrimitiveResult {
        tag,
        handle: 0,
        number,
        error: ptr::null_mut(),
    };
    let stored = |result: HandleResult| PrimitiveResult {
        tag: 0,
        handle: result.value,
        number: 0.0,
        error: result.error,
    };
    // SAFETY: null or NUL-terminated.
    let fast = (!key.is_null())
        .then(|| unsafe { CStr::from_ptr(key) }.to_str().ok())
        .flatten()
        .and_then(|key| bridge::get_primitive(value, key));
    match fast {
        Some(bridge::Got::Number(number)) => primitive(1, number),
        Some(bridge::Got::Bool(flag)) => primitive(2, f64::from(u8::from(flag))),
        Some(bridge::Got::Null) => primitive(3, 0.0),
        Some(bridge::Got::Undefined) => primitive(4, 0.0),
        Some(bridge::Got::Handle(result)) => stored(handle(result)),
        None => stored(unsafe { thaw_tjs_get_property_json_key_result(value, key) }),
    }
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_get_property_exact_result(
    value: u64,
    name: *const c_char,
) -> ExactResult {
    texts!(exact, name);
    exact(bridge::triple(
        "getPropertyExact",
        &[id(value), Arg::Text(&name)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_set_property_graph_result(
    value: u64,
    key: *const c_char,
    wire: *const c_char,
) -> HandleResult {
    texts!(handle, key, wire);
    handle(bridge::number(
        "setProperty",
        &[id(value), Arg::Text(&key), Arg::Text(&wire)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_property_predicate_json_key_result(
    value: u64,
    key: *const c_char,
    operation: u8,
) -> HandleResult {
    texts!(handle, key);
    handle(bridge::number(
        "predicate",
        &[id(value), Arg::Text(&key), Arg::Num(f64::from(operation))],
    ))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_host_query_result(value: u64, operation: u8) -> ThawResult {
    plain(bridge::query_fast(value, operation).map_or_else(
        || bridge::text("query", &[id(value), Arg::Num(f64::from(operation))]),
        Ok,
    ))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_host_enumerate_result(value: u64, operation: u8) -> ThawResult {
    graph(bridge::text(
        "enumerate",
        &[id(value), Arg::Num(f64::from(operation))],
    ))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_host_date_set_result(_value: u64, _timestamp: f64) -> ThawResult {
    failed("thaw-v8 does not support the live host operation `date_set`".into())
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_error_from_tagged_handle(value: *const c_char) -> HandleResult {
    texts!(handle, value);
    handle(bridge::number("errorFromTagged", &[Arg::Text(&value)]))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_lookup_native_object(
    pointer: *const c_void,
    layout: *const c_char,
) -> HandleResult {
    texts!(handle, layout);
    handle(bridge::number(
        "lookupNative",
        &[Arg::Num(pointer as usize as f64), Arg::Text(&layout)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_intern_native_object(
    pointer: *const c_void,
    layout: *const c_char,
    candidate: u64,
) -> HandleResult {
    texts!(handle, layout);
    // rooted while a wrapper lives, so its address is never reused under one
    bridge::root_native(pointer as usize);
    handle(bridge::number(
        "internNative",
        &[
            Arg::Num(pointer as usize as f64),
            Arg::Text(&layout),
            id(candidate),
        ],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_native_object_pointer(
    value: u64,
    expected_layout: *const c_char,
) -> HandleResult {
    texts!(handle, expected_layout);
    // a stale handle is not an error: 0 says it is no wrapper
    let found = bridge::number("nativePointer", &[id(value), Arg::Text(&expected_layout)]);
    handle(Ok(found.unwrap_or(0.0)))
}

// ----- properties, keys, iteration -----

#[no_mangle]
pub extern "C" fn thaw_tjs_handle_is_number(value: u64) -> f64 {
    bridge::number("isNumber", &[id(value)]).unwrap_or(0.0)
}

/// NaN for a value that is not a number.
#[no_mangle]
pub extern "C" fn thaw_tjs_handle_number_value(value: u64) -> f64 {
    bridge::number("numberValue", &[id(value)]).unwrap_or(f64::NAN)
}

#[no_mangle]
pub extern "C" fn thaw_tjs_handle_to_string(value: u64) -> *const c_char {
    let text = bridge::text("handleText", &[id(value)]);
    thaw_arena::owned_string(text.unwrap_or_else(|_| "[invalid JsValue]".into()))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_has_property_result(
    value: u64,
    name: *const c_char,
) -> HandleResult {
    texts!(handle, name);
    handle(bridge::number(
        "hasProperty",
        &[id(value), Arg::Text(&name)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_set_property_json_graph_result(
    value: u64,
    name: *const c_char,
    args: *const c_char,
) -> ThawResult {
    texts!(plain, name, args);
    graph(bridge::text(
        "setJson",
        &[id(value), Arg::Text(&name), Arg::Text(&args)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_event_key_handle_result(
    wire: *const c_char,
    is_symbol: u8,
) -> HandleResult {
    texts!(handle, wire);
    handle(bridge::number(
        "eventKey",
        &[Arg::Text(&wire), Arg::Bool(is_symbol != 0)],
    ))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_handle_typed_array_probe(value: u64) -> *const c_char {
    match bridge::text("typedProbe", &[id(value)]) {
        Ok(text) if !text.is_empty() => thaw_arena::owned_string(text),
        _ => ptr::null(),
    }
}

/// -1 for a value that is not a typed array.
#[no_mangle]
pub extern "C" fn thaw_tjs_typed_length(value: u64) -> f64 {
    bridge::number("typedLength", &[id(value)]).unwrap_or(-1.0)
}

#[no_mangle]
pub extern "C" fn thaw_tjs_typed_element_is_number(value: u64, index: f64) -> f64 {
    bridge::number("typedIsNumber", &[id(value), Arg::Num(index)]).unwrap_or(0.0)
}

#[no_mangle]
pub extern "C" fn thaw_tjs_typed_element_number(value: u64, index: f64) -> f64 {
    bridge::number("typedGet", &[id(value), Arg::Num(index)]).unwrap_or(f64::NAN)
}

#[no_mangle]
pub extern "C" fn thaw_tjs_typed_element_set_number(value: u64, index: f64, number: f64) -> f64 {
    bridge::number("typedSet", &[id(value), Arg::Num(index), Arg::Num(number)]).unwrap_or(0.0)
}

#[no_mangle]
pub extern "C" fn thaw_tjs_handle_is_plain_data(value: u64) -> u8 {
    u8::from(bridge::number("isPlainData", &[id(value)]) == Ok(1.0))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_new_function(args: *const c_char) -> HandleResult {
    texts!(handle, args);
    handle(bridge::number("newFunction", &[Arg::Text(&args)]))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_delete_property_result(
    value: u64,
    name: *const c_char,
) -> HandleResult {
    texts!(handle, name);
    handle(bridge::number(
        "deleteProperty",
        &[id(value), Arg::Text(&name)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_set_property_result(
    value: u64,
    name: *const c_char,
    new_value: u64,
) -> HandleResult {
    texts!(handle, name);
    handle(bridge::number(
        "setHandleProperty",
        &[id(value), Arg::Text(&name), id(new_value)],
    ))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_to_iterator_exact_result(source: u64) -> ExactResult {
    exact(bridge::triple("toIterator", &[id(source)]))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_to_async_iterator_exact_result(source: u64) -> ExactResult {
    exact(bridge::triple("toAsyncIterator", &[id(source)]))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_iterator_step_exact_result(
    iterator: u64,
    mode: u8,
    thrown_text: *const c_char,
) -> ExactResult {
    // SAFETY: null or NUL-terminated.
    let thrown = unsafe { borrowed(thrown_text) }.unwrap_or_default();
    exact(bridge::triple(
        "iteratorStep",
        &[id(iterator), Arg::Num(f64::from(mode)), Arg::Text(&thrown)],
    ))
}

// ----- calls -----

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_graph_result(
    name: *const c_char,
    args: *const c_char,
) -> ThawResult {
    let fail = |e: Result<String, String>| graph(e);
    texts!(fail, name, args);
    graph(bridge::text(
        "callByName",
        &[Arg::Text(&name), Arg::Text(&args)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_class_call(
    symbol: *const c_char,
    args: *const c_char,
    receiver: i64,
    flags: u8,
) -> ThawResult {
    texts!(plain, symbol, args);
    plain(bridge::text(
        "classCall",
        &[
            Arg::Text(&symbol),
            Arg::Text(&args),
            Arg::Num(receiver as f64),
            Arg::Num(f64::from(flags)),
        ],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_typed_result(
    symbol: *const c_char,
    args: *const c_char,
) -> ThawResult {
    texts!(plain, symbol, args);
    plain(bridge::text(
        "callTyped",
        &[Arg::Text(&symbol), Arg::Text(&args)],
    ))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_take_thrown_handle() -> i64 {
    bridge::number("takeThrown", &[]).unwrap_or(0.0) as i64
}

#[no_mangle]
pub extern "C" fn thaw_tjs_exception_native_token(_value: u64) -> u64 {
    0
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_construct_handle_graph_args_result(
    value: u64,
    args: *const c_char,
) -> HandleResult {
    texts!(handle, args);
    handle(bridge::number("construct", &[id(value), Arg::Text(&args)]))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_handle_handle_graph_args_result(
    value: u64,
    args: *const c_char,
    defer: bool,
) -> HandleResult {
    texts!(handle, args);
    handle(bridge::number(
        "callHandle",
        &[id(value), Arg::Text(&args), Arg::Bool(defer)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_handle_mixed_graph_result(
    value: u64,
    args: *const c_char,
    handles: *const u8,
) -> ThawResult {
    texts!(plain, args);
    direct!(plain, handles);
    graph(bridge::text(
        "mixedGraph",
        &[id(value), Arg::Text(&args), Arg::Nums(handles)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_handle_mixed_exact_consuming_result(
    value: u64,
    args: *const c_char,
    handles: *const u8,
) -> ExactResult {
    texts!(exact, args);
    direct!(exact, handles);
    exact(bridge::triple(
        "mixedExact",
        &[id(value), Arg::Text(&args), Arg::Nums(handles)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_handle_mixed_handle_graph_args_result(
    value: u64,
    args: *const c_char,
    handles: *const u8,
) -> HandleResult {
    texts!(handle, args);
    direct!(handle, handles);
    handle(bridge::number(
        "mixedHandle",
        &[
            id(value),
            Arg::Text(&args),
            Arg::Nums(handles),
            Arg::Bool(false),
        ],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_handle_mixed_handle_graph_args_consuming_result(
    value: u64,
    args: *const c_char,
    handles: *const u8,
) -> HandleResult {
    texts!(handle, args);
    direct!(handle, handles);
    handle(bridge::number(
        "mixedHandle",
        &[
            id(value),
            Arg::Text(&args),
            Arg::Nums(handles),
            Arg::Bool(true),
        ],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_method_handle_graph_args_result(
    value: u64,
    name: *const c_char,
    args: *const c_char,
    chain: bool,
) -> HandleResult {
    texts!(handle, name, args);
    handle(bridge::number(
        "methodHandle",
        &[
            id(value),
            Arg::Text(&name),
            Arg::Text(&args),
            Arg::Bool(chain),
        ],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_selected_method_graph_result(
    receiver: u64,
    selected: u64,
    name: *const c_char,
    args: *const c_char,
) -> ThawResult {
    texts!(plain, name, args);
    graph(bridge::text(
        "selectedGraph",
        &[
            id(receiver),
            id(selected),
            Arg::Text(&name),
            Arg::Text(&args),
        ],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_selected_method_handle_graph_args_result(
    receiver: u64,
    selected: u64,
    name: *const c_char,
    args: *const c_char,
    _defer: bool,
) -> HandleResult {
    texts!(handle, name, args);
    handle(bridge::number(
        "selectedHandle",
        &[
            id(receiver),
            id(selected),
            Arg::Text(&name),
            Arg::Text(&args),
        ],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_handle_graph_result(
    value: u64,
    args: *const c_char,
) -> ThawResult {
    texts!(plain, args);
    graph(bridge::text("handleGraph", &[id(value), Arg::Text(&args)]))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_handle_with_this_graph_wire_result(
    value: u64,
    args: *const c_char,
) -> ThawResult {
    texts!(plain, args);
    graph(bridge::text("thisGraph", &[id(value), Arg::Text(&args)]))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_method_graph_result(
    value: u64,
    name: *const c_char,
    args: *const c_char,
) -> ThawResult {
    texts!(plain, name, args);
    graph(bridge::text(
        "methodGraph",
        &[id(value), Arg::Text(&name), Arg::Text(&args)],
    ))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_call_handle_value_graph_result(value: u64, argument: u64) -> ThawResult {
    graph(bridge::text("valueGraph", &[id(value), id(argument)]))
}

/// One argument of [`thaw_tjs_call_primitive_result`]: `tag` 0 is a number (`bits` holds the f64), 1 a
/// boolean, 2 a compiled string (`bits` is its pointer), 3 the JSON wire text of one argument (owned by the call).
#[repr(C)]
pub struct PrimitiveArg {
    tag: u64,
    bits: u64,
}

/// # Safety
/// A tag 2 or 3 `bits` is a live compiled string; a tag 3 string is destroyed here.
unsafe fn primitive_json(arg: &PrimitiveArg, out: &mut String) {
    match arg.tag {
        0 => {
            let n = f64::from_bits(arg.bits);
            if n.is_finite() && !(n == 0.0 && n.is_sign_negative()) {
                out.push_str(&n.to_string());
            } else {
                let text = match n {
                    n if n.is_nan() => "NaN",
                    0.0 => "-0",
                    n if n > 0.0 => "Infinity",
                    _ => "-Infinity",
                };
                out.push_str(&format!("{{\"__thaw_tjs_num__\":\"{text}\"}}"));
            }
        }
        1 => out.push_str(if arg.bits != 0 { "true" } else { "false" }),
        3 => {
            let text = arg.bits as usize as *mut c_char;
            // SAFETY: per the caller.
            unsafe {
                out.push_str(&String::from_utf8_lossy(
                    thaw_arena::NativeStr::from_ptr(text).to_bytes(),
                ));
                thaw_arena::destroy_string(text);
            }
        }
        _ => {
            // SAFETY: per the caller.
            let bytes = unsafe {
                thaw_arena::NativeStr::from_ptr(arg.bits as usize as *const c_char).to_bytes()
            };
            // escaped by UTF-16 unit, so lone surrogates survive
            out.push('"');
            for unit in thaw_arena::wtf8_decode_utf16(bytes) {
                match unit {
                    0x20..=0x7e if unit != 0x22 && unit != 0x5c => out.push(unit as u8 as char),
                    _ => out.push_str(&format!("\\u{unit:04x}")),
                }
            }
            out.push('"');
        }
    }
}

/// [`thaw_tjs_call_typed_result`] for primitive arguments: a result of the wanted kind (`want` 0 number,
/// 1 boolean, 2 ignored) is written to `out` and `value` is null.
///
/// # Safety
/// `args` points to `count` [`PrimitiveArg`]s and `out` to a writable f64.
#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_primitive_result(
    symbol: *const c_char,
    args: *const PrimitiveArg,
    count: usize,
    want: u64,
    out: *mut f64,
) -> ThawResult {
    texts!(plain, symbol);
    // SAFETY: per the caller.
    let args = unsafe { std::slice::from_raw_parts(args, count) };
    let mut json = String::from("[");
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        // SAFETY: per the caller.
        unsafe { primitive_json(arg, &mut json) };
    }
    json.push(']');
    let result = bridge::call(
        "callPrimitive",
        &[Arg::Text(&symbol), Arg::Text(&json), Arg::Num(want as f64)],
        |scope, value| match value.number_value(scope) {
            Some(number) if value.is_number() => Err(number),
            _ => Ok(value.to_rust_string_lossy(scope)),
        },
    );
    match result {
        Ok(Err(number)) => {
            // SAFETY: per the caller.
            unsafe { *out = number };
            ThawResult {
                value: ptr::null_mut(),
                error: ptr::null_mut(),
            }
        }
        Ok(Ok(text)) => plain(Ok(text)),
        Err(error) => failed(error),
    }
}

// ----- compiled callbacks and promises -----

#[no_mangle]
pub extern "C" fn thaw_tjs_callback_identity(identity: *const c_void) {
    bridge::set_identity(identity);
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_register_native_callback_graph(
    adapter: *const c_void,
    context: *const c_void,
    mask: u64,
    params: u64,
    _void_result: u8,
    finish: *const c_void,
    has_rest: u8,
) -> HandleResult {
    // SAFETY: the adapter and context come from compiled code together.
    handle(unsafe { bridge::callback(adapter, context, mask, params, finish, has_rest != 0) })
}

/// An object-literal method: the receiver already crosses as the leading `this` of every graph callback.
#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_register_native_method_callback_graph(
    adapter: *const c_void,
    context: *const c_void,
    mask: u64,
    params: u64,
    void_result: u8,
    finish: *const c_void,
    has_rest: u8,
) -> HandleResult {
    // SAFETY: as for a plain callback.
    unsafe {
        thaw_tjs_register_native_callback_graph(
            adapter,
            context,
            mask,
            params,
            void_result,
            finish,
            has_rest,
        )
    }
}

#[no_mangle]
pub extern "C" fn thaw_tjs_watch_handle(value: i64, native: *mut c_void, settle: Settle) {
    bridge::watch(value as u64, native, settle, 0);
}

#[no_mangle]
pub extern "C" fn thaw_tjs_watch_thenable(value: i64, native: *mut c_void, settle: Settle) -> u8 {
    u8::from(bridge::watch(value as u64, native, settle, 1))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_watch_promise(handle: i64, native: *mut c_void, settle: Settle) {
    bridge::watch(handle as u64, native, settle, 2);
}

// ----- process -----

/// Set when an `uncaughtException` listener threw: Node then exits with status 7.
static LISTENER_FAILED: AtomicBool = AtomicBool::new(false);

/// `value` 1: a listener took it (or threw, and `error` is what).
fn emitted(name: &str, args: &[Arg]) -> HandleResult {
    match bridge::number(name, args) {
        Ok(handled) => handle(Ok(handled)),
        Err(error) => HandleResult {
            value: 1,
            error: thaw_arena::owned_string(error),
        },
    }
}

/// Compiled code asks with null when nothing failed.
fn reported(name: &str, message: *const c_char) -> HandleResult {
    // SAFETY: null or a NUL-terminated string from compiled code.
    match unsafe { borrowed(message) } {
        Some(text) => emitted(name, &[Arg::Text(&text)]),
        None => handle(Ok(0.0)),
    }
}

#[no_mangle]
pub extern "C" fn thaw_tjs_emit_uncaught_result(message: *const c_char) -> HandleResult {
    let result = reported("emitUncaught", message);
    if !result.error.is_null() {
        LISTENER_FAILED.store(true, Ordering::Relaxed);
    }
    result
}

#[no_mangle]
pub extern "C" fn thaw_tjs_emit_unhandled_rejection_result(message: *const c_char) -> HandleResult {
    reported("emitRejection", message)
}

#[no_mangle]
pub extern "C" fn thaw_tjs_emit_rejection_handled_result() -> HandleResult {
    emitted("emitRejectionHandled", &[])
}

#[no_mangle]
pub extern "C" fn thaw_tjs_handle_to_console_string(value: u64) -> *const c_char {
    let text = bridge::text("consoleText", &[id(value)]);
    thaw_arena::owned_string(text.unwrap_or_else(|_| "[invalid JsValue]".into()))
}

/// A routed entry calls this before the compiled promise queue: ticks run before promise jobs, as in Node.
#[no_mangle]
pub extern "C" fn thaw_tjs_drain_next_ticks() {
    if !crate::started() {
        return;
    }
    crate::enter(|scope, _| {
        crate::host::run_ticks(scope);
    });
}

#[no_mangle]
pub extern "C" fn thaw_tjs_terminal_work_pending() -> u8 {
    u8::from(crate::host::pending())
}

#[no_mangle]
pub extern "C" fn thaw_tjs_fatal_exit() {}

/// Errors are already framed.
#[no_mangle]
pub extern "C" fn thaw_tjs_frame_error(error: *mut c_char) -> *mut c_char {
    error
}

#[no_mangle]
pub extern "C" fn thaw_tjs_engine_id() -> u8 {
    1
}

#[no_mangle]
pub extern "C" fn thaw_tjs_register_host_symbols(table: *const c_void, count: usize) {
    bridge::register_host_symbols(table, count);
}

/// Jobs, timers and sockets.
#[no_mangle]
pub extern "C" fn thaw_tjs_run_event_loop() -> i32 {
    crate::run_event_loop()
}

/// -1: an ordinary start, not `-e` or a script file.
#[no_mangle]
pub extern "C" fn thaw_tjs_run_cli() -> i32 {
    -1
}

#[no_mangle]
pub extern "C" fn thaw_tjs_failure_status() -> i32 {
    if LISTENER_FAILED.load(Ordering::Relaxed) {
        7
    } else {
        1
    }
}

// The rest of the ABI links, and stops the program by name if reached.
macro_rules! unimplemented_symbols {
    ($($name:ident,)*) => {$(
        #[no_mangle]
        pub extern "C" fn $name() -> ! {
            eprintln!("thaw-v8: `{}` is not implemented yet (--engine=v8 is experimental)", stringify!($name));
            std::process::abort()
        }
    )*};
}

unimplemented_symbols! {
    thaw_tjs_abstract_to_string_units_result,
    thaw_tjs_call,
    thaw_tjs_call_handle_with_this_graph_result,
    thaw_tjs_call_reference,
    thaw_tjs_call_reference_graph,
    thaw_tjs_declare,
    thaw_tjs_define_callback_property_key_handle_result,
    thaw_tjs_define_data_property_key_handle_graph_result,
    thaw_tjs_dynamic_object_query,
    thaw_tjs_eval_json,
    thaw_tjs_free,
    thaw_tjs_get_property_json_key_with_exception_result,
    thaw_tjs_get_property_key_handle_with_exception_result,
    thaw_tjs_get_prototype_handle_result,
    thaw_tjs_graph_native_pair_matches_result,
    thaw_tjs_handle_is_promise_result,
    thaw_tjs_host_object_integrity_result,
    thaw_tjs_host_property_names_result,
    thaw_tjs_instanceof_graph_result,
    thaw_tjs_instanceof_handles_result,
    thaw_tjs_last_error,
    thaw_tjs_load,
    thaw_tjs_napi_call_reference_graph,
    thaw_tjs_napi_construct_handle_graph_args_result,
    thaw_tjs_napi_enable_proxy_layer,
    thaw_tjs_napi_graph_symbol_register,
    thaw_tjs_napi_handle_is_symbol,
    thaw_tjs_napi_host_property_names_result,
    thaw_tjs_napi_symbol_abstract_to_string_units_result,
    thaw_tjs_napi_symbol_set_pin,
    thaw_tjs_napi_symbol_weak_live,
    thaw_tjs_native_extras_json,
    thaw_tjs_native_symbol_handle_result,
    thaw_tjs_origin_serial,
    thaw_tjs_property_predicate_key_handle_result,
    thaw_tjs_register_callback,
    thaw_tjs_register_napi_bridge,
    thaw_tjs_register_napi_shutdown_bridge,
    thaw_tjs_release_store,
    thaw_tjs_resolve_handle_handle_result,
    thaw_tjs_set_process_env,
    thaw_tjs_set_property_graph_with_exception_result,
    thaw_tjs_set_property_key_handle_graph_with_exception_result,
    thaw_tjs_set_prototype_graph_result,
    thaw_tjs_set_receiver_data_graph_with_exception_result,
    thaw_tjs_strict_equal_handle_scalar_result,
    thaw_tjs_strict_equal_handles_result,
    thaw_tjs_string_from_utf16_units_result,
    thaw_tjs_unload,
}
