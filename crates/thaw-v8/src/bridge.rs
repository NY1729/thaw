//! The Rust half of the `thaw_tjs_*` bridge: calls into `js/bridge.js`, which holds the semantics, and calls of
//! compiled callbacks from it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::host::{natives, ret};

/// An argument of a bridge function.
pub(crate) enum Arg<'a> {
    Num(f64),
    Text(&'a str),
    Bool(bool),
    Nums(&'a [u64]),
}

type Adapter = unsafe extern "C" fn(*const c_void, *const c_char) -> *mut c_char;

/// Settles a compiled `await`: exactly one of the two strings is null.
pub(crate) type Settle = extern "C" fn(*mut c_void, *const c_char, *const c_char);

#[derive(Clone, Copy)]
struct Callback {
    adapter: Adapter,
    context: *const c_void,
    /// The result adapter of an async callback, whose own adapter returns a native Promise.
    finish: Option<Adapter>,
}

/// An async callback's native Promise and the script function that settles what the script is waiting on.
struct Pending {
    promise: *mut c_void,
    finish: Adapter,
    settle: v8::Global<v8::Function>,
}

/// thaw-runtime's `RuntimeHooks`, filled in by `thaw_runtime_set_js_job_hooks`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RuntimeHooks {
    server_poll: Option<extern "C" fn() -> u8>,
    unhandled_failure: Option<extern "C" fn() -> u8>,
}

#[repr(C)]
struct HostSymbol {
    name: *const c_char,
    address: *mut c_void,
}

thread_local! {
    /// Each with the pin on its closure environment; `None` is a free slot (`FREE`).
    static CALLBACKS: RefCell<Vec<Option<(Callback, thaw_arena::ArenaRoot)>>> = RefCell::default();
    static FREE: RefCell<Vec<usize>> = RefCell::default();
    /// Pins on native objects that have a script wrapper, by address.
    static NATIVES: RefCell<HashMap<usize, thaw_arena::ArenaRoot>> = RefCell::default();
    /// Byte-store pins (`unpin`, id) whose `ArrayBuffer` memory V8 has freed, possibly on another thread.
    static FREED: Arc<Mutex<Vec<(usize, u64)>>> = Arc::default();
    /// Async results' handle references, dropped once the script has decoded them.
    static AFTER_DECODE: RefCell<Vec<u64>> = RefCell::default();
    static WATCHES: RefCell<Vec<Option<(*mut c_void, Settle)>>> = RefCell::default();
    static PENDING: RefCell<Vec<Option<Pending>>> = RefCell::default();
    static HOOKS: Cell<RuntimeHooks> = const { Cell::new(RuntimeHooks { server_poll: None, unhandled_failure: None }) };
    static HOST: Cell<(*const c_void, usize)> = const { Cell::new((std::ptr::null(), 0)) };
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static IDENTITY: Cell<usize> = const { Cell::new(0) };
}

fn value_of<'s>(scope: &mut v8::PinScope<'s, '_>, arg: &Arg) -> v8::Local<'s, v8::Value> {
    match arg {
        Arg::Num(n) => v8::Number::new(scope, *n).into(),
        Arg::Text(t) => {
            v8::String::new(scope, t).map_or_else(|| v8::undefined(scope).into(), Into::into)
        }
        Arg::Bool(b) => v8::Boolean::new(scope, *b).into(),
        Arg::Nums(list) => {
            let items: Vec<v8::Local<v8::Value>> = list
                .iter()
                .map(|&n| v8::Number::new(scope, n as f64).into())
                .collect();
            v8::Array::new_with_elements(scope, &items).into()
        }
    }
}

/// The function `name` of the object `js/bridge.js` evaluated to.
fn function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bridge: &v8::Global<v8::Object>,
    name: &str,
) -> v8::Local<'s, v8::Function> {
    let bridge = v8::Local::new(scope, bridge);
    let key = v8::String::new(scope, name).unwrap();
    let found = bridge.get(scope, key.into()).unwrap();
    v8::Local::try_from(found).unwrap_or_else(|_| panic!("thaw-v8: the bridge has no `{name}`"))
}

/// The framed text of the exception the try-catch scope `$tc` holds.
macro_rules! thrown {
    ($tc:ident, $runtime:ident) => {{
        let exception = $tc.exception().unwrap_or_else(|| v8::undefined($tc).into());
        $tc.reset();
        let describe = function($tc, &$runtime.bridge, "describe");
        let this = v8::undefined($tc).into();
        let text = describe
            .call($tc, this, &[exception])
            .map(|t| t.to_rust_string_lossy($tc));
        text.unwrap_or_else(|| "JavaScript execution failed".into())
    }};
}

/// The `node:*` bundles the program registered: a worker's `require` loads them in its own realm.
static BUILTINS: std::sync::Mutex<std::collections::BTreeMap<String, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

