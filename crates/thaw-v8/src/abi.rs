//! The exported C ABI. Layouts match thaw-js (`thaw_tjs_*` in its `host.rs`); the behaviour is in `bridge.rs`
//! and `js/bridge.js`.

use std::ffi::{c_char, c_void};
use std::ptr;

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

fn handle(value: Result<f64, String>) -> HandleResult {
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
    u8::from(
        bridge::call("retain", &[Arg::Num(handle as f64)], |s, v| {
            v.boolean_value(s)
        }) == Ok(true),
    )
}

#[no_mangle]
pub extern "C" fn thaw_tjs_release_handle(handle: i64) -> u8 {
    u8::from(
        bridge::call("release", &[Arg::Num(handle as f64)], |s, v| {
            v.boolean_value(s)
        }) == Ok(true),
    )
}

#[no_mangle]
pub extern "C" fn thaw_tjs_release_all_handles() -> u64 {
    bridge::number("releaseAll", &[]).unwrap_or(0.0) as u64
}

/// ponytail: released when the async callback bridge exists; only it calls this.
#[no_mangle]
pub extern "C" fn thaw_tjs_release_after_decode(_handle: i64) {}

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
    plain(bridge::text(
        "query",
        &[id(value), Arg::Num(f64::from(operation))],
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

/// ponytail: no native-object interning, so an instance crossing twice gets two script wrappers.
#[no_mangle]
pub extern "C" fn thaw_tjs_lookup_native_object(
    _pointer: *const c_void,
    _layout: *const c_char,
) -> HandleResult {
    HandleResult {
        value: 0,
        error: ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn thaw_tjs_intern_native_object(
    _pointer: *const c_void,
    _layout: *const c_char,
    candidate: u64,
) -> HandleResult {
    HandleResult {
        value: candidate,
        error: ptr::null_mut(),
    }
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
    _name: *const c_char,
    args: *const c_char,
) -> ThawResult {
    texts!(plain, args);
    graph(bridge::text(
        "selectedGraph",
        &[id(receiver), id(selected), Arg::Text(&args)],
    ))
}

#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_selected_method_handle_graph_args_result(
    receiver: u64,
    selected: u64,
    _name: *const c_char,
    args: *const c_char,
    _defer: bool,
) -> HandleResult {
    texts!(handle, args);
    handle(bridge::number(
        "selectedHandle",
        &[id(receiver), id(selected), Arg::Text(&args)],
    ))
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

/// ponytail: no `process` listeners yet, so nothing is handled.
const UNHANDLED: HandleResult = HandleResult {
    value: 0,
    error: ptr::null_mut(),
};

#[no_mangle]
pub extern "C" fn thaw_tjs_emit_uncaught_result(_message: *const c_char) -> HandleResult {
    UNHANDLED
}

#[no_mangle]
pub extern "C" fn thaw_tjs_emit_unhandled_rejection_result(
    _message: *const c_char,
) -> HandleResult {
    UNHANDLED
}

#[no_mangle]
pub extern "C" fn thaw_tjs_emit_rejection_handled_result() -> HandleResult {
    UNHANDLED
}

/// No `process.nextTick` queue of its own: ticks are microtasks here.
#[no_mangle]
pub extern "C" fn thaw_tjs_drain_next_ticks() {}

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
    1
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
    thaw_tjs_aot_base_handle,
    thaw_tjs_aot_constructed,
    thaw_tjs_aot_eval_class,
    thaw_tjs_aot_self,
    thaw_tjs_aot_written,
    thaw_tjs_call,
    thaw_tjs_call_handle_graph_result,
    thaw_tjs_call_handle_value_graph_result,
    thaw_tjs_call_handle_with_this_graph_result,
    thaw_tjs_call_handle_with_this_graph_wire_result,
    thaw_tjs_call_method_graph_result,
    thaw_tjs_call_primitive_result,
    thaw_tjs_call_reference,
    thaw_tjs_call_reference_graph,
    thaw_tjs_construct_derived,
    thaw_tjs_declare,
    thaw_tjs_define_callback_property_key_handle_result,
    thaw_tjs_define_data_property_key_handle_graph_result,
    thaw_tjs_delete_property_result,
    thaw_tjs_dynamic_object_query,
    thaw_tjs_eval_json,
    thaw_tjs_event_key_handle_result,
    thaw_tjs_free,
    thaw_tjs_get_property_json_key_with_exception_result,
    thaw_tjs_get_property_key_handle_with_exception_result,
    thaw_tjs_get_prototype_handle_result,
    thaw_tjs_graph_native_pair_matches_result,
    thaw_tjs_handle_is_number,
    thaw_tjs_handle_is_plain_data,
    thaw_tjs_handle_is_promise_result,
    thaw_tjs_handle_number_value,
    thaw_tjs_handle_to_console_string,
    thaw_tjs_handle_to_string,
    thaw_tjs_handle_typed_array_probe,
    thaw_tjs_has_property_result,
    thaw_tjs_host_object_integrity_result,
    thaw_tjs_host_property_names_result,
    thaw_tjs_instanceof_graph_result,
    thaw_tjs_instanceof_handles_result,
    thaw_tjs_iterator_step_exact_result,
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
    thaw_tjs_native_object_pointer,
    thaw_tjs_native_symbol_handle_result,
    thaw_tjs_new_function,
    thaw_tjs_origin_serial,
    thaw_tjs_property_predicate_key_handle_result,
    thaw_tjs_register_aot_class,
    thaw_tjs_register_callback,
    thaw_tjs_register_napi_bridge,
    thaw_tjs_register_napi_shutdown_bridge,
    thaw_tjs_register_native_method_callback_graph,
    thaw_tjs_release_store,
    thaw_tjs_resolve_handle_handle_result,
    thaw_tjs_set_process_env,
    thaw_tjs_set_property_graph_with_exception_result,
    thaw_tjs_set_property_json_graph_result,
    thaw_tjs_set_property_key_handle_graph_with_exception_result,
    thaw_tjs_set_property_result,
    thaw_tjs_set_prototype_graph_result,
    thaw_tjs_set_receiver_data_graph_with_exception_result,
    thaw_tjs_strict_equal_handle_scalar_result,
    thaw_tjs_strict_equal_handles_result,
    thaw_tjs_string_from_utf16_units_result,
    thaw_tjs_to_async_iterator_exact_result,
    thaw_tjs_to_iterator_exact_result,
    thaw_tjs_typed_element_is_number,
    thaw_tjs_typed_element_number,
    thaw_tjs_typed_element_set_number,
    thaw_tjs_typed_length,
    thaw_tjs_unload,
}
