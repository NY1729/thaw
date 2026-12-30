//! AOT classes extending a script class: the `thaw_tjs_aot_*` ABI of thaw-js's `aot_derived.rs` (documented
//! there); the pairs are kept by `js/bridge.js`.

use std::ffi::{c_char, c_void};

use crate::abi::{handle, HandleResult};
use crate::bridge::{self, borrowed, Arg};

fn address(pointer: *const c_void) -> Arg<'static> {
    Arg::Num(pointer as usize as f64)
}

fn number(name: &str, args: &[Arg]) -> f64 {
    bridge::number(name, args).unwrap_or(0.0)
}

/// # Safety
/// `name` and `layout` are C strings; `names`, `kinds` and `fns` hold `count` entries.
#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_register_aot_class(
    base: u64,
    name: *const c_char,
    layout: *const c_char,
    count: u64,
    names: *const *const c_char,
    kinds: *const u8,
    fns: *const u64,
) -> HandleResult {
    // SAFETY: per the caller.
    let (name, layout) = unsafe { (borrowed(name), borrowed(layout)) };
    let (Some(name), Some(layout)) = (name, layout) else {
        return handle(Err("register_aot_class requires a name and layout".into()));
    };
    let members: Vec<_> = (0..count as usize)
        .map(|i| {
            // SAFETY: per the caller.
            unsafe {
                let key = borrowed(*names.add(i)).unwrap_or_default();
                serde_json::json!([*kinds.add(i), key, *fns.add(i)])
            }
        })
        .collect();
    let members = serde_json::Value::from(members).to_string();
    handle(bridge::number(
        "registerAotClass",
        &[
            Arg::Num(base as f64),
            Arg::Text(&name),
            Arg::Text(&layout),
            Arg::Text(&members),
        ],
    ))
}

/// # Safety
/// `args` is null or a graph wire; `aot` is the fresh arena object.
#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_construct_derived(
    base: u64,
    args: *const c_char,
    new_target: u64,
    aot: *const c_void,
) -> HandleResult {
    // SAFETY: per the caller.
    let Some(args) = (unsafe { borrowed(args) }) else {
        return handle(Err("invalid arguments".into()));
    };
    if aot.is_null() {
        return handle(Err("construct_derived requires the AOT object".into()));
    }
    // the pair lives for the process (bridge.js)
    std::mem::forget(thaw_arena::ArenaRoot::new(aot as usize));
    handle(bridge::number(
        "constructDerived",
        &[
            Arg::Num(base as f64),
            Arg::Text(&args),
            Arg::Num(new_target as f64),
            address(aot),
        ],
    ))
}

#[no_mangle]
pub extern "C" fn thaw_tjs_aot_constructed(aot: *const c_void) -> u8 {
    number("aotConstructed", &[address(aot)]) as u8
}

#[no_mangle]
pub extern "C" fn thaw_tjs_aot_written(aot: *const c_void, key: f64, mark: u8) -> u8 {
    number(
        "aotWritten",
        &[address(aot), Arg::Num(key), Arg::Bool(mark != 0)],
    ) as u8
}

#[no_mangle]
pub extern "C" fn thaw_tjs_aot_base_handle(aot: *const c_void) -> i64 {
    number("aotBaseHandle", &[address(aot)]) as i64
}

#[no_mangle]
pub extern "C" fn thaw_tjs_aot_eval_class(shared: u64, token: f64) -> i64 {
    number("aotEvalClass", &[Arg::Num(shared as f64), Arg::Num(token)]) as i64
}

#[no_mangle]
pub extern "C" fn thaw_tjs_aot_self(this: u64) -> i64 {
    number("aotSelf", &[Arg::Num(this as f64)]) as i64
}