pub(crate) fn keep_builtin(name: &str, bundle: &str) {
    if name.starts_with("node:") {
        BUILTINS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.into(), bundle.into());
    }
}

/// Declares the global `require` of an `eval` worker.
pub(crate) fn worker_require(scope: &mut v8::PinScope, runtime: &crate::Runtime) {
    let load = v8::Function::new(
        scope,
        |s: &mut v8::PinScope, a: v8::FunctionCallbackArguments, mut r: v8::ReturnValue| {
            let name = a.get(0).to_rust_string_lossy(s);
            let builtins = BUILTINS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(bundle) = builtins.get(&name) {
                r.set(v8::String::new(s, bundle).unwrap().into());
            }
        },
    )
    .unwrap();
    v8::tc_scope!(let tc, scope);
    let declare = function(tc, &runtime.bridge, "workerRequire");
    let this = v8::undefined(tc).into();
    declare.call(tc, this, &[load.into()]);
}

/// Calls `name` and reads its result. A throw becomes the framed error text compiled code receives. Jobs and ticks
/// the call queued wait for the event loop: compiled code still running (the main module above all) comes first.
pub(crate) fn call<T>(
    name: &str,
    args: &[Arg],
    read: impl FnOnce(&mut v8::PinScope, v8::Local<v8::Value>) -> T,
) -> Result<T, String> {
    crate::enter(|scope, runtime| {
        DEPTH.set(DEPTH.get() + 1);
        v8::tc_scope!(let tc, scope);
        let f = function(tc, &runtime.bridge, name);
        let args: Vec<_> = args.iter().map(|a| value_of(tc, a)).collect();
        let this = v8::undefined(tc).into();
        let out = match f.call(tc, this, &args) {
            Some(value) => Ok(read(tc, value)),
            None => Err(thrown!(tc, runtime)),
        };
        DEPTH.set(DEPTH.get() - 1);
        out
    })
}

pub(crate) fn number(name: &str, args: &[Arg]) -> Result<f64, String> {
    call(name, args, |s, v| v.number_value(s).unwrap_or(0.0))
}

pub(crate) fn text(name: &str, args: &[Arg]) -> Result<String, String> {
    call(name, args, |s, v| v.to_rust_string_lossy(s))
}

/// The value a live non-zero `id` holds.
fn handle_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &crate::Runtime,
    id: u64,
) -> Option<v8::Local<'s, v8::Value>> {
    let index = crate::handles::slot(id)?;
    let slots = v8::Local::new(scope, &runtime.slots);
    let slot = v8::Local::<v8::Object>::try_from(slots.get_index(scope, index)?).ok()?;
    let key = v8::String::new(scope, "value")?;
    slot.get(scope, key.into())
}

/// A property read: a number, boolean, null or undefined as itself, anything else stored as a handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Got {
    Number(f64),
    Bool(bool),
    Null,
    Undefined,
    Handle(Result<f64, String>),
}

/// `getPropertyKey` (bridge.js) in one entry that makes no handle for a primitive: one [[Get]], the same error
/// text. `None` (no object behind `id`, or no string key): script reads it, and nothing has run yet.
pub(crate) fn get_primitive(id: u64, key_json: &str) -> Option<Got> {
    crate::enter(|scope, runtime| {
        let value = handle_value(scope, runtime, id)?;
        let object = v8::Local::<v8::Object>::try_from(value).ok()?;
        let json = v8::String::new(scope, key_json)?;
        let key = v8::Local::<v8::String>::try_from(v8::json::parse(scope, json)?).ok()?;
        DEPTH.set(DEPTH.get() + 1);
        v8::tc_scope!(let tc, scope);
        let got = match object.get(tc, key.into()) {
            Some(v) if v.is_number() => Got::Number(v.number_value(tc).unwrap_or(f64::NAN)),
            Some(v) if v.is_boolean() => Got::Bool(v.is_true()),
            Some(v) if v.is_null() => Got::Null,
            Some(v) if v.is_undefined() => Got::Undefined,
            Some(v) => {
                let store = function(tc, &runtime.bridge, "store");
                let this = v8::undefined(tc).into();
                Got::Handle(match store.call(tc, this, &[v]) {
                    Some(id) => Ok(id.number_value(tc).unwrap_or(0.0)),
                    None => Err(thrown!(tc, runtime)),
                })
            }
            None => Got::Handle(Err(thrown!(tc, runtime))),
        };
        DEPTH.set(DEPTH.get() - 1);
        Some(got)
    })
}

