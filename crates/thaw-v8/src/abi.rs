//! The exported C ABI. Layouts match thaw-js (`thaw_tjs_*` in its `host.rs`).

use std::ffi::{c_char, CStr};
use std::ptr;

#[repr(C)]
pub struct ThawResult {
    pub value: *mut c_char,
    pub error: *mut c_char,
}

/// # Safety
/// `pointer` is null or a NUL-terminated string.
unsafe fn text(pointer: *const c_char) -> Option<String> {
    (!pointer.is_null()).then(|| {
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    })
}

fn failed(error: String) -> ThawResult {
    ThawResult {
        value: ptr::null_mut(),
        error: thaw_arena::owned_string(error),
    }
}

/// # Safety
/// `source` is null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_load_script(source: *const c_char) -> u8 {
    let Some(source) = (unsafe { text(source) }) else {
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

/// # Safety
/// Both arguments are null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_call_graph_result(
    name: *const c_char,
    args_json: *const c_char,
) -> ThawResult {
    let (Some(name), Some(args)) = (unsafe { (text(name), text(args_json)) }) else {
        return failed("invalid function name or arguments".into());
    };
    match crate::call(&name, &args) {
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

#[repr(C)]
pub struct HandleResult {
    pub value: u64,
    pub error: *mut c_char,
}

/// No `process` object yet, so there are no listeners: not handled.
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

/// No `process.nextTick` queue yet.
#[no_mangle]
pub extern "C" fn thaw_tjs_drain_next_ticks() {}

/// No timers, I/O or jobs outlive a call yet.
#[no_mangle]
pub extern "C" fn thaw_tjs_terminal_work_pending() -> u8 {
    0
}

/// No queued work and no `exit` listeners to run before the compiled program ends.
#[no_mangle]
pub extern "C" fn thaw_tjs_fatal_exit() {}

/// Errors are already framed by `thaw_tjs_call_graph_result`.
#[no_mangle]
pub extern "C" fn thaw_tjs_frame_error(error: *mut c_char) -> *mut c_char {
    error
}

#[no_mangle]
pub extern "C" fn thaw_tjs_engine_id() -> u8 {
    1
}

/// thaw-js calls back into the listed runtime symbols; nothing here does yet.
#[no_mangle]
pub extern "C" fn thaw_tjs_register_host_symbols(_table: *const std::ffi::c_void, _count: usize) {}

/// No timers or I/O yet: only the pending microtasks run.
#[no_mangle]
pub extern "C" fn thaw_tjs_run_event_loop() -> i32 {
    crate::checkpoint();
    0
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

/// No handle table yet.
#[no_mangle]
pub extern "C" fn thaw_tjs_release_all_handles() -> u64 {
    0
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
    thaw_tjs_call_handle_handle_graph_args_result,
    thaw_tjs_call_handle_mixed_exact_consuming_result,
    thaw_tjs_call_handle_mixed_graph_result,
    thaw_tjs_call_handle_mixed_handle_graph_args_consuming_result,
    thaw_tjs_call_handle_mixed_handle_graph_args_result,
    thaw_tjs_call_handle_value_graph_result,
    thaw_tjs_call_handle_with_this_graph_result,
    thaw_tjs_call_handle_with_this_graph_wire_result,
    thaw_tjs_call_method_graph_result,
    thaw_tjs_call_method_handle_graph_args_result,
    thaw_tjs_call_primitive_result,
    thaw_tjs_call_reference,
    thaw_tjs_call_reference_graph,
    thaw_tjs_call_selected_method_graph_result,
    thaw_tjs_call_selected_method_handle_graph_args_result,
    thaw_tjs_call_typed_result,
    thaw_tjs_callback_identity,
    thaw_tjs_capture_handle_graph_result,
    thaw_tjs_class_call,
    thaw_tjs_construct_derived,
    thaw_tjs_construct_handle_graph_args_result,
    thaw_tjs_declare,
    thaw_tjs_defer_drain,
    thaw_tjs_defer_mark,
    thaw_tjs_defer_push,
    thaw_tjs_define_callback_property_key_handle_result,
    thaw_tjs_define_data_property_key_handle_graph_result,
    thaw_tjs_delete_property_result,
    thaw_tjs_dynamic_object_query,
    thaw_tjs_error_from_tagged_handle,
    thaw_tjs_eval_json,
    thaw_tjs_event_key_handle_result,
    thaw_tjs_exception_native_token,
    thaw_tjs_free,
    thaw_tjs_get_global,
    thaw_tjs_get_property_exact_result,
    thaw_tjs_get_property_json_key_result,
    thaw_tjs_get_property_json_key_with_exception_result,
    thaw_tjs_get_property_key_handle_with_exception_result,
    thaw_tjs_get_property_result,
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
    thaw_tjs_host_date_set_result,
    thaw_tjs_host_enumerate_result,
    thaw_tjs_host_object_integrity_result,
    thaw_tjs_host_property_names_result,
    thaw_tjs_host_query_result,
    thaw_tjs_instanceof_graph_result,
    thaw_tjs_instanceof_handles_result,
    thaw_tjs_intern_native_object,
    thaw_tjs_iterator_step_exact_result,
    thaw_tjs_last_error,
    thaw_tjs_load,
    thaw_tjs_lookup_native_object,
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
    thaw_tjs_property_predicate_json_key_result,
    thaw_tjs_property_predicate_key_handle_result,
    thaw_tjs_register,
    thaw_tjs_register_aot_class,
    thaw_tjs_register_callback,
    thaw_tjs_register_napi_bridge,
    thaw_tjs_register_napi_shutdown_bridge,
    thaw_tjs_register_native_callback_graph,
    thaw_tjs_register_native_method_callback_graph,
    thaw_tjs_release_after_decode,
    thaw_tjs_release_handle,
    thaw_tjs_release_native_handle_array,
    thaw_tjs_release_store,
    thaw_tjs_resolve_handle_graph_result,
    thaw_tjs_resolve_handle_handle_result,
    thaw_tjs_retain_graph_result,
    thaw_tjs_retain_handle,
    thaw_tjs_set_process_env,
    thaw_tjs_set_property_graph_result,
    thaw_tjs_set_property_graph_with_exception_result,
    thaw_tjs_set_property_json_graph_result,
    thaw_tjs_set_property_key_handle_graph_with_exception_result,
    thaw_tjs_set_property_result,
    thaw_tjs_set_prototype_graph_result,
    thaw_tjs_set_receiver_data_graph_with_exception_result,
    thaw_tjs_strict_equal_handle_scalar_result,
    thaw_tjs_strict_equal_handles_result,
    thaw_tjs_string_from_utf16_units_result,
    thaw_tjs_take_thrown_handle,
    thaw_tjs_to_async_iterator_exact_result,
    thaw_tjs_to_iterator_exact_result,
    thaw_tjs_typed_element_is_number,
    thaw_tjs_typed_element_number,
    thaw_tjs_typed_element_set_number,
    thaw_tjs_typed_length,
    thaw_tjs_unload,
    thaw_tjs_watch_handle,
    thaw_tjs_watch_promise,
    thaw_tjs_watch_thenable,
}