/// `query` (bridge.js) for the operations that run no script, read straight off the value: compiled code asks
/// several of them per element of an `any`. `None`: script answers.
pub(crate) fn query_fast(id: u64, operation: u8) -> Option<String> {
    if !matches!(operation, 0 | 1 | 4 | 5 | 6 | 7 | 9 | 10 | 14 | 16) {
        return None;
    }
    crate::enter(|scope, runtime| {
        let value: v8::Local<v8::Value> = if id == 0 {
            v8::undefined(scope).into()
        } else {
            handle_value(scope, runtime, id)?
        };
        let flag = |b: bool| Some(if b { "1" } else { "0" }.to_string());
        match operation {
            0 if value.is_null() => Some("object".into()),
            0 => Some(value.type_of(scope).to_rust_string_lossy(scope)),
            1 => flag(value.boolean_value(scope)),
            // `Array.isArray` looks through proxies
            4 if value.is_proxy() => None,
            4 => flag(value.is_array()),
            5 => flag(value.is_undefined()),
            6 => flag(value.is_null_or_undefined()),
            7 => flag(value.is_null()),
            9 => flag(value.is_object() && !value.is_function()),
            14 => flag(value.is_function()),
            // numbers only: converting anything else may run script
            _ => {
                let number = v8::Local::<v8::Number>::try_from(value).ok()?.value();
                if number == 0.0 && number.is_sign_negative() {
                    Some("-0".into())
                } else {
                    Some(value.to_rust_string_lossy(scope))
                }
            }
        }
    })
}

/// `[value handle, exception handle, exception is an object]`.
pub(crate) fn triple(name: &str, args: &[Arg]) -> Result<[u64; 3], String> {
    call(name, args, |s, v| {
        let array = v8::Local::<v8::Array>::try_from(v).ok();
        std::array::from_fn(|i| {
            array
                .and_then(|a| a.get_index(s, i as u32))
                .and_then(|x| x.number_value(s))
                .unwrap_or(0.0) as u64
        })
    })
}

/// The compiled program's table of runtime functions (`thaw_tjs_register_host_symbols`).
pub(crate) fn register_host_symbols(table: *const c_void, count: usize) {
    HOST.set((table, count));
    // `process.uptime()` counts from here, not from the runtime's first use
    crate::host::mark_start();
    install_hooks();
}

/// Hands the compiled runtime this thread's hooks, when the program has one.
pub(crate) fn install_hooks() {
    if let Some(set) = host_symbol(c"thaw_runtime_set_js_turn_hook") {
        // SAFETY: the runtime's function of that name.
        let set: extern "C" fn(extern "C" fn() -> u8) = unsafe { std::mem::transmute(set) };
        set(turn);
    }
    if let Some(set) = host_symbol(c"thaw_runtime_set_js_job_hooks") {
        // V8 queues no jobs through the runtime; this hands it the text of a thrown script value and takes its hooks.
        // SAFETY: the runtime's function of that name; it only writes `hooks` during the call.
        let set: extern "C" fn(
            extern "C" fn(u64),
            *mut RuntimeHooks,
            extern "C" fn(u64) -> *const c_char,
        ) = unsafe { std::mem::transmute(set) };
        let mut hooks = HOOKS.get();
        set(no_job, &mut hooks, report_text);
        HOOKS.set(hooks);
    }
}

/// One pass over compiled `http` servers, as thaw-js's loop does: bit 0 = a server or connection is live, bit 1 = a
/// listener ran.
pub(crate) fn poll_servers() -> u8 {
    HOOKS.get().server_poll.map_or(0, |poll| poll())
}

/// Whether compiled code latched a fatal error (a throwing server handler, an unhandled rejection): the loop must
/// return so the compiled program's terminal checkpoint reports it.
pub(crate) fn native_failed() -> bool {
    HOOKS
        .get()
        .unhandled_failure
        .is_some_and(|peek| peek() != 0)
        || host_symbol(c"thaw_runtime_callback_failed").is_some_and(|f| {
            // SAFETY: the runtime's function of that name.
            let failed: extern "C" fn() -> u8 = unsafe { std::mem::transmute(f) };
            failed() != 0
        })
}

extern "C" fn no_job(_queue: u64) {}

/// The uncaught-exception report of a thrown script value; owned by this thread until the next call.
extern "C" fn report_text(handle: u64) -> *const c_char {
    thread_local! {
        static REPORT: RefCell<std::ffi::CString> = RefCell::default();
    }
    let Ok(text) = text("reportText", &[Arg::Num(handle as f64)]) else {
        return std::ptr::null();
    };
    REPORT.with(|slot| {
        *slot.borrow_mut() = std::ffi::CString::new(text.replace('\0', "")).unwrap_or_default();
        slot.borrow().as_ptr()
    })
}

/// A function of the compiled runtime, when the program linked it: the registered table first, then `dlsym`.
pub(crate) fn host_symbol(name: &CStr) -> Option<*mut c_void> {
    let (table, count) = HOST.get();
    // SAFETY: compiled code passes `count` static entries with NUL-terminated names.
    let entries = (!table.is_null())
        .then(|| unsafe { std::slice::from_raw_parts(table.cast::<HostSymbol>(), count) });
    let registered = entries
        .unwrap_or(&[])
        .iter()
        .find(|e| !e.address.is_null() && unsafe { CStr::from_ptr(e.name) } == name)
        .map(|e| e.address);
    #[cfg(unix)]
    // SAFETY: plain symbol lookup in the running program.
    let registered = registered.or_else(|| {
        let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        (!found.is_null()).then_some(found)
    });
    registered
}

/// The runtime calls this when native code waits and has nothing of its own left to run.
extern "C" fn turn() -> u8 {
    if crate::idle_without_runtime() {
        return 0;
    }
    u8::from(crate::enter(|scope, _| crate::host::loop_turn(scope)))
}

/// Runs the native continuations that are ready; how many ran.
pub(crate) fn run_native() -> usize {
    if let Some(run) = host_symbol(c"thaw_runtime_run_until_idle") {
        // SAFETY: the runtime's function of that name.
        let run: extern "C" fn() -> usize = unsafe { std::mem::transmute(run) };
        return run();
    }
    0
}

fn promise_state(promise: *mut c_void) -> u8 {
    // SAFETY: the runtime's function of that name, on a Promise an adapter returned.
    host_symbol(c"thaw_promise_state").map_or(0, |f| unsafe {
        std::mem::transmute::<*mut c_void, extern "C" fn(*const c_void) -> u8>(f)(promise)
    })
}

/// Settles what the script awaits from the finished native Promise of pending call `index`.
fn complete(index: usize) {
    let Some(pending) = PENDING.with(|p| p.borrow_mut().get_mut(index).and_then(Option::take))
    else {
        return;
    };
    if let Some(mark) = host_symbol(c"thaw_promise_mark_handled") {
        // SAFETY: as in `promise_state`.
        unsafe {
            std::mem::transmute::<*mut c_void, extern "C" fn(*mut c_void) -> u8>(mark)(
                pending.promise,
            )
        };
    }
    let rejected = promise_state(pending.promise) == 2;
    // SAFETY: the finish adapter takes the settled Promise it was registered for.
    let result = thaw_arena::with_thread_stack_guard(|| unsafe {
        (pending.finish)(pending.promise, std::ptr::null())
    });
    let text = take_result(result).unwrap_or_default();
    let releases = AFTER_DECODE.with(|r| std::mem::take(&mut *r.borrow_mut()));
    crate::enter(|scope, _| {
        let settle = v8::Local::new(scope, &pending.settle);
        let args = [
            value_of(scope, &Arg::Bool(rejected)),
            value_of(scope, &Arg::Text(&text)),
        ];
        let this = v8::undefined(scope).into();
        v8::tc_scope!(let tc, scope);
        let _ = settle.call(tc, this, &args);
        for &handle in &releases {
            crate::handles::release(handle);
        }
        if DEPTH.get() == 0 {
            crate::host::drain(tc);
        }
    });
}

/// The reaction on a pending native Promise; the "frame" is the pending call's index.
extern "C" fn settled(index: *mut u8, _result: *const u8) {
    complete(index as usize);
}

/// Whether the compiled runtime still has asynchronous work of its own.
pub(crate) fn native_work_pending() -> bool {
    host_symbol(c"thaw_runtime_async_work_pending").is_some_and(|f| {
        // SAFETY: the runtime's function of that name.
        let pending: extern "C" fn() -> u8 = unsafe { std::mem::transmute(f) };
        pending() != 0
    })
}

pub(crate) fn pending_native() -> bool {
    PENDING.with(|p| p.borrow().iter().any(Option::is_some))
}

pub(crate) fn set_identity(identity: *const c_void) {
    IDENTITY.set(identity as usize);
}

/// Keeps the native object at `pointer` alive while a script wrapper of it is.
pub(crate) fn root_native(pointer: usize) {
    NATIVES.with(|n| {
        n.borrow_mut()
            .entry(pointer)
            .or_insert_with(|| thaw_arena::ArenaRoot::new(pointer));
    });
}

pub(crate) fn release_after_decode(handle: u64) {
    AFTER_DECODE.with(|r| r.borrow_mut().push(handle));
}

fn drop_callback(index: usize) {
    let slot = CALLBACKS.with(|c| c.borrow_mut().get_mut(index).and_then(Option::take));
    if slot.is_some() {
        FREE.with(|f| f.borrow_mut().push(index));
    }
}

fn unpin_bytes(unpin: usize, pin: u64) {
    if unpin != 0 {
        // SAFETY: the wire's `u` is the address of the program's `thaw_bytes_unpin`.
        let unpin: extern "C" fn(u64) = unsafe { std::mem::transmute(unpin) };
        unpin(pin);
    }
}

/// What a byte store's deleter needs to hand its pin back to the pinning thread.
struct Pin {
    freed: Arc<Mutex<Vec<(usize, u64)>>>,
    unpin: usize,
    pin: u64,
}

/// V8 freed the block: no `ArrayBuffer` can reach the native memory any more. Runs on any thread.
unsafe extern "C" fn freed_store(_: *mut c_void, _: usize, data: *mut c_void) {
    // SAFETY: `data` is the box `__native_store` made for this block.
    let pin = unsafe { Box::from_raw(data.cast::<Pin>()) };
    pin.freed
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((pin.unpin, pin.pin));
}

fn drain_freed_stores() {
    let freed = FREED.with(|f| std::mem::take(&mut *f.lock().unwrap_or_else(|e| e.into_inner())));
    for (unpin, pin) in freed {
        unpin_bytes(unpin, pin);
    }
}

/// The handle of a script function that calls `adapter`.
///
/// # Safety
/// `adapter` is a compiled callback adapter and `context` its arena context.
pub(crate) unsafe fn callback(
    adapter: *const c_void,
    context: *const c_void,
    mask: u64,
    params: u64,
    finish: *const c_void,
    has_rest: bool,
) -> Result<f64, String> {
    // SAFETY: per the caller.
    let adapter: Adapter = unsafe { std::mem::transmute::<*const c_void, Adapter>(adapter) };
    // SAFETY: per the caller; null for a synchronous callback.
    let finish = (!finish.is_null())
        .then(|| unsafe { std::mem::transmute::<*const c_void, Adapter>(finish) });
    // pinned until the script function is collected (bridge.js's sweep)
    let root = thaw_arena::ArenaRoot::new(context as usize);
    let identity = IDENTITY.take();
    let key = if identity != 0 {
        format!("{identity:x}")
    } else {
        format!("{:x}:{:x}", adapter as usize, context as usize)
    };
    let index = CALLBACKS.with(|c| {
        let mut c = c.borrow_mut();
        let slot = Some((
            Callback {
                adapter,
                context,
                finish,
            },
            root,
        ));
        match FREE.with(|f| f.borrow_mut().pop()) {
            Some(index) => {
                c[index] = slot;
                index
            }
            None => {
                c.push(slot);
                c.len() - 1
            }
        }
    });
    let label = host_symbol(c"thaw_function_label_for")
        .and_then(|symbol| {
            // SAFETY: thaw-std's `extern "C" fn(*const u8) -> *const c_char`, over a closure pointer.
            let label_for: unsafe extern "C" fn(*const u8) -> *const c_char =
                unsafe { std::mem::transmute(symbol) };
            let label = (identity != 0).then(|| unsafe { label_for(identity as *const u8) })?;
            // SAFETY: a non-null label is a NUL-terminated string owned by the program.
            (!label.is_null()).then(|| unsafe { CStr::from_ptr(label) }.to_string_lossy())
        })
        .unwrap_or_default();
    number(
        "callback",
        &[
            Arg::Text(&key),
            Arg::Num(params as f64),
            Arg::Bool(has_rest),
            Arg::Num((mask & 0xffff_ffff) as f64),
            Arg::Num((mask >> 32) as f64),
            Arg::Num(index as f64),
            Arg::Text(&label),
        ],
    )
}

/// The text of an adapter's result, which this consumes: a result wire, a framed error, a thrown value
/// (`\u{4}`, see [`thrown_value`]), or `None` for undefined.
fn take_result(result: *mut c_char) -> Option<String> {
    let packet = thaw_arena::take_owned_exception(result);
    let text = (!result.is_null()).then(|| {
        // SAFETY: the adapter returns an arena-owned string that this call consumes.
        unsafe {
            let text = String::from_utf8_lossy(thaw_arena::NativeStr::from_ptr(result).to_bytes())
                .into_owned();
            thaw_arena::destroy_string(result);
            text
        }
    });
    let Some(packet) = packet else {
        return text.filter(|text| !text.is_empty());
    };
    let text = text.unwrap_or_default();
    Some(match thrown_value(&packet, &text) {
        Some(thrown) => thrown,
        // a thrown value that is not framed text still has to throw
        None if !text.starts_with(['\u{1}', '\u{2}']) => format!("\u{2}{text}"),
        None => text,
    })
}

/// What compiled code really threw, from the exception packet, where the result text is only its rendering:
/// thaw-js's `original_js_exception`, `thrown_primitive` and `thrown_native_error_text`. The kind letter follows
/// `\u{4}`: `h` a script value by handle, `n`/`i`/`s` a number, BigInt or string, `t`/`f`/`u`/`z` true, false,
/// undefined, null.
fn thrown_value(packet: &thaw_arena::exception::ExceptionPacket, text: &str) -> Option<String> {
    if packet.native != 0 || packet.aggregate != 0 {
        return None;
    }
    if packet.object != 0 {
        if packet.tag != 7 {
            return None;
        }
        // the handle is kept across the packet's release; the script releases it
        let tracked =
            host_symbol(c"thaw_json_borrowed_tracked_handle_id").map_or(0, |read| {
                // SAFETY: thaw-std's function of that name, which reads only a tracked Json root.
                unsafe {
                    std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_void) -> u64>(
                        read,
                    )(packet.object as *const c_void)
                }
            });
        // the lookup can miss on another thread: the throwing one recorded the id in `bigint`
        let id = if tracked != 0 { tracked } else { packet.bigint };
        if id != 0 && crate::handles::retain(id) {
            return Some(format!("\u{4}h{id}"));
        }
        let read = host_symbol(c"thaw_json_borrowed_tracked_error_text")?;
        // SAFETY: thaw-std's function of that name, which reads only a tracked Json root.
        let error = unsafe {
            let read: unsafe extern "C" fn(*const c_void) -> *const c_char =
                std::mem::transmute(read);
            read(packet.object as *const c_void)
        };
        // SAFETY: null or an arena string.
        return unsafe { borrowed(error) }.map(|error| error.into_owned());
    }
    let text = text.strip_prefix('\u{2}').unwrap_or(text);
    Some(match packet.tag {
        1 => format!("\u{4}n{}", f64::from_bits(packet.number)),
        2 => format!("\u{4}i{}", packet.bigint as i64),
        3 => format!("\u{4}{}", if packet.boolean != 0 { 't' } else { 'f' }),
        4 if packet.native_text != 0
            && packet.native_error_identity == 0
            && !text.starts_with('\u{1}') =>
        {
            format!("\u{4}s{text}")
        }
        5 => "\u{4}u".into(),
        6 => "\u{4}z".into(),
        _ => return None,
    })
}

/// Runs compiled callback `index` on an argument wire. A synchronous one gives its result text; an async one calls
/// `settle(rejected, text)` when its native Promise settles.
fn run_callback(
    index: usize,
    wire: &str,
    settle: Option<v8::Global<v8::Function>>,
) -> Result<Option<String>, String> {
    let callback = CALLBACKS
        .with(|c| c.borrow().get(index)?.as_ref().map(|slot| slot.0))
        .ok_or("unknown compiled callback")?;
    // the callback's frame holds values no arena root covers
    let _hold = thaw_arena::ResetHold::new();
    let wire = thaw_arena::owned_string(wire);
    // SAFETY: `wire` is a fresh arena-owned string; `adapter` and `context` came from compiled code together.
    let result = unsafe {
        thaw_arena::register_owned_graph_wire(wire);
        let result =
            thaw_arena::with_thread_stack_guard(|| (callback.adapter)(callback.context, wire));
        thaw_arena::take_owned_graph_wire_snapshot(wire);
        thaw_arena::destroy_string(wire);
        result
    };
    let Some(finish) = callback.finish else {
        return Ok(take_result(result));
    };
    let settle = settle.ok_or("async compiled callback without a settler")?;
    let promise = result.cast::<c_void>();
    let pending = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        p.push(Some(Pending {
            promise,
            finish,
            settle,
        }));
        p.len() - 1
    });
    if promise_state(promise) != 0 {
        complete(pending);
    } else {
        let subscribe =
            host_symbol(c"thaw_promise_subscribe").ok_or("thaw_promise_subscribe is not linked")?;
        // SAFETY: the runtime's function of that name; it only hands the frame value back to `settled`.
        unsafe {
            std::mem::transmute::<
                *mut c_void,
                extern "C" fn(*mut c_void, extern "C" fn(*mut u8, *const u8), *mut u8) -> u8,
            >(subscribe)(promise, settled, pending as *mut u8)
        };
    }
    Ok(None)
}

/// `mode` as in bridge.js's `watch`.
pub(crate) fn watch(handle: u64, native: *mut c_void, settle: Settle, mode: u8) -> bool {
    let index = WATCHES.with(|w| {
        let mut w = w.borrow_mut();
        w.push(Some((native, settle)));
        w.len() - 1
    });
    let watched = call(
        "watch",
        &[
            Arg::Num(handle as f64),
            Arg::Num(index as f64),
            Arg::Num(f64::from(mode)),
        ],
        |s, v| v.boolean_value(s),
    );
    match watched {
        Ok(true) => true,
        Ok(false) => {
            WATCHES.with(|w| w.borrow_mut()[index] = None);
            false
        }
        Err(error) => {
            settle_watch(index, false, &error);
            true
        }
    }
}

fn settle_watch(index: usize, fulfilled: bool, text: &str) {
    let Some((native, settle)) =
        WATCHES.with(|w| w.borrow_mut().get_mut(index).and_then(Option::take))
    else {
        return;
    };
    if fulfilled {
        let text = std::ffi::CString::new(text).unwrap_or_default();
        settle(native, text.as_ptr(), std::ptr::null());
    } else {
        let error = thaw_arena::owned_string(text);
        settle(native, std::ptr::null(), error);
        // SAFETY: allocated just above; compiled code borrows it for the call only.
        unsafe { thaw_arena::destroy_string(error) };
    }
}

pub(crate) fn install(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    natives!(scope, global,
        "__compile_package" => |s, a, r| {
            let (name, bundle) = (a.get(0).to_rust_string_lossy(s), a.get(1).to_rust_string_lossy(s));
            if let Some(factory) = crate::codecache::compile(s, &name, &bundle) {
                r.set(factory);
            }
        }
        "__promise_state" => |s, a, r| {
            let state = v8::Local::<v8::Promise>::try_from(a.get(0)).map(|p| match p.state() {
                v8::PromiseState::Pending => 0,
                v8::PromiseState::Fulfilled => 1,
                v8::PromiseState::Rejected => 2,
            });
            r.set_int32(state.unwrap_or(1));
        }
        "__handle_chunk" => |s, a, r| {
            let index = a.get(0).number_value(s).unwrap_or(0.0) as usize;
            r.set(crate::handles::chunk_buffer(s, index).into());
        }
        "__promise_result" => |s, a, r| {
            if let Ok(p) = v8::Local::<v8::Promise>::try_from(a.get(0)) {
                r.set(p.result(s));
            }
        }
        // Only for the outermost call: below a compiled frame, the jobs run here could wait synchronously from
        // inside a microtask, where nothing further drains. The promise then stays pending and compiled code watches it.
        "__drain" => |s, a, r| {
            if DEPTH.get() <= 1 {
                s.perform_microtask_checkpoint();
            }
        }
        "__loop_turn" => |s, a, r| { r.set_bool(crate::host::loop_turn(s)); }
        "__is_async" => |s, a, r| {
            let index = a.get(0).number_value(s).unwrap_or(0.0) as usize;
            r.set_bool(CALLBACKS.with(|c| {
                matches!(c.borrow().get(index), Some(Some((c, _))) if c.finish.is_some())
            }));
        }
        "__invoke" => |s, a, r| {
            let index = a.get(0).number_value(s).unwrap_or(0.0) as usize;
            let wire = a.get(1).to_rust_string_lossy(s);
            let settle = v8::Local::<v8::Function>::try_from(a.get(2)).ok().map(|f| v8::Global::new(s, f));
            // compiled code runs with this script frame below it: its bridge calls must not drain microtasks
            DEPTH.set(DEPTH.get() + 1);
            let result = run_callback(index, &wire, settle);
            DEPTH.set(DEPTH.get() - 1);
            match result {
                Ok(Some(out)) => ret(s, &mut r, &out),
                Ok(None) => r.set_null(),
                Err(error) => {
                    let message = v8::String::new(s, &error).unwrap();
                    let exception = v8::Exception::error(s, message);
                    s.throw_exception(exception);
                }
            }
        }
        // a compiled byte store as an ArrayBuffer over the same memory, unpinned when V8 frees the block
        "__native_store" => |s, a, r| {
            drain_freed_stores();
            let unpin = a.get(2).number_value(s).unwrap_or(0.0) as usize;
            let pin = a.get(3).number_value(s).unwrap_or(0.0) as u64;
            let address = a.get(0).number_value(s).unwrap_or(0.0) as usize;
            let length = a.get(1).number_value(s).unwrap_or(0.0) as usize;
            let buffer = if address == 0 || length == 0 {
                unpin_bytes(unpin, pin); // nothing aliases it
                v8::ArrayBuffer::new(s, 0)
            } else {
                // SAFETY: compiled code's store is valid for `length` bytes while pinned.
                let store = unsafe {
                    v8::ArrayBuffer::new_backing_store_from_ptr(
                        address as *mut c_void,
                        length,
                        freed_store,
                        Box::into_raw(Box::new(Pin {
                            freed: FREED.with(Arc::clone),
                            unpin,
                            pin,
                        }))
                        .cast(),
                    )
                };
                v8::ArrayBuffer::with_backing_store(s, &store.make_shared())
            };
            r.set(buffer.into());
        }
        // releases a pin that was not needed (the store is already aliased)
        "__unpin" => |s, a, r| {
            let unpin = a.get(0).number_value(s).unwrap_or(0.0) as usize;
            let pin = a.get(1).number_value(s).unwrap_or(0.0) as u64;
            unpin_bytes(unpin, pin);
        }
        "__drop_callback" => |s, a, _r| {
            drop_callback(a.get(0).number_value(s).unwrap_or(-1.0) as usize);
        }
        "__unroot_native" => |s, a, _r| {
            let pointer = a.get(0).number_value(s).unwrap_or(0.0) as usize;
            let root = NATIVES.with(|n| n.borrow_mut().remove(&pointer));
            drop(root);
        }
        // only between calls from compiled code, never below a script frame that holds a `deref`
        "__collect" => |s, _a, _r| {
            // ponytail: a full GC paced to about 2% of run time; a V8 external-memory hint would be finer
            thread_local!(static NEXT: Cell<Option<Instant>> = const { Cell::new(None) });
            if DEPTH.get() <= 1 {
                // or a `WeakRef` keeps its target until the next microtask checkpoint
                s.clear_kept_objects();
                let start = Instant::now();
                if NEXT.get().is_none_or(|next| start >= next) {
                    s.low_memory_notification();
                    NEXT.set(Some(Instant::now() + start.elapsed() * 50));
                }
            }
        }
        "__layout_contains" => |s, a, r| {
            let actual = a.get(0).to_rust_string_lossy(s);
            let expected = a.get(1).to_rust_string_lossy(s);
            r.set_bool(crate::layout::layout_contains(&actual, &expected));
        }
        "__settle" => |s, a, r| {
            let index = a.get(0).number_value(s).unwrap_or(0.0) as usize;
            let text = a.get(2).to_rust_string_lossy(s);
            DEPTH.set(DEPTH.get() + 1);
            settle_watch(index, a.get(1).boolean_value(s), &text);
            DEPTH.set(DEPTH.get() - 1);
        }
    );
}

/// # Safety
/// `pointer` is null or a NUL-terminated string.
pub(crate) unsafe fn borrowed<'a>(pointer: *const c_char) -> Option<std::borrow::Cow<'a, str>> {
    // SAFETY: per the caller.
    (!pointer.is_null()).then(|| unsafe { CStr::from_ptr(pointer) }.to_string_lossy())
}

/// The handle list `[u64 count][u64 id; count]` compiled code passes.
///
/// # Safety
/// `handles` is null or such a list.
pub(crate) unsafe fn handle_list<'a>(handles: *const u8) -> Option<&'a [u64]> {
    // SAFETY: per the caller.
    (!handles.is_null()).then(|| unsafe {
        let count = handles.cast::<u64>().read_unaligned() as usize;
        std::slice::from_raw_parts(handles.cast::<u64>().add(1), count)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn collect() {
        crate::enter(|scope, _| {
            // or WeakRefs made since the last clear keep their targets through this collection
            scope.clear_kept_objects();
            scope.low_memory_notification();
        });
    }

    #[test]
    fn collected_callbacks_give_their_slots_back() {
        unsafe extern "C" fn adapter(_: *const c_void, _: *const c_char) -> *mut c_char {
            std::ptr::null_mut()
        }
        let register = |from: usize| {
            for i in from..from + 2000 {
                let context = ((i + 1) * 8) as *const c_void;
                // SAFETY: never invoked, and arena tracing is off, so the context is not read.
                let handle =
                    unsafe { callback(adapter as _, context, 0, 0, std::ptr::null(), false) };
                crate::handles::release(handle.unwrap() as u64);
            }
        };
        register(0);
        collect();
        register(2000);
        let live = CALLBACKS.with(|c| c.borrow().iter().flatten().count());
        assert!(live < 3000, "{live} of 4000 callbacks still pinned");
    }

    #[test]
    fn dead_callbacks_are_collected_without_heap_pressure() {
        unsafe extern "C" fn adapter(_: *const c_void, _: *const c_char) -> *mut c_char {
            std::ptr::null_mut()
        }
        for i in 0..200 {
            let context = ((i + 1) * 8) as *const c_void;
            // SAFETY: never invoked, and arena tracing is off, so the context is not read.
            let handle = unsafe { callback(adapter as _, context, 0, 0, std::ptr::null(), false) };
            crate::handles::release(handle.unwrap() as u64);
        }
        let live = CALLBACKS.with(|c| c.borrow().iter().flatten().count());
        assert!(live < 200, "{live} of 200 callbacks still pinned");
    }

    #[test]
    fn a_collected_byte_store_is_unpinned() {
        static UNPINNED: AtomicU64 = AtomicU64::new(0);
        extern "C" fn unpin(pin: u64) {
            UNPINNED.fetch_add(pin, Ordering::Relaxed);
        }
        static BYTES: [u8; 16] = [0; 16];
        let store = |length: usize, pin: u64| {
            let script = format!(
                "__native_store({}, {length}, {}, {pin})",
                BYTES.as_ptr() as usize,
                unpin as extern "C" fn(u64) as usize
            );
            crate::enter(|scope, _| crate::run(scope, &script).is_some())
        };
        assert!(store(16, 7));
        // the block is freed by V8's array buffer sweeper, which may run behind the collection
        for _ in 0..100 {
            collect();
            assert!(store(0, 0));
            if UNPINNED.load(Ordering::Relaxed) == 7 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the pin was never dropped");
    }
}
